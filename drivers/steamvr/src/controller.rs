//! The two controllers as SteamVR sees them, and what each `RunFrame` tells it about them.
//!
//! OpenVR cannot take a device back, nor change its serial number. So each hand has one device for
//! each [`Kind`]. A device is added when the poses first hold a controller of its kind and the
//! headset is there, reads as disconnected while they hold none, and comes back as the same device.
//! At most one device of a hand is connected. Every update names every input, so a controller that
//! goes, or whose reports stop, releases them all.
//!
//! The poses count each button's edges. SteamVR is shown one edge at a time ([`Button`]), so a
//! press and a release that arrive together are still a press a game sees.
//!
//! A [`Kind`] is what SteamVR takes the controllers for: their type, by which it picks a game's
//! bindings, the profile that names their inputs, and their render models. No game can bind an
//! input its profile does not name. The client's model number picks the kind ([`kind`]): a
//! PlayStation VR2 Sense is drawn as one and has the inputs of an Oculus Touch.

use crate::driver::prop;
use crate::ffi::{self, Component, PfPose};
use crate::pose;
use crate::present::Times;
use pf_vr_proto::msg::{Haptic, HAPTIC_HZ, HAPTIC_MAX_S};
use pf_vr_proto::pose::{button, model, power, present, Controller, PoseSample};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

// By hand, as [`pf_vr_proto::msg::device`] numbers them: 0 left, 1 right.
const NAMES: [&str; 2] = ["left", "right"];
/// The driver's controller devices: both hands of each of [`KINDS`]. The shim and [`Hands`] number
/// them 2 × kind + hand.
pub const DEVICES: usize = 6;

const HAPTIC: &str = "/output/haptic";
/// The wire's buttons by their [`button`] number, as the input log names them.
const BUTTONS: [&str; 7] = [
    "trigger", "grip", "stick", "system", "menu", "lower", "upper",
];
/// How long after vrserver refused a controller the driver offers it again.
const ADD_AGAIN_NS: u64 = 5_000_000_000;
/// How long an edge stays before the next one of its button shows. A game that draws at half of
/// 90 Hz looks every 22.2 ms.
const SHOWN_FOR_NS: u64 = 25_000_000;

/// Where an input's value comes from in the poses.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    /// A [`button`] held down, and one a finger rests on.
    Press(usize),
    Touch(usize),
    StickX,
    StickY,
    Trigger,
    Grip,
}

use Source::{Grip, Press, StickX, StickY, Touch, Trigger};

impl Source {
    fn component(self) -> Component {
        match self {
            Press(_) | Touch(_) => Component::Button,
            Trigger | Grip => Component::Scalar,
            StickX | StickY => Component::Stick,
        }
    }

    /// The button whose edges this input tells of.
    fn button(self) -> Option<usize> {
        match self {
            Press(b) | Touch(b) => Some(b),
            Trigger => Some(button::TRIGGER),
            Grip => Some(button::GRIP),
            StickX | StickY => None,
        }
    }

    /// The input's value on `c`, of whose edges SteamVR has been shown `buttons`. While an edge
    /// waits, everything that tells of its button agrees with the edge shown.
    fn value(self, c: &Controller, buttons: &[Button; 8]) -> f32 {
        let axis = |v: f32, low: f32| {
            if v.is_finite() {
                v.clamp(low, 1.0)
            } else {
                0.0
            }
        };
        let on = |down: bool| f32::from(u8::from(down));
        let behind = |b: usize| Some(&buttons[b]).filter(|b| b.waits).map(Button::down);
        match self {
            Press(b) => on(buttons[b].down()),
            Touch(b) => on(c.touched & 1 << b != 0 || behind(b) == Some(true)),
            StickX => axis(c.stick[0], -1.0),
            StickY => axis(c.stick[1], -1.0),
            Trigger => behind(button::TRIGGER).map_or(axis(c.trigger, 0.0), on),
            Grip => behind(button::GRIP).map_or(axis(c.grip, 0.0), on),
        }
    }
}

/// What SteamVR has been shown of one button's edges.
#[derive(Clone, Copy, Debug, Default)]
struct Button {
    /// The count of the last edge shown.
    shown: u8,
    /// When it was shown, and when SteamVR was told it happened.
    at_ns: u64,
    told_ns: u64,
    /// The client has counted an edge that is not shown yet.
    waits: bool,
}

impl Button {
    fn down(&self) -> bool {
        self.shown % 2 == 1
    }

    /// Shows the next edge, once the last one has had [`SHOWN_FOR_NS`], of a button the client
    /// counts `newest` edges of in a report from `reported_ns`. Past two waiting edges, whole
    /// pairs are skipped, so SteamVR is at most two edges' time behind. An edge that waited, or
    /// came with another, happens now; any other happened at its report, and none before the
    /// last.
    fn look(&mut self, newest: u8, reported_ns: u64, now_ns: u64) {
        let came = newest.wrapping_sub(self.shown);
        let mut behind = if came > 2 { 2 - came % 2 } else { came };
        self.shown = newest.wrapping_sub(behind);
        if behind > 0 && now_ns.saturating_sub(self.at_ns) >= SHOWN_FOR_NS {
            let alone = came == 1 && !self.waits;
            let happened = if alone { reported_ns } else { now_ns };
            self.told_ns = happened.max(self.told_ns);
            (self.shown, self.at_ns) = (self.shown.wrapping_add(1), now_ns);
            behind -= 1;
        }
        self.waits = behind > 0;
    }
}

type Input = (&'static str, Source);

/// What SteamVR takes the controllers for. Each pair is left, then right.
pub struct Kind {
    pub controller_type: &'static str,
    profile: &'static str,
    tracking_system: &'static str,
    manufacturer: &'static str,
    /// No two devices of the driver share one: vrserver refuses the second.
    serials: [&'static str; 2],
    models: [&'static str; 2],
    /// A model of a driver's own `resources/rendermodels` has the driver's name in braces first.
    render_models: [&'static str; 2],
    /// The inputs both hands have, then each hand's own.
    both: &'static [Input],
    own: [&'static [Input]; 2],
}

/// Oculus Touch, which most SteamVR games bind. The names are those SteamVR gives a Touch it
/// simulates itself (`simulation_settings` in its `touch_profile.json`). That profile has no
/// menu button, so Create and Options reach no game, and a system button on the left hand only.
/// OpenVR's driver docs reserve `/input/system/click` for the dashboard and let any device create
/// it, so the right hand has one too.
static TOUCH: Kind = Kind {
    controller_type: "oculus_touch",
    profile: "{oculus}/input/touch_profile.json",
    tracking_system: "oculus",
    manufacturer: "Oculus",
    serials: ["punktfunk-controller-left", "punktfunk-controller-right"],
    models: [
        "Oculus Quest2 (Left Controller)",
        "Oculus Quest2 (Right Controller)",
    ],
    render_models: [
        "oculus_quest2_controller_left",
        "oculus_quest2_controller_right",
    ],
    both: &[
        ("/input/joystick/x", StickX),
        ("/input/joystick/y", StickY),
        ("/input/joystick/click", Press(button::STICK)),
        ("/input/joystick/touch", Touch(button::STICK)),
        ("/input/trigger/value", Trigger),
        ("/input/trigger/touch", Touch(button::TRIGGER)),
        ("/input/grip/value", Grip),
        ("/input/grip/touch", Touch(button::GRIP)),
        ("/input/system/click", Press(button::SYSTEM)),
        ("/input/system/touch", Touch(button::SYSTEM)),
    ],
    own: [
        &[
            ("/input/x/click", Press(button::LOWER)),
            ("/input/x/touch", Touch(button::LOWER)),
            ("/input/y/click", Press(button::UPPER)),
            ("/input/y/touch", Touch(button::UPPER)),
        ],
        &[
            ("/input/a/click", Press(button::LOWER)),
            ("/input/a/touch", Touch(button::LOWER)),
            ("/input/b/click", Press(button::UPPER)),
            ("/input/b/touch", Touch(button::UPPER)),
        ],
    ],
};

/// The PlayStation VR2 Sense, by the profile and the render models in this driver's own `resources`
/// folder. SteamVR's Steam Link driver has another profile for the same type. A game without a Sense
/// binding gets its Touch binding, by the remapping file the profile names, and is told of a Touch.
/// The profile has no binding for SteamVR's dashboard and none for games on SteamVR's older input,
/// so only a developer picks this kind ([`forced`]). PS, Create and Options have no touch sensor.
static SENSE: Kind = Kind {
    controller_type: "playstation_vr2_sense",
    profile: "{punktfunk}/input/playstation_vr2_sense_profile.json",
    tracking_system: "playstation_vr2",
    manufacturer: "Sony",
    serials: ["punktfunk-sense-left", "punktfunk-sense-right"],
    models: ["PlayStation VR2 Sense Left", "PlayStation VR2 Sense Right"],
    render_models: [
        "{punktfunk}playstation_vr2_sense_left",
        "{punktfunk}playstation_vr2_sense_right",
    ],
    both: &[
        ("/input/joystick/x", StickX),
        ("/input/joystick/y", StickY),
        ("/input/joystick/click", Press(button::STICK)),
        ("/input/joystick/touch", Touch(button::STICK)),
        ("/input/trigger_sensor/value", Trigger),
        ("/input/trigger_sensor/click", Press(button::TRIGGER)),
        ("/input/trigger_sensor/touch", Touch(button::TRIGGER)),
        ("/input/grip_sensor/value", Grip),
        ("/input/grip_sensor/click", Press(button::GRIP)),
        ("/input/grip_sensor/touch", Touch(button::GRIP)),
        ("/input/ps/click", Press(button::SYSTEM)),
        ("/input/system/click", Press(button::SYSTEM)),
    ],
    own: [
        &[
            ("/input/square/click", Press(button::LOWER)),
            ("/input/square/touch", Touch(button::LOWER)),
            ("/input/triangle/click", Press(button::UPPER)),
            ("/input/triangle/touch", Touch(button::UPPER)),
            ("/input/create/click", Press(button::MENU)),
        ],
        &[
            ("/input/cross/click", Press(button::LOWER)),
            ("/input/cross/touch", Touch(button::LOWER)),
            ("/input/circle/click", Press(button::UPPER)),
            ("/input/circle/touch", Touch(button::UPPER)),
            ("/input/options/click", Press(button::MENU)),
        ],
    ],
};

/// A Sense that SteamVR draws as one and binds as a [`TOUCH`]: games and the dashboard get the
/// Touch's own bindings.
static SENSE_AS_TOUCH: Kind = Kind {
    serials: [
        "punktfunk-sense-as-touch-left",
        "punktfunk-sense-as-touch-right",
    ],
    render_models: SENSE.render_models,
    ..TOUCH
};

static KINDS: [&Kind; DEVICES / 2] = [&TOUCH, &SENSE_AS_TOUCH, &SENSE];

/// The kind a controller of the client's [`model`] number `model` is, unless `forced` names one. A
/// Sense has a Touch's inputs, which most games bind. So has a model the driver does not know,
/// and SteamVR draws that one as a Touch too.
fn kind(model: u16, forced: Option<&'static Kind>) -> &'static Kind {
    forced.unwrap_or(match model {
        model::PSVR2_SENSE => &SENSE_AS_TOUCH,
        _ => &TOUCH,
    })
}

/// The kind a developer forces on every controller by its `name` in `PUNKTFUNK_VR_CONTROLLER`.
pub fn forced(name: &str) -> Option<&'static Kind> {
    match name {
        "touch" => Some(&TOUCH),
        "sense" => Some(&SENSE),
        _ => None,
    }
}

/// One controller SteamVR has activated.
pub struct Device {
    id: u32,
    container: u64,
    inputs: Vec<(u64, Source)>,
    haptic: u64,
    /// The charge SteamVR holds: percent, and whether it charges.
    charge: Option<(u32, bool)>,
}

impl Device {
    /// Creates the controller's inputs and its haptic output with `create`, which gives a
    /// component's handle, or 0 when vrserver refused it.
    pub fn new(
        kind: &Kind,
        hand: usize,
        (id, container): (u32, u64),
        mut create: impl FnMut(&str, Component) -> u64,
    ) -> Device {
        let all = kind.both.iter().chain(kind.own[hand]);
        let inputs = all.map(|(path, source)| (create(path, source.component()), *source));
        Device {
            id,
            container,
            inputs: inputs.filter(|(handle, _)| *handle != 0).collect(),
            haptic: create(HAPTIC, Component::Haptic),
            charge: None,
        }
    }
}

/// Names the controller to SteamVR.
pub fn set_props(kind: &Kind, hand: usize, container: u64) {
    let registered = format!("{}/{}", kind.tracking_system, kind.serials[hand]);
    for (p, v) in [
        (prop::TRACKING_SYSTEM_NAME, kind.tracking_system),
        (prop::MODEL_NUMBER, kind.models[hand]),
        (prop::SERIAL_NUMBER, kind.serials[hand]),
        (prop::RENDER_MODEL_NAME, kind.render_models[hand]),
        (prop::MANUFACTURER_NAME, kind.manufacturer),
        (prop::REGISTERED_DEVICE_TYPE, registered.as_str()),
        (prop::INPUT_PROFILE_PATH, kind.profile),
        (prop::CONTROLLER_TYPE, kind.controller_type),
    ] {
        ffi::prop_str(container, p, v);
    }
    // `TrackedControllerRole_LeftHand` is 1, the right hand's is 2.
    ffi::pf_shim_prop_i32(container, prop::CONTROLLER_ROLE_HINT, hand as i32 + 1);
    // For games on OpenVR's older input calls, as `touch_profile.json` has it: system, menu, grip,
    // A, axes 0 to 2; a joystick (2), then two triggers (3).
    let buttons = [0, 1, 2, 7, 32, 33, 34].map(|b| 1u64 << b);
    ffi::pf_shim_prop_u64(container, prop::SUPPORTED_BUTTONS, buttons.iter().sum());
    for (p, v) in (prop::AXIS0_TYPE..).zip([2, 3, 3]) {
        ffi::pf_shim_prop_i32(container, p, v);
    }
}

/// One hand's controller of one kind, over the driver's life.
struct Hand {
    kind: &'static Kind,
    /// vrserver took the device.
    added: bool,
    /// When a controller that is not added may be offered, after a refusal.
    offer_ns: u64,
    /// The client has a controller of this kind in this hand now.
    connected: bool,
    /// What SteamVR was shown of each [`button`]; `None` while the controller is gone or silent.
    /// The first edges after that are where the count starts, not edges to show.
    buttons: Option<[Button; 8]>,
    /// What the input log last told of.
    logged: Held,
    /// When the last vibration ends.
    vibration_end_ns: u64,
    device: Option<Device>,
}

/// What one `RunFrame` tells vrserver about one controller.
#[derive(Debug, PartialEq)]
pub enum Step {
    Nothing,
    Add,
    Update(Update),
}

#[derive(Debug, PartialEq)]
pub struct Update {
    pub id: u32,
    pub container: u64,
    pub pose: PfPose,
    /// Each input's handle, kind and value, and how long ago it changed: seconds, 0 or negative.
    pub inputs: Vec<(u64, Component, f32, f64)>,
    /// The charge, when it changed: percent, and whether it charges.
    pub charge: Option<(u32, bool)>,
    /// For a new report of the controller: when the read before was, which did not find it.
    pub missed_ns: Option<u64>,
    /// For the input log, when it is on and something changed: what was held before, what is now,
    /// and the trigger's travel as SteamVR gets it.
    changed: Option<(Held, Held, f32)>,
}

impl Update {
    /// The input log's line on the controller of `hand`: `left controller: trigger pressed at 0.42`.
    fn log_line(&self, hand: usize) -> Option<String> {
        let (was, now, travel) = self.changed?;
        Some(format!(
            "{} controller: {}",
            NAMES[hand],
            now.since(was, travel)
        ))
    }
}

impl Hand {
    fn new(kind: &'static Kind) -> Hand {
        Hand {
            kind,
            added: false,
            offer_ns: 0,
            connected: false,
            buttons: None,
            logged: Held::default(),
            vibration_end_ns: 0,
            device: None,
        }
    }

    /// The step for sample `s`, the newest one at `now_ns`, with the `headset` activated or not.
    /// Outside a session `s` is the empty sample, which has no controllers. `forced` is [`kind`]'s.
    fn step(
        &mut self,
        hand: usize,
        s: &PoseSample,
        headset: bool,
        forced: Option<&'static Kind>,
        now_ns: u64,
    ) -> Step {
        let there = [present::LEFT_CONTROLLER, present::RIGHT_CONTROLLER][hand];
        let (c, grip) = [(&s.left, &s.left_hand), (&s.right, &s.right_hand)][hand];
        self.connected = s.present & there != 0 && std::ptr::eq(kind(c.model, forced), self.kind);
        let live = self.connected && !pose::stale(c.reported_ns, now_ns);
        self.buttons = live.then(|| {
            let start = |shown| Button {
                shown,
                at_ns: now_ns,
                ..Button::default()
            };
            let mut buttons = self.buttons.unwrap_or_else(|| c.edges.0.map(start));
            for (b, newest) in buttons.iter_mut().zip(c.edges.0) {
                b.look(newest, c.reported_ns, now_ns);
            }
            buttons
        });
        let Some(d) = self.device.as_mut() else {
            if !(headset && live && !self.added && now_ns >= self.offer_ns) {
                return Step::Nothing;
            }
            self.offer_ns = now_ns + ADD_AGAIN_NS;
            return Step::Add;
        };
        let input = |source: Source| {
            let Some(buttons) = &self.buttons else {
                return (0.0, 0.0);
            };
            // A live report is at most half a second old, as far back as SteamVR's offset goes.
            let told = source.button().map_or(0, |b| buttons[b].told_ns);
            let ago = now_ns.saturating_sub(c.reported_ns.max(told));
            (source.value(c, buttons), -(ago as f64) / 1e9)
        };
        let charge =
            (live && c.charge <= 100).then_some((u32::from(c.charge), c.power == power::CHARGING));
        let news = charge.filter(|_| charge != d.charge);
        d.charge = charge.or(d.charge);
        Step::Update(Update {
            id: d.id,
            container: d.container,
            pose: if self.connected {
                pose::controller(grip, hand == 0, s.pose_ns, now_ns)
            } else {
                pose::disconnected()
            },
            inputs: (d.inputs.iter())
                .map(|(handle, source)| {
                    let (value, offset) = input(*source);
                    (*handle, source.component(), value, offset)
                })
                .collect(),
            charge: news,
            missed_ns: None,
            changed: None,
        })
    }

    /// What this step tells SteamVR is held, by the edges shown: only what it has an input for. The
    /// trigger is pressed from its click point on, as the client counts it.
    fn held(&self, c: &Controller) -> Held {
        let mut held = Held::default();
        let (Some(d), Some(shown)) = (&self.device, &self.buttons) else {
            return held;
        };
        for (_, input) in &d.inputs {
            let Some(b) = input.button() else { continue };
            let (bits, input) = match input {
                Touch(_) => (&mut held.touched, Touch(b)),
                _ => (&mut held.pressed, Press(b)),
            };
            *bits |= u8::from(input.value(c, shown) != 0.0) << b;
        }
        held
    }
}

/// The buttons SteamVR is told are pressed and touched, a bit each by [`button`] number.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Held {
    pressed: u8,
    touched: u8,
}

impl Held {
    /// What changed since `was`, in the input log's words. A trigger's click names its `travel`: a
    /// Touch has no trigger click, so the travel is all a game gets of it there.
    fn since(self, was: Held, travel: f32) -> String {
        let mut changes = Vec::new();
        for (b, name) in BUTTONS.iter().enumerate() {
            for (now, was, on, off) in [
                (self.touched, was.touched, "touched", "let go"),
                (self.pressed, was.pressed, "pressed", "released"),
            ] {
                if (now ^ was) & 1 << b != 0 {
                    let word = if now & 1 << b != 0 { on } else { off };
                    let at = match (b, on) {
                        (button::TRIGGER, "pressed") => format!(" at {travel:.2}"),
                        _ => String::new(),
                    };
                    changes.push(format!("{name} {word}{at}"));
                }
            }
        }
        changes.join(", ")
    }
}

/// The controllers between `Init` and `Cleanup`.
pub struct Hands {
    /// The kind every controller is, whatever its model ([`forced`]).
    forced: Option<&'static Kind>,
    /// Log each button that changes, for a look at whether a press reached SteamVR.
    log_inputs: bool,
    state: Mutex<State>,
}

/// The link and the number of the session a sample is from. Each link numbers its own.
pub type Session = Option<(u64, u32)>;

struct State {
    /// By the number of the device ([`DEVICES`]).
    hands: [Hand; DEVICES],
    /// The last whole sample read, and its session.
    last: PoseSample,
    session: Session,
    /// When that read was; `None` before the session's first.
    read_ns: Option<u64>,
}

impl Hands {
    pub fn new(forced: Option<&'static Kind>, log_inputs: bool) -> Hands {
        Hands {
            forced,
            log_inputs,
            state: Mutex::new(State {
                hands: std::array::from_fn(|n| Hand::new(KINDS[n / 2])),
                last: PoseSample::default(),
                session: None,
                read_ns: None,
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Each device's step for sample `read` of `session`. `None` is a pose plane that no read
    /// settles on: the last sample of that session then stands until it is too old, so no input
    /// is held for longer. A new session counts its edges anew. A report is new by its stamp
    /// ([`pose::newer`]). The pose's stamp does not tell: it names a moment, which states repeat. A
    /// stale stamp does not either: the host moves one older than a second along with the time.
    pub fn steps(
        &self,
        read: Option<PoseSample>,
        session: Session,
        headset: bool,
        now_ns: u64,
    ) -> [Step; DEVICES] {
        let state = &mut *self.state();
        if state.session != session {
            (state.session, state.last) = (session, PoseSample::default());
            state.read_ns = None;
            state.hands.iter_mut().for_each(|h| h.buttons = None);
        }
        let reported = |s: &PoseSample| [s.left.reported_ns, s.right.reported_ns];
        let old = reported(&state.last);
        let missed_ns = read.and_then(|read| {
            state.last = read;
            state.read_ns.replace(now_ns)
        });
        let State { hands, last, .. } = state;
        let new = reported(last);
        std::array::from_fn(|n| {
            let (h, hand) = (&mut hands[n], n % 2);
            let mut step = h.step(hand, last, headset, self.forced, now_ns);
            if let Step::Update(u) = &mut step {
                let news = h.connected
                    && pose::newer(new[hand], old[hand])
                    && !pose::stale(new[hand], now_ns);
                u.missed_ns = missed_ns.filter(|_| news);
                if self.log_inputs {
                    let now = h.held([&last.left, &last.right][hand]);
                    let was = std::mem::replace(&mut h.logged, now);
                    let shown = h.buttons.unwrap_or_default();
                    let travel = Trigger.value([&last.left, &last.right][hand], &shown);
                    u.changed = (was != now).then_some((was, now, travel));
                }
            }
            step
        })
    }

    /// Tells vrserver [`Self::steps`], and `waits` how long each new report can have waited for it.
    /// Disconnected controllers go first: a hand whose kind changes never has two connected.
    /// No lock is held while vrserver is called: it may call [`Self::activate`] from inside an add.
    pub fn follow(
        &self,
        read: Option<PoseSample>,
        session: Session,
        headset: bool,
        now_ns: u64,
        waits: &Times,
    ) {
        let steps = self.steps(read, session, headset, now_ns);
        let mut steps: Vec<_> = steps.into_iter().enumerate().collect();
        steps.sort_by_key(|(_, step)| !matches!(step, Step::Update(u) if u.pose.connected == 0));
        for (n, step) in steps {
            let (kind, hand) = (KINDS[n / 2], n % 2);
            match step {
                Step::Nothing => {}
                Step::Add => {
                    let name = NAMES[hand];
                    let added = ffi::add_controller(n, kind.serials[hand]);
                    self.state().hands[n].added = added;
                    ffi::log(&match added {
                        true => format!(
                            "{name} controller as {}, drawn as {}",
                            kind.controller_type, kind.render_models[hand]
                        ),
                        false => format!("{name} controller add refused by vrserver"),
                    });
                }
                Step::Update(u) => {
                    ffi::pose_updated(u.id, &u.pose);
                    let line = u.log_line(hand);
                    if let Some(ns) = u.missed_ns {
                        let wait_ns = pf_vr_proto::monotonic_ns().saturating_sub(ns);
                        waits.add(Duration::from_nanos(wait_ns));
                    }
                    for (component, kind, value, offset_s) in u.inputs {
                        ffi::input_updated(component, kind, value, offset_s);
                    }
                    if let Some(line) = line {
                        ffi::log(&line);
                    }
                    if let Some((percent, charging)) = u.charge {
                        let (c, level) = (u.container, percent as f32 / 100.0);
                        ffi::pf_shim_prop_bool(c, prop::DEVICE_PROVIDES_BATTERY_STATUS, true);
                        ffi::pf_shim_prop_f32(c, prop::DEVICE_BATTERY_PERCENTAGE, level);
                        ffi::pf_shim_prop_bool(c, prop::DEVICE_IS_CHARGING, charging);
                    }
                }
            }
        }
    }

    /// Names controller device `n` to SteamVR and creates its inputs.
    pub fn activate(&self, n: usize, id: u32, container: u64) {
        let (kind, hand) = (KINDS[n / 2], n % 2);
        set_props(kind, hand, container);
        let device = Device::new(kind, hand, (id, container), |path, kind| {
            let handle = ffi::component(container, path, kind);
            if handle == 0 {
                ffi::log(&format!("controller input {path} refused by vrserver"));
            }
            handle
        });
        self.state().hands[n].device = Some(device);
    }

    pub fn deactivate(&self, n: usize) {
        self.state().hands[n].device = None;
    }

    /// The pulse for the host when SteamVR vibrates `component` at `now_ns`: on the connected
    /// controller that owns it, else nowhere. No duration is one pulse, by OpenVR's driver docs,
    /// here one period of its frequency. No amplitude is the stop, which only a controller that
    /// may still vibrate gets. A vibration without a frequency is none.
    pub fn pulse(
        &self,
        component: u64,
        duration_s: f32,
        frequency_hz: f32,
        amplitude: f32,
        now_ns: u64,
    ) -> Option<Haptic> {
        let hands = &mut self.state().hands;
        let owns =
            |h: &Hand| h.connected && h.device.as_ref().is_some_and(|d| d.haptic == component);
        let n = hands.iter().position(owns).filter(|_| component != 0)?;
        let stop = amplitude <= 0.0;
        let none = frequency_hz.is_nan() || amplitude.is_nan() || (!stop && frequency_hz <= 0.0);
        let vibration_end_ns = &mut hands[n].vibration_end_ns;
        if none || (stop && now_ns >= *vibration_end_ns) {
            return None;
        }
        let frequency_hz = frequency_hz.clamp(HAPTIC_HZ.0, HAPTIC_HZ.1);
        let duration_s = if duration_s > 0.0 {
            duration_s.min(HAPTIC_MAX_S)
        } else {
            1.0 / frequency_hz
        };
        if !stop {
            *vibration_end_ns = (*vibration_end_ns).max(now_ns + (duration_s * 1e9) as u64);
        }
        Some(Haptic {
            device: n as u32 % 2,
            frequency_hz,
            amplitude: amplitude.clamp(0.0, 1.0),
            duration_s,
        })
    }
}

#[cfg(test)]
mod resources;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use pf_vr_proto::pose::{tracking, BodyPose, Edges, CHARGE_UNKNOWN};
    use std::collections::BTreeMap;

    const NOW: u64 = 2_000_000_000;
    const MS: u64 = 1_000_000;
    const SESSION: Session = Some((1, 1));
    const LEFT: usize = 0;
    const RIGHT: usize = 1;

    /// A controller activated as `kind`, with the path behind each handle. Handles start at `base`
    /// + 1; the haptic output has the last one.
    pub(crate) fn activated(kind: &Kind, hand: usize, base: u64) -> (Device, Vec<String>) {
        let mut paths = Vec::new();
        let device = Device::new(kind, hand, (hand as u32 + 5, 70), |path, _| {
            paths.push(path.to_string());
            base + paths.len() as u64
        });
        (device, paths)
    }

    /// A sample from `ns` with both controllers tracked and idle.
    pub(crate) fn both(ns: u64) -> PoseSample {
        let hand = BodyPose {
            orientation: [1.0, 0.0, 0.0, 0.0],
            tracking: tracking::TRACKED,
            ..BodyPose::default()
        };
        let idle = Controller {
            model: model::PSVR2_SENSE,
            charge: CHARGE_UNKNOWN,
            reported_ns: ns,
            ..Controller::default()
        };
        PoseSample {
            pose_ns: ns,
            present: !present::EYES & 0b11_1111,
            left_hand: hand,
            right_hand: hand,
            left: idle,
            right: idle,
            ..PoseSample::default()
        }
    }

    /// Both controllers activated as Touch, with a motor's component each.
    pub(crate) fn both_there() -> (Hands, [u64; 2]) {
        let hands = Hands::new(Some(&TOUCH), false);
        let motors = [0, 1].map(|hand| {
            let (device, paths) = activated(&TOUCH, hand, 100 * hand as u64);
            let motor = 100 * hand as u64 + paths.len() as u64;
            hands.state().hands[hand] = Hand {
                added: true,
                device: Some(device),
                ..Hand::new(&TOUCH)
            };
            motor
        });
        (hands, motors)
    }

    /// The steps of the Touch of each hand.
    fn touches([left, right, ..]: [Step; DEVICES]) -> [Step; 2] {
        [left, right]
    }

    fn update(h: &mut Hand, hand: usize, s: &PoseSample) -> Update {
        match h.step(hand, s, true, Some(h.kind), NOW) {
            Step::Update(u) => u,
            other => panic!("no update: {other:?}"),
        }
    }

    /// The inputs that are not at rest when SteamVR hears of `s`, by path.
    fn moved(kind: &'static Kind, hand: usize, s: &PoseSample) -> BTreeMap<String, f32> {
        let (device, paths) = activated(kind, hand, 0);
        let mut h = Hand {
            device: Some(device),
            ..Hand::new(kind)
        };
        let inputs = update(&mut h, hand, s).inputs;
        assert_eq!(
            inputs.len(),
            paths.len() - 1,
            "every input, and not the haptic output"
        );
        (inputs.into_iter())
            .filter(|(_, _, v, _)| *v != 0.0)
            .map(|(handle, _, v, _)| (paths[handle as usize - 1].clone(), v))
            .collect()
    }

    /// `hand`'s inputs that move when the wire's `button` is pressed, or touched, on it. A
    /// pressed grip has its travel at 1, as the Sense's has no travel.
    fn lit(kind: &'static Kind, hand: usize, button: usize, press: bool) -> Vec<String> {
        let mut s = both(NOW);
        let c = if hand == LEFT {
            &mut s.left
        } else {
            &mut s.right
        };
        if press {
            c.edges.0[button] = 1;
            c.grip = f32::from(u8::from(button == button::GRIP));
        } else {
            c.touched = 1 << button;
        }
        let moved = moved(kind, hand, &s);
        assert!(moved.values().all(|v| *v == 1.0), "{moved:?}");
        moved.into_keys().collect()
    }

    /// A button, and the inputs it moves on the left and on the right hand: pressed, touched.
    type Row = (
        usize,
        [&'static [&'static str]; 2],
        [&'static [&'static str]; 2],
    );

    /// Each button of the wire moves its own inputs, on its own hand. The lower face button is
    /// Cross or Square, SteamVR's A or X.
    #[test]
    fn each_button_moves_the_inputs_of_its_profile() {
        use button::{GRIP, LOWER, MENU, STICK, SYSTEM, TRIGGER, UPPER};
        let touch: &[Row] = &[
            (
                LOWER,
                [&["x/click"], &["x/touch"]],
                [&["a/click"], &["a/touch"]],
            ),
            (
                UPPER,
                [&["y/click"], &["y/touch"]],
                [&["b/click"], &["b/touch"]],
            ),
            (
                STICK,
                [&["joystick/click"], &["joystick/touch"]],
                [&["joystick/click"], &["joystick/touch"]],
            ),
            (
                TRIGGER,
                [&[], &["trigger/touch"]],
                [&[], &["trigger/touch"]],
            ),
            (
                GRIP,
                [&["grip/value"], &["grip/touch"]],
                [&["grip/value"], &["grip/touch"]],
            ),
            (
                SYSTEM,
                [&["system/click"], &["system/touch"]],
                [&["system/click"], &["system/touch"]],
            ),
            (MENU, [&[], &[]], [&[], &[]]),
        ];
        let sense: &[Row] = &[
            (
                LOWER,
                [&["square/click"], &["square/touch"]],
                [&["cross/click"], &["cross/touch"]],
            ),
            (
                UPPER,
                [&["triangle/click"], &["triangle/touch"]],
                [&["circle/click"], &["circle/touch"]],
            ),
            (
                STICK,
                [&["joystick/click"], &["joystick/touch"]],
                [&["joystick/click"], &["joystick/touch"]],
            ),
            (
                TRIGGER,
                [&["trigger_sensor/click"], &["trigger_sensor/touch"]],
                [&["trigger_sensor/click"], &["trigger_sensor/touch"]],
            ),
            (
                GRIP,
                [
                    &["grip_sensor/click", "grip_sensor/value"],
                    &["grip_sensor/touch"],
                ],
                [
                    &["grip_sensor/click", "grip_sensor/value"],
                    &["grip_sensor/touch"],
                ],
            ),
            (
                SYSTEM,
                [&["ps/click", "system/click"], &[]],
                [&["ps/click", "system/click"], &[]],
            ),
            (MENU, [&["create/click"], &[]], [&["options/click"], &[]]),
        ];
        for (kind, table) in [(&TOUCH, touch), (&SENSE, sense)] {
            for (button, left, right) in table {
                for (hand, want) in [(LEFT, left), (RIGHT, right)] {
                    for (paths, press) in want.iter().zip([true, false]) {
                        let want: Vec<String> =
                            paths.iter().map(|p| format!("/input/{p}")).collect();
                        let got = lit(kind, hand, *button, press);
                        assert_eq!(got, want, "{} {hand} {button}", kind.controller_type);
                    }
                }
            }
        }
    }

    /// Sticks, triggers and grips pass through, kept in SteamVR's ranges; a value that is no
    /// number is at rest.
    #[test]
    fn the_axes_stay_in_range() {
        let mut s = both(NOW);
        s.right.stick = [-0.25, 0.75];
        s.right.trigger = 0.5;
        s.right.grip = 0.5;
        let path = |p: &str| format!("/input/{p}");
        let want = [
            ("joystick/x", -0.25),
            ("joystick/y", 0.75),
            ("trigger/value", 0.5),
            ("grip/value", 0.5),
        ];
        let want: BTreeMap<_, _> = want.map(|(p, v)| (path(p), v)).into();
        assert_eq!(moved(&TOUCH, RIGHT, &s), want);
        s.right.stick = [-3.0, 7.0];
        (s.right.trigger, s.right.grip) = (2.0, 2.0);
        let full = [
            ("joystick/x", -1.0),
            ("joystick/y", 1.0),
            ("trigger/value", 1.0),
            ("grip/value", 1.0),
        ];
        let full: BTreeMap<_, _> = full.map(|(p, v)| (path(p), v)).into();
        assert_eq!(moved(&TOUCH, RIGHT, &s), full);
        s.right.stick = [f32::NAN, f32::INFINITY];
        (s.right.trigger, s.right.grip) = (-1.0, f32::NAN);
        assert!(moved(&TOUCH, RIGHT, &s).is_empty());
    }

    /// Each controller is added once, when the client first tracks it, and the other one is not.
    /// Gone from the poses it reads as disconnected, and it comes back as the same device.
    #[test]
    fn a_controller_is_added_once_and_comes_back_as_itself() {
        let touch = Some(&TOUCH);
        let mut hands = [Hand::new(&TOUCH), Hand::new(&TOUCH)];
        let mut s = both(NOW);
        s.present &= !present::LEFT_CONTROLLER;
        let none = PoseSample::default();
        for hand in [LEFT, RIGHT] {
            let step = hands[hand].step(hand, &none, true, touch, NOW);
            assert_eq!(step, Step::Nothing);
        }
        let left = hands[LEFT].step(LEFT, &s, true, touch, NOW);
        assert_eq!(left, Step::Nothing, "a hand pose is no controller");
        let right = hands[RIGHT].step(RIGHT, &s, true, touch, NOW);
        assert_eq!(right, Step::Add);
        hands[RIGHT].added = true;
        let later = NOW + 2 * ADD_AGAIN_NS;
        let waits = hands[RIGHT].step(RIGHT, &both(later), true, touch, later);
        assert_eq!(waits, Step::Nothing, "not activated yet");
        let (device, _) = activated(&TOUCH, RIGHT, 0);
        hands[RIGHT].device = Some(device);
        let there = update(&mut hands[RIGHT], RIGHT, &s);
        assert_eq!((there.id, there.container), (6, 70));
        assert_eq!((there.pose.connected, there.pose.valid), (1, 1));
        // The raw pose of the right hand: the palm is at the origin, so x is the model's own.
        assert!((there.pose.position[0] - 0.007).abs() < 1e-9);
        for gone in [
            &none,
            &PoseSample {
                present: s.present & !present::RIGHT_CONTROLLER,
                ..s
            },
        ] {
            let left = update(&mut hands[RIGHT], RIGHT, gone);
            assert_eq!((left.id, left.pose), (6, pose::disconnected()));
        }
        assert_eq!(update(&mut hands[RIGHT], RIGHT, &s), there);
    }

    /// vrserver hears of a controller once the headset is there, from a sample of this session,
    /// and after a refusal only every [`ADD_AGAIN_NS`]. An added one is updated without the
    /// headset too, so its releases go out.
    #[test]
    fn an_add_waits_for_the_headset_and_a_fresh_sample() {
        let add = |h: &mut Hand, sample_ns, headset, now_ns| {
            h.step(LEFT, &both(sample_ns), headset, Some(h.kind), now_ns) == Step::Add
        };
        let mut h = Hand::new(&TOUCH);
        assert!(!add(&mut h, NOW, false, NOW), "no headset");
        assert!(!add(&mut h, NOW, true, NOW + pose::STALE_NS + 1), "stale");
        assert!(add(&mut h, NOW, true, NOW + pose::STALE_NS));
        let refused = NOW + pose::STALE_NS;
        for ns in [1, 10_000_000, ADD_AGAIN_NS - 1] {
            assert!(!add(&mut h, refused + ns, true, refused + ns), "{ns}");
        }
        let again = refused + ADD_AGAIN_NS;
        assert!(add(&mut h, again, true, again));
        h.device = Some(activated(&TOUCH, LEFT, 0).0);
        let without = h.step(LEFT, &PoseSample::default(), false, None, again);
        assert!(matches!(without, Step::Update(u) if u.pose.connected == 0));
    }

    /// A pose plane no read settles on keeps the last sample, and what it holds down, only until
    /// that sample is too old. Unread from the start, it has no controller.
    #[test]
    fn an_unreadable_plane_holds_nothing_for_long() {
        let empty = Hands::new(None, false).steps(None, SESSION, true, NOW);
        assert_eq!(empty, [const { Step::Nothing }; DEVICES]);
        let (hands, _) = both_there();
        let mut s = both(NOW);
        (s.left.trigger, s.right.trigger) = (1.0, 1.0);
        let held = |read, now_ns| {
            touches(hands.steps(read, SESSION, true, now_ns)).map(|step| match step {
                Step::Update(u) => u.inputs.iter().filter(|(_, _, v, _)| *v != 0.0).count(),
                other => panic!("no update: {other:?}"),
            })
        };
        assert_eq!(held(Some(s), NOW), [1, 1]);
        assert_eq!(held(None, NOW + pose::STALE_NS), [1, 1]);
        assert_eq!(held(None, NOW + pose::STALE_NS + 1), [0, 0]);
        assert_eq!(held(Some(both(NOW)), NOW), [0, 0]);
    }

    /// A hand's new report counts once, from the last read that settled before it. Nothing else
    /// counts: a new moment of the poses, the same report with its stamp moved by the clocks, a
    /// controller that is gone or silent, a session's first read.
    #[test]
    fn a_new_report_counts_from_the_read_that_missed_it() {
        let (hands, _) = both_there();
        let read = |read, session, ms| {
            touches(hands.steps(read, session, true, NOW + ms * MS)).map(|step| match step {
                Step::Update(u) => u.missed_ns.map(|ns| (ns - NOW) / MS),
                other => panic!("no update: {other:?}"),
            })
        };
        let mut s = both(NOW);
        assert_eq!(read(Some(s), SESSION, 0), [None; 2], "the first read");
        for (n, noise_ns) in [60_000, 0, 90_000, 30_000].into_iter().enumerate() {
            s.pose_ns = NOW + 8 * n as u64 * MS + noise_ns;
            (s.left.reported_ns, s.right.reported_ns) = (NOW + noise_ns, NOW + 90_000 - noise_ns);
            assert_eq!(read(Some(s), SESSION, 1), [None; 2], "the same reports");
        }
        s.right.reported_ns = NOW + 5 * MS / 2;
        assert_eq!(read(None, SESSION, 5), [None; 2], "no whole read");
        assert_eq!(read(Some(s), SESSION, 10), [None, Some(1)], "a report");
        assert_eq!(read(Some(s), SESSION, 20), [None; 2], "once");
        s.left = Controller::default();
        s.right.reported_ns += 20 * MS;
        assert_eq!(read(Some(s), SESSION, 30), [None, Some(20)], "one gone");
        for ms in [1500, 1510] {
            s.right.reported_ns = NOW + (ms - 1000) * MS;
            assert_eq!(read(Some(s), SESSION, ms), [None; 2], "silent");
        }
        let next = SESSION.map(|(link, session)| (link, session + 1));
        s.right.reported_ns = NOW + 1520 * MS;
        assert_eq!(read(Some(s), next, 1520), [None; 2], "a new session");
    }

    /// Nothing stays held when a controller goes, when the session ends, or when the controller
    /// falls silent, however new the poses are. Lost to the cameras alone, a controller keeps its
    /// buttons.
    #[test]
    fn a_controller_that_goes_releases_everything() {
        let mut held = both(NOW);
        held.left.edges = Edges([1; 8]);
        held.left.touched = !0;
        held.left.stick = [1.0, -1.0];
        (held.left.trigger, held.left.grip) = (1.0, 1.0);
        let all = TOUCH.both.len() + TOUCH.own[LEFT].len();
        assert_eq!(moved(&TOUCH, LEFT, &held).len(), all);
        let gone = PoseSample {
            present: held.present & !present::LEFT_CONTROLLER,
            ..held
        };
        let mut silent = held;
        silent.left.reported_ns = NOW - pose::STALE_NS - 1;
        for s in [gone, silent, PoseSample::default()] {
            assert!(moved(&TOUCH, LEFT, &s).is_empty());
        }
        let mut old_poses = held;
        old_poses.pose_ns = NOW - pose::STALE_NS - 1;
        let mut unseen = held;
        unseen.left_hand.tracking = tracking::LOST;
        for s in [old_poses, unseen] {
            assert_eq!(moved(&TOUCH, LEFT, &s).len(), all);
        }
    }

    /// Each controller is where its own hand is, and a pose ages by its own stamp: a controller
    /// that falls silent keeps its place, and one whose poses stop is lost.
    #[test]
    fn a_controllers_pose_is_its_own_hands() {
        let valid = |s: &PoseSample| {
            [LEFT, RIGHT].map(|hand| {
                let mut h = Hand {
                    device: Some(activated(&TOUCH, hand, 0).0),
                    ..Hand::new(&TOUCH)
                };
                update(&mut h, hand, s).pose.valid
            })
        };
        let mut s = both(NOW);
        s.right_hand.tracking = tracking::LOST;
        assert_eq!(valid(&s), [1, 0]);
        s.left.reported_ns = NOW - pose::STALE_NS - 1;
        assert_eq!(valid(&s), [1, 0], "a silent controller");
        (s.left.reported_ns, s.pose_ns) = (NOW, NOW - pose::STALE_NS - 1);
        assert_eq!(valid(&s), [0, 0], "old poses");
    }

    /// The right controller as `kind`, looked at as time goes by.
    struct Looked {
        hand: Hand,
        paths: Vec<String>,
    }

    impl Looked {
        fn new(kind: &'static Kind) -> Looked {
            let (device, paths) = activated(kind, RIGHT, 0);
            let hand = Hand {
                device: Some(device),
                ..Hand::new(kind)
            };
            Looked { hand, paths }
        }

        /// What SteamVR hears of `path` at `now_ns`, with the right controller as `c` has it:
        /// the value and the offset in ms.
        fn at(&mut self, now_ns: u64, c: Controller, path: &str) -> (f32, i64) {
            let s = PoseSample {
                right: c,
                ..both(now_ns)
            };
            let kind = Some(self.hand.kind);
            let Step::Update(u) = self.hand.step(RIGHT, &s, true, kind, now_ns) else {
                panic!("no update");
            };
            let path = self
                .paths
                .iter()
                .position(|p| *p == format!("/input/{path}"));
            let handle = path.expect("the kind has this input") as u64 + 1;
            let input = u.inputs.iter().find(|i| i.0 == handle).expect("told");
            (input.2, (input.3 * 1e3).round() as i64)
        }
    }

    /// A controller reported at `ns` whose `button` has `edges` behind it.
    fn pressed(ns: u64, button: usize, edges: u8) -> Controller {
        let mut c = both(ns).right;
        c.edges.0[button] = edges;
        c
    }

    /// A tap that comes whole between two looks is shown as one press of 25 ms, then a release, in
    /// every input that tells of it and in both identities, though nothing is down by then. So is
    /// one whose count wraps. A game that looks every 22.2 ms sees it.
    #[test]
    fn a_tap_between_two_looks_is_one_press() {
        let rows: [(&'static Kind, usize, &[&str]); 5] = [
            (&TOUCH, button::LOWER, &["a/click", "a/touch"]),
            (&TOUCH, button::GRIP, &["grip/value", "grip/touch"]),
            (&TOUCH, button::TRIGGER, &["trigger/value", "trigger/touch"]),
            (
                &SENSE,
                button::TRIGGER,
                &[
                    "trigger_sensor/click",
                    "trigger_sensor/value",
                    "trigger_sensor/touch",
                ],
            ),
            (
                &SENSE,
                button::GRIP,
                &[
                    "grip_sensor/click",
                    "grip_sensor/value",
                    "grip_sensor/touch",
                ],
            ),
        ];
        for (kind, button, paths) in rows {
            for (path, first) in paths.iter().flat_map(|p| [(p, 0u8), (p, 254)]) {
                let mut seen = Looked::new(kind);
                let idle = |t| pressed(t, button, first);
                assert_eq!(seen.at(NOW, idle(NOW), path).0, 0.0);
                // A look every 5 ms from 100 ms on; the tap is there from the first.
                let start = NOW + 100 * MS;
                let down: Vec<u64> = (0..20)
                    .map(|n| n * 5)
                    .filter(|ms| {
                        let t = start + ms * MS;
                        let c = pressed(t, button, first.wrapping_add(2));
                        seen.at(t, c, path).0 == 1.0
                    })
                    .collect();
                assert_eq!(down, [0, 5, 10, 15, 20], "{path} from {first}");
            }
        }
    }

    /// A release and a press between two looks show as a release, also on an analogue trigger
    /// that is pulled at both. Then the trigger's own travel shows again.
    #[test]
    fn a_trigger_let_go_and_pulled_again_shows_both() {
        let mut seen = Looked::new(&TOUCH);
        let pulled = |t, edges| Controller {
            trigger: 0.75,
            touched: 1 << button::TRIGGER,
            ..pressed(t, button::TRIGGER, edges)
        };
        let mut value = |ms: u64, edges| {
            let t = NOW + ms * MS;
            seen.at(t, pulled(t, edges), "trigger/value").0
        };
        assert_eq!(value(0, 1), 0.75);
        assert_eq!(value(100, 3), 0.0, "let go");
        assert_eq!(value(124, 3), 0.0);
        assert_eq!(value(125, 3), 0.75, "pulled again");
    }

    /// Edges past two are skipped in whole pairs: the last state is shown within 50 ms, whether
    /// they end down or up, and each edge shown has its 25 ms.
    #[test]
    fn many_taps_at_once_end_within_two_edges() {
        let shown = |edges: u8| {
            let mut seen = Looked::new(&TOUCH);
            seen.at(NOW, pressed(NOW, button::LOWER, 0), "a/click");
            let mut look = |ms: u64| {
                let t = NOW + (100 + ms) * MS;
                seen.at(t, pressed(t, button::LOWER, edges), "a/click").0
            };
            [0, 24, 25, 49, 50, 75].map(|ms| look(ms) as u8)
        };
        assert_eq!(shown(2), [1, 1, 0, 0, 0, 0]);
        assert_eq!(shown(8), [1, 1, 0, 0, 0, 0]);
        assert_eq!(shown(3), [1, 1, 1, 1, 1, 1]);
        assert_eq!(shown(9), [1, 1, 1, 1, 1, 1]);
    }

    /// The first edges of a session, and of a controller that was gone or silent, say what is held
    /// and are never replayed, whatever was counted before.
    #[test]
    fn a_start_replays_nothing() {
        let c = |t, edges| pressed(t, button::TRIGGER, edges);
        let clicks = |h: &Hands, read, session, now_ns| {
            let [_, Step::Update(u)] = touches(h.steps(read, session, true, now_ns)) else {
                panic!("no update");
            };
            // An edge shown late pulls the trigger and touches it.
            u.inputs.iter().filter(|(_, _, v, _)| *v != 0.0).count()
        };
        let sample = |t, right| PoseSample { right, ..both(t) };
        // What comes between the old count and the new one, 600 ms later.
        let silence = |h: &Hands, t: u64| {
            let silent = Some(sample(t, c(NOW, 2)));
            assert_eq!(clicks(h, silent, SESSION, t), 0, "silent");
        };
        let absence = |h: &Hands, t: u64| {
            let mut s = both(t);
            s.present &= !present::RIGHT_CONTROLLER;
            assert_eq!(clicks(h, Some(s), SESSION, t), 0, "gone");
        };
        let nothing = |_: &Hands, _: u64| {};
        type Between<'a> = &'a dyn Fn(&Hands, u64);
        let rows: [(&str, Between, Session); 4] = [
            ("silence", &silence, SESSION),
            ("absence", &absence, SESSION),
            ("a new session", &nothing, Some((1, 2))),
            ("a new link", &nothing, Some((2, 1))),
        ];
        for (name, between, after) in rows {
            let (hands, _) = both_there();
            let idle = Some(sample(NOW, c(NOW, 2)));
            assert_eq!(clicks(&hands, idle, SESSION, NOW), 0);
            between(&hands, NOW + 550 * MS);
            for ms in (600..700).step_by(5) {
                let t = NOW + ms * MS;
                let tapped = Some(sample(t, c(t, 6)));
                assert_eq!(clicks(&hands, tapped, after, t), 0, "{name}, {ms} ms");
            }
        }
        // A plane no read settles on at a session's start holds nothing of the last session.
        let (hands, _) = both_there();
        let mut held = sample(NOW, c(NOW, 1));
        held.right.trigger = 1.0;
        assert_eq!(clicks(&hands, Some(held), SESSION, NOW), 1);
        assert_eq!(clicks(&hands, None, Some((1, 2)), NOW), 0);
    }

    /// SteamVR hears when an input changed: an edge that came alone, and every value after it,
    /// at its report; an edge that waited or came with another, now. No input goes back before
    /// its last edge, and none is ahead of now. A release because the controller went is now.
    #[test]
    fn each_input_says_when_it_changed() {
        let click = "a/click";
        let mut seen = Looked::new(&TOUCH);
        // `edges` at `ms`, in a report that is `ago` ms old: the value and the offset.
        let mut at = |ms: u64, ago: i64, edges: u8, path: &str| {
            let t = NOW + ms * MS;
            let c = pressed((t as i64 - ago * MS as i64) as u64, button::LOWER, edges);
            seen.at(t, c, path)
        };
        assert_eq!(at(0, 10, 0, click), (0.0, -10), "idle");
        assert_eq!(at(100, 8, 1, click), (1.0, -8), "alone");
        assert_eq!(at(111, 19, 1, click), (1.0, -19), "the same report");
        assert_eq!(at(120, 2, 2, click), (1.0, -2), "the release waits");
        assert_eq!(at(125, 7, 2, click), (0.0, 0), "it waited");
        assert_eq!(at(130, 12, 2, click), (0.0, -5), "its report is older");
        assert_eq!(at(130, 12, 2, "joystick/x"), (0.0, -12), "another input");
        assert_eq!(at(140, 2, 2, click), (0.0, -2), "a newer report");
        assert_eq!(at(200, 8, 4, click), (1.0, 0), "two at once");
        assert_eq!(at(225, 8, 4, click), (0.0, 0));
        assert_eq!(at(300, 90, 5, click), (1.0, -75), "not before the last");
        assert_eq!(at(400, -30, 6, click), (0.0, 0), "a report ahead of now");
        assert_eq!(at(500, 8, 9, click), (1.0, 0), "three at once");
        assert_eq!(at(600, 500, 9, "joystick/x"), (0.0, -500));
        assert_eq!(at(700, 501, 9, click), (0.0, 0), "silent");
    }

    /// The charge goes out when it is known and changes; an unknown one says nothing.
    #[test]
    fn the_charge_goes_out_when_it_changes() {
        let (device, _) = activated(&TOUCH, LEFT, 0);
        let mut h = Hand {
            device: Some(device),
            ..Hand::new(&TOUCH)
        };
        let mut s = both(NOW);
        for (charge, power, want) in [
            (CHARGE_UNKNOWN, 1, None),
            (80, 1, Some((80, false))),
            (80, 1, None),
            (80, 2, Some((80, true))),
            (CHARGE_UNKNOWN, 2, None),
            (80, 2, None),
            (79, 3, Some((79, false))),
            (78, 4, Some((78, false))),
            (101, 2, None),
        ] {
            (s.left.charge, s.left.power) = (charge, power);
            assert_eq!(update(&mut h, LEFT, &s).charge, want);
        }
    }

    /// A Sense is drawn as one with a Touch's inputs, and every other number is a Touch. A
    /// developer's name for a kind goes before the model, and a word that names none changes nothing.
    #[test]
    fn the_model_picks_the_kind() {
        for (name, model, want) in [
            ("", model::PSVR2_SENSE, &SENSE_AS_TOUCH),
            ("", 0, &TOUCH),
            ("", 9, &TOUCH),
            ("touch", model::PSVR2_SENSE, &TOUCH),
            ("sense", model::PSVR2_SENSE, &SENSE),
            ("sense", 0, &SENSE),
            ("Sense", 0, &TOUCH),
            ("1", model::PSVR2_SENSE, &SENSE_AS_TOUCH),
        ] {
            let added = offered(name, [model, model]);
            assert_eq!(added, want.serials, "{name:?}, model {model}");
        }
    }

    /// The hands may hold different controllers, and each gets its own kind.
    #[test]
    fn each_hand_gets_the_kind_it_holds() {
        let (sense, touch) = (SENSE_AS_TOUCH.serials, TOUCH.serials);
        let added = offered("", [model::PSVR2_SENSE, 9]);
        assert_eq!(added, [touch[RIGHT], sense[LEFT]]);
        let added = offered("", [9, model::PSVR2_SENSE]);
        assert_eq!(added, [touch[LEFT], sense[RIGHT]]);
    }

    /// SteamVR binds a Sense by all that it binds a Touch by, and draws it as a Sense.
    #[test]
    fn a_sense_is_a_touch_but_for_its_picture() {
        let Kind {
            controller_type,
            profile,
            tracking_system,
            manufacturer,
            serials,
            models,
            render_models,
            both,
            own,
        } = SENSE_AS_TOUCH;
        assert_eq!(controller_type, TOUCH.controller_type);
        assert_eq!(profile, TOUCH.profile);
        assert_eq!(tracking_system, TOUCH.tracking_system);
        assert_eq!(manufacturer, TOUCH.manufacturer);
        assert_eq!(models, TOUCH.models);
        assert_eq!((both, own), (TOUCH.both, TOUCH.own));
        assert_ne!(serials, TOUCH.serials);
        assert_ne!(render_models, TOUCH.render_models);
        assert_eq!(render_models, SENSE.render_models);
    }

    /// A client that sends no controllers gets none, whatever kind is forced.
    #[test]
    fn a_client_without_controllers_adds_none() {
        let mut s = both(NOW);
        s.present &= !(present::LEFT_CONTROLLER | present::RIGHT_CONTROLLER);
        for name in ["", "sense"] {
            let steps = Hands::new(forced(name), false).steps(Some(s), SESSION, true, NOW);
            assert_eq!(steps, [const { Step::Nothing }; DEVICES]);
        }
    }

    /// The serial numbers added, by device number, for the models in the left and the right hand
    /// while `name` is the developer's name for a kind.
    fn offered(name: &str, models: [u16; 2]) -> Vec<&'static str> {
        let mut s = both(NOW);
        [s.left.model, s.right.model] = models;
        let steps = Hands::new(forced(name), false).steps(Some(s), SESSION, true, NOW);
        let added = (0..DEVICES).filter(|n| steps[*n] == Step::Add);
        added.map(|n| KINDS[n / 2].serials[n % 2]).collect()
    }

    /// Plays vrserver: it activates every device a step adds.
    fn accept(hands: &Hands, steps: &[Step; DEVICES]) {
        for n in (0..DEVICES).filter(|n| steps[*n] == Step::Add) {
            let (device, _) = activated(KINDS[n / 2], n % 2, 100 * n as u64);
            let mut state = hands.state();
            (state.hands[n].added, state.hands[n].device) = (true, Some(device));
        }
    }

    /// The controllers of a session are of its client's kind alone. Those another session added read
    /// as disconnected, hold nothing and play nothing, and come back with their kind.
    #[test]
    fn sessions_of_different_kinds_leave_no_controller_behind() {
        let hands = Hands::new(None, false);
        let sample = |model, now_ns| {
            let mut s = both(now_ns);
            for c in [&mut s.left, &mut s.right] {
                (c.model, c.trigger, c.edges.0[button::TRIGGER]) = (model, 1.0, 1);
            }
            Some(s)
        };
        // Each device: not added, or whether it is connected and holds an input.
        let look = |model, session, now_ns| {
            let steps = hands.steps(sample(model, now_ns), Some((1, session)), true, now_ns);
            accept(&hands, &steps);
            hands
                .steps(sample(model, now_ns), Some((1, session)), true, now_ns)
                .map(|step| match step {
                    Step::Update(u) => {
                        let held = u.inputs.iter().any(|(_, _, v, _)| *v != 0.0);
                        assert_eq!(u.pose.connected == 1, held);
                        Some(held)
                    }
                    Step::Nothing => None,
                    Step::Add => panic!("added twice"),
                })
        };
        let (here, gone) = (Some(true), Some(false));
        assert_eq!(look(1, 1, NOW), [None, None, here, here, None, None]);
        let next = look(0, 2, NOW + MS);
        assert_eq!(next, [here, here, gone, gone, None, None]);
        let motor = |n: usize| hands.state().hands[n].device.as_ref().unwrap().haptic;
        let plays = |n| {
            hands
                .pulse(motor(n), 0.1, 160.0, 1.0, NOW)
                .map(|p| p.device)
        };
        assert_eq!([0, 1, 2, 3].map(plays), [Some(0), Some(1), None, None]);
        let back = look(1, 3, NOW + 2 * MS);
        assert_eq!(back, [gone, gone, here, here, None, None]);
        assert_eq!([0, 1, 2, 3].map(plays), [None, None, Some(0), Some(1)]);
    }

    /// A hand's new report counts for the device that is connected, not for the other kind's too.
    #[test]
    fn a_report_counts_for_one_device_of_a_hand() {
        let hands = Hands::new(None, false);
        let mut missed = Vec::new();
        for (ms, model) in [(0, 0), (1, 1), (2, 1), (3, 1)] {
            let now_ns = NOW + ms * MS;
            let mut s = both(now_ns);
            (s.left.model, s.right.model) = (model, model);
            let steps = hands.steps(Some(s), SESSION, true, now_ns);
            accept(&hands, &steps);
            missed = steps
                .map(|step| matches!(step, Step::Update(u) if u.missed_ns.is_some()))
                .to_vec();
        }
        assert_eq!(missed, [false, false, true, true, false, false]);
    }

    /// vrserver refuses a serial number it has already.
    #[test]
    fn each_device_has_its_own_serial_number() {
        let all: std::collections::BTreeSet<_> = KINDS.iter().flat_map(|k| k.serials).collect();
        assert_eq!(all.len(), DEVICES);
    }

    /// An input vrserver refuses is never updated: its handle would be 0. Nor does a vibration of
    /// component 0 find the controller whose haptic output was refused.
    #[test]
    fn a_refused_component_is_left_out() {
        let mut n = 0;
        let device = Device::new(&TOUCH, LEFT, (5, 70), |path, _| {
            n += 1;
            if path == "/input/x/click" || path == HAPTIC {
                0
            } else {
                n
            }
        });
        let all = TOUCH.both.len() + TOUCH.own[LEFT].len();
        assert_eq!(device.inputs.len(), all - 1);
        assert!(device.inputs.iter().all(|(handle, _)| *handle != 0));
        let hands = Hands::new(Some(&TOUCH), false);
        hands.state().hands[LEFT].device = Some(device);
        hands.steps(Some(both(NOW)), SESSION, true, NOW);
        assert_eq!(hands.pulse(0, 0.1, 160.0, 1.0, NOW), None);
    }

    /// The input log's lines: each press, touch and release once, also of a tap that came whole
    /// between two looks. A trigger's click names its travel. The travel alone, a stick's place, a
    /// repeated report and a button that SteamVR has no input for are no change, and a controller that
    /// goes lets go of all. With the log off there is no line.
    #[test]
    fn the_input_log_tells_of_changes_alone() {
        let on = |log_inputs| {
            let (mut hands, _) = both_there();
            hands.log_inputs = log_inputs;
            hands
        };
        let changes = |hands: &Hands, ms: u64, right: Controller| {
            let t = NOW + ms * MS;
            let mut s = both(t);
            s.right = Controller {
                reported_ns: t,
                ..right
            };
            let steps = touches(hands.steps(Some(s), SESSION, true, t));
            [LEFT, RIGHT].map(|hand| match &steps[hand] {
                Step::Update(u) => u.log_line(hand).unwrap_or_default(),
                other => panic!("no update: {other:?}"),
            })
        };
        let line = |changes: &str| match changes {
            "" => String::new(),
            _ => format!("right controller: {changes}"),
        };
        let idle = Controller::default();
        let edges = |button, n| pressed(0, button, n);
        let pulled = Controller {
            touched: 1 << button::TRIGGER,
            trigger: 0.4,
            stick: [0.5, 0.0],
            ..idle
        };
        let clicked = Controller {
            trigger: 0.9,
            touched: pulled.touched,
            ..edges(button::TRIGGER, 1)
        };
        let hands = on(true);
        for (ms, right, want) in [
            (0, idle, ""),
            (10, pulled, "trigger touched"),
            (
                20,
                Controller {
                    trigger: 0.6,
                    ..pulled
                },
                "",
            ),
            (30, clicked, "trigger pressed at 0.90"),
            (
                40,
                Controller {
                    trigger: 1.0,
                    ..clicked
                },
                "",
            ),
            (100, idle, "trigger let go, trigger released at 0.00"),
        ] {
            assert_eq!(changes(&hands, ms, right), ["", &line(want)], "{ms} ms");
        }
        let hands = on(true);
        let tap = edges(button::LOWER, 2);
        let mut all = Controller { touched: !0, ..tap };
        all.edges.0[button::MENU] = 1;
        for (ms, right, want) in [
            (0, idle, ""),
            (100, tap, "lower touched, lower pressed"),
            (110, tap, ""),
            (125, tap, "lower let go, lower released"),
        ] {
            assert_eq!(changes(&hands, ms, right), ["", &line(want)], "{ms} ms");
        }
        let [_, held] = changes(&hands, 200, all);
        assert!(!held.contains("menu"), "a Touch has no menu input: {held}");
        let gone = hands.steps(Some(PoseSample::default()), SESSION, true, NOW + 210 * MS);
        let gone = touches(gone);
        let [_, Step::Update(gone)] = gone else {
            panic!("no update");
        };
        assert_eq!(
            gone.log_line(RIGHT),
            Some(held.replace("touched", "let go"))
        );
        let hands = on(false);
        for (ms, right) in [(0, idle), (10, clicked)] {
            assert_eq!(changes(&hands, ms, right), ["", ""]);
        }
    }
}
