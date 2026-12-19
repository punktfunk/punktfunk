//! The two controllers as SteamVR sees them, and what each `RunFrame` tells it about them.
//!
//! OpenVR cannot take a device back. A controller is added when it first appears in the poses and
//! the headset is there, reads as disconnected while it is gone from them, and comes back as the
//! same device. Every update names every input, so a controller that goes, or whose poses stop,
//! releases them all.
//!
//! A [`Kind`] is what SteamVR takes the controllers for: their type, by which it picks a game's
//! bindings, the profile that names their inputs, and their render models. No game can bind an
//! input its profile does not name.

use crate::driver::prop;
use crate::ffi::{self, Component, PfPose};
use crate::pose;
use pf_vr_proto::msg::Haptic;
use pf_vr_proto::pose::{button, present, PoseSample};
use std::sync::{Mutex, MutexGuard};

// By hand, as the shim and [`pf_vr_proto::msg::device`] number them: 0 left, 1 right.
const NAMES: [&str; 2] = ["left", "right"];
pub const SERIALS: [&str; 2] = ["punktfunk-controller-left", "punktfunk-controller-right"];

const HAPTIC: &str = "/output/haptic";
/// The range OpenVR's driver docs clamp a vibration's frequency to, in hertz, and its longest
/// duration in seconds. The host takes both, and ends the link over anything past its own bounds.
const HAPTIC_HZ: (f32, f32) = (1e6 / 65535.0, 1e6 / 300.0);
const HAPTIC_MAX_S: f32 = 10.0;
/// How long after vrserver refused a controller the driver offers it again.
const ADD_AGAIN_NS: u64 = 5_000_000_000;

/// Where an input's value comes from in the poses.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    /// A [`button`] held down, and one a finger rests on.
    Press(u32),
    Touch(u32),
    StickX,
    StickY,
    Trigger,
    /// The Sense's grip is a button without travel: 0 or 1.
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

    fn value(self, hand: usize, s: &PoseSample) -> f32 {
        let c = [&s.left, &s.right][hand];
        let on = |bits: u32| f32::from(u8::from(bits != 0));
        let axis = |v: f32, low: f32| {
            if v.is_finite() {
                v.clamp(low, 1.0)
            } else {
                0.0
            }
        };
        match self {
            Press(b) => on(c.buttons & b),
            Touch(b) => on(c.touches & b),
            StickX => axis(c.stick[0], -1.0),
            StickY => axis(c.stick[1], -1.0),
            Trigger => axis(c.trigger, 0.0),
            Grip => on(c.buttons & button::GRIP),
        }
    }
}

type Input = (&'static str, Source);

/// What SteamVR takes the controllers for. Each pair is left, then right.
pub struct Kind {
    pub controller_type: &'static str,
    profile: &'static str,
    tracking_system: &'static str,
    manufacturer: &'static str,
    models: [&'static str; 2],
    render_models: [&'static str; 2],
    /// The inputs both hands have, then each hand's own.
    both: &'static [Input],
    own: [&'static [Input]; 2],
}

const QUEST_2_MODELS: [&str; 2] = [
    "oculus_quest2_controller_left",
    "oculus_quest2_controller_right",
];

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
    models: [
        "Oculus Quest2 (Left Controller)",
        "Oculus Quest2 (Right Controller)",
    ],
    render_models: QUEST_2_MODELS,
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
            ("/input/x/click", Press(button::A)),
            ("/input/x/touch", Touch(button::A)),
            ("/input/y/click", Press(button::B)),
            ("/input/y/touch", Touch(button::B)),
        ],
        &[
            ("/input/a/click", Press(button::A)),
            ("/input/a/touch", Touch(button::A)),
            ("/input/b/click", Press(button::B)),
            ("/input/b/touch", Touch(button::B)),
        ],
    ],
};

/// The PlayStation VR2 Sense, by the profile SteamVR ships in its Steam Link driver. It has no
/// render model of its own. `/input/system/click` is not in that profile and opens the dashboard,
/// as for [`TOUCH`].
static SENSE: Kind = Kind {
    controller_type: "playstation_vr2_sense",
    profile: "{vrlink}/input/playstation_vr2_sense_controller_profile.json",
    tracking_system: "playstation_vr2",
    manufacturer: "Sony",
    models: ["PlayStation VR2 Sense Left", "PlayStation VR2 Sense Right"],
    render_models: QUEST_2_MODELS,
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
        ("/input/ps/click", Press(button::SYSTEM)),
        ("/input/ps/touch", Touch(button::SYSTEM)),
        ("/input/system/click", Press(button::SYSTEM)),
    ],
    own: [
        &[
            ("/input/square/click", Press(button::A)),
            ("/input/square/touch", Touch(button::A)),
            ("/input/triangle/click", Press(button::B)),
            ("/input/triangle/touch", Touch(button::B)),
            ("/input/create/click", Press(button::MENU)),
            ("/input/create/touch", Touch(button::MENU)),
        ],
        &[
            ("/input/cross/click", Press(button::A)),
            ("/input/cross/touch", Touch(button::A)),
            ("/input/circle/click", Press(button::B)),
            ("/input/circle/touch", Touch(button::B)),
            ("/input/options/click", Press(button::MENU)),
            ("/input/options/touch", Touch(button::MENU)),
        ],
    ],
};

/// The kind `PUNKTFUNK_VR_CONTROLLER` names: `sense`, else Touch.
pub fn kind(name: Option<&str>) -> &'static Kind {
    match name {
        Some("sense") => &SENSE,
        _ => &TOUCH,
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
    let registered = format!("{}/{}", kind.tracking_system, SERIALS[hand]);
    for (p, v) in [
        (prop::TRACKING_SYSTEM_NAME, kind.tracking_system),
        (prop::MODEL_NUMBER, kind.models[hand]),
        (prop::SERIAL_NUMBER, SERIALS[hand]),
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

/// One hand's controller over the driver's life.
#[derive(Default)]
struct Hand {
    /// vrserver took the device.
    added: bool,
    /// When a controller that is not added may be offered, after a refusal.
    offer_ns: u64,
    /// The client tracks the controller now.
    connected: bool,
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
    /// Each input's handle, kind and value.
    pub inputs: Vec<(u64, Component, f32)>,
    /// The charge, when it changed: percent, and whether it charges.
    pub charge: Option<(u32, bool)>,
}

impl Hand {
    /// The step for sample `s`, the newest one at `now_ns`, with the `headset` activated or not.
    /// Outside a session `s` is the empty sample, which has no controllers.
    fn step(&mut self, hand: usize, s: &PoseSample, headset: bool, now_ns: u64) -> Step {
        self.connected = s.present & [present::LEFT, present::RIGHT][hand] != 0;
        let fresh = !pose::stale(s.sample_ns, now_ns);
        let Some(d) = self.device.as_mut() else {
            let due = headset && fresh && !self.added && now_ns >= self.offer_ns;
            if !(self.connected && due) {
                return Step::Nothing;
            }
            self.offer_ns = now_ns + ADD_AGAIN_NS;
            return Step::Add;
        };
        let c = [&s.left, &s.right][hand];
        let live = self.connected && fresh;
        let value = |source: Source| if live { source.value(hand, s) } else { 0.0 };
        let charge = (live && c.battery <= 100).then_some((c.battery, c.charging != 0));
        let news = charge.filter(|_| charge != d.charge);
        d.charge = charge.or(d.charge);
        Step::Update(Update {
            id: d.id,
            container: d.container,
            pose: if self.connected {
                pose::controller(&c.pose, hand == 0, s.sample_ns, now_ns)
            } else {
                pose::disconnected()
            },
            inputs: (d.inputs.iter())
                .map(|(handle, source)| (*handle, source.component(), value(*source)))
                .collect(),
            charge: news,
        })
    }
}

/// Both controllers, left then right, between `Init` and `Cleanup`.
pub struct Hands {
    kind: &'static Kind,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    hands: [Hand; 2],
    /// The last whole sample read.
    last: PoseSample,
}

impl Hands {
    pub fn new(kind: &'static Kind) -> Hands {
        Hands {
            kind,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Each hand's step for sample `read`. `None` is a pose plane that no read settles on: the
    /// last sample then stands until it is too old, so no input is held for longer.
    pub fn steps(&self, read: Option<PoseSample>, headset: bool, now_ns: u64) -> [Step; 2] {
        let State { hands, last } = &mut *self.state();
        *last = read.unwrap_or(*last);
        [0, 1].map(|hand| hands[hand].step(hand, last, headset, now_ns))
    }

    /// Tells vrserver [`Self::steps`]. No lock is held while vrserver is called: it may call
    /// [`Self::activate`] from inside an add.
    pub fn follow(&self, read: Option<PoseSample>, headset: bool, now_ns: u64) {
        let steps = self.steps(read, headset, now_ns);
        for (hand, step) in steps.into_iter().enumerate() {
            match step {
                Step::Nothing => {}
                Step::Add => {
                    let name = NAMES[hand];
                    let added = ffi::add_controller(hand, SERIALS[hand]);
                    self.state().hands[hand].added = added;
                    ffi::log(&match added {
                        true => format!("{name} controller as {}", self.kind.controller_type),
                        false => format!("{name} controller add refused by vrserver"),
                    });
                }
                Step::Update(u) => {
                    ffi::pose_updated(u.id, &u.pose);
                    for (component, kind, value) in u.inputs {
                        ffi::input_updated(component, kind, value);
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

    /// Names the controller of `hand` to SteamVR and creates its inputs.
    pub fn activate(&self, hand: usize, id: u32, container: u64) {
        set_props(self.kind, hand, container);
        let device = Device::new(self.kind, hand, (id, container), |path, kind| {
            let handle = ffi::component(container, path, kind);
            if handle == 0 {
                ffi::log(&format!("controller input {path} refused by vrserver"));
            }
            handle
        });
        self.state().hands[hand].device = Some(device);
    }

    pub fn deactivate(&self, hand: usize) {
        self.state().hands[hand].device = None;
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
        let hand = hands.iter().position(owns).filter(|_| component != 0)?;
        let stop = amplitude <= 0.0;
        let none = frequency_hz.is_nan() || amplitude.is_nan() || (!stop && frequency_hz <= 0.0);
        let vibration_end_ns = &mut hands[hand].vibration_end_ns;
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
            device: hand as u32,
            frequency_hz,
            amplitude: amplitude.clamp(0.0, 1.0),
            duration_s,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use pf_vr_proto::pose::{tracking, BodyPose, Controller, BATTERY_UNKNOWN};
    use std::collections::BTreeMap;

    const NOW: u64 = 2_000_000_000;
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

    /// A sample with both controllers tracked and idle.
    pub(crate) fn both(sample_ns: u64) -> PoseSample {
        let idle = Controller {
            pose: BodyPose {
                orientation: [1.0, 0.0, 0.0, 0.0],
                tracking: tracking::TRACKED,
                ..BodyPose::default()
            },
            battery: BATTERY_UNKNOWN,
            ..Controller::default()
        };
        PoseSample {
            sample_ns,
            present: present::HEAD | present::LEFT | present::RIGHT,
            left: idle,
            right: idle,
            ..PoseSample::default()
        }
    }

    /// Both controllers activated as Touch, with a motor's component each.
    pub(crate) fn both_there() -> (Hands, [u64; 2]) {
        let hands = Hands::new(&TOUCH);
        let motors = [0, 1].map(|hand| {
            let (device, paths) = activated(&TOUCH, hand, 100 * hand as u64);
            let motor = 100 * hand as u64 + paths.len() as u64;
            hands.state().hands[hand] = Hand {
                added: true,
                device: Some(device),
                ..Hand::default()
            };
            motor
        });
        (hands, motors)
    }

    fn update(h: &mut Hand, hand: usize, s: &PoseSample) -> Update {
        match h.step(hand, s, true, NOW) {
            Step::Update(u) => u,
            other => panic!("no update: {other:?}"),
        }
    }

    /// The inputs that are not at rest when SteamVR hears of `s`, by path.
    fn moved(kind: &Kind, hand: usize, s: &PoseSample) -> BTreeMap<String, f32> {
        let (device, paths) = activated(kind, hand, 0);
        let mut h = Hand {
            device: Some(device),
            ..Hand::default()
        };
        let inputs = update(&mut h, hand, s).inputs;
        assert_eq!(
            inputs.len(),
            paths.len() - 1,
            "every input, and not the haptic output"
        );
        (inputs.into_iter())
            .filter(|(_, _, v)| *v != 0.0)
            .map(|(handle, _, v)| (paths[handle as usize - 1].clone(), v))
            .collect()
    }

    /// `hand`'s inputs that move when the wire's `bit` is pressed, or touched, on it.
    fn lit(kind: &Kind, hand: usize, bit: u32, press: bool) -> Vec<String> {
        let mut s = both(NOW);
        let c = if hand == LEFT {
            &mut s.left
        } else {
            &mut s.right
        };
        *(if press {
            &mut c.buttons
        } else {
            &mut c.touches
        }) = bit;
        let moved = moved(kind, hand, &s);
        assert!(moved.values().all(|v| *v == 1.0), "{moved:?}");
        moved.into_keys().collect()
    }

    /// A wire bit, and the inputs it moves on the left and on the right hand: pressed, touched.
    type Row = (
        u32,
        [&'static [&'static str]; 2],
        [&'static [&'static str]; 2],
    );

    /// Each button of the wire moves its own inputs, on its own hand. The lower face button is
    /// Cross or Square, SteamVR's A or X.
    #[test]
    fn each_button_moves_the_inputs_of_its_profile() {
        use button::{A, B, GRIP, MENU, STICK, SYSTEM, TRIGGER};
        let touch: &[Row] = &[
            (
                A,
                [&["x/click"], &["x/touch"]],
                [&["a/click"], &["a/touch"]],
            ),
            (
                B,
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
                A,
                [&["square/click"], &["square/touch"]],
                [&["cross/click"], &["cross/touch"]],
            ),
            (
                B,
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
                [&["grip_sensor/click", "grip_sensor/value"], &[]],
                [&["grip_sensor/click", "grip_sensor/value"], &[]],
            ),
            (
                SYSTEM,
                [&["ps/click", "system/click"], &["ps/touch"]],
                [&["ps/click", "system/click"], &["ps/touch"]],
            ),
            (
                MENU,
                [&["create/click"], &["create/touch"]],
                [&["options/click"], &["options/touch"]],
            ),
        ];
        for (kind, table) in [(&TOUCH, touch), (&SENSE, sense)] {
            for (bit, left, right) in table {
                for (hand, want) in [(LEFT, left), (RIGHT, right)] {
                    for (paths, press) in want.iter().zip([true, false]) {
                        let want: Vec<String> =
                            paths.iter().map(|p| format!("/input/{p}")).collect();
                        let got = lit(kind, hand, *bit, press);
                        assert_eq!(got, want, "{} {hand} bit {bit}", kind.controller_type);
                    }
                }
            }
        }
    }

    /// Sticks and triggers pass through, kept in SteamVR's ranges; a value that is no number is
    /// at rest. The grip's travel field is not read: the Sense has none.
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
        ];
        let want: BTreeMap<_, _> = want.map(|(p, v)| (path(p), v)).into();
        assert_eq!(moved(&TOUCH, RIGHT, &s), want);
        s.right.stick = [-3.0, 7.0];
        s.right.trigger = 2.0;
        let full = [
            ("joystick/x", -1.0),
            ("joystick/y", 1.0),
            ("trigger/value", 1.0),
        ];
        let full: BTreeMap<_, _> = full.map(|(p, v)| (path(p), v)).into();
        assert_eq!(moved(&TOUCH, RIGHT, &s), full);
        s.right.stick = [f32::NAN, f32::INFINITY];
        s.right.trigger = -1.0;
        assert!(moved(&TOUCH, RIGHT, &s).is_empty());
    }

    /// Each controller is added once, when the client first tracks it, and the other one is not.
    /// Gone from the poses it reads as disconnected, and it comes back as the same device.
    #[test]
    fn a_controller_is_added_once_and_comes_back_as_itself() {
        let mut hands = [Hand::default(), Hand::default()];
        let mut s = both(NOW);
        s.present = present::HEAD | present::RIGHT;
        let none = PoseSample::default();
        for hand in [LEFT, RIGHT] {
            assert_eq!(hands[hand].step(hand, &none, true, NOW), Step::Nothing);
        }
        assert_eq!(hands[LEFT].step(LEFT, &s, true, NOW), Step::Nothing);
        assert_eq!(hands[RIGHT].step(RIGHT, &s, true, NOW), Step::Add);
        hands[RIGHT].added = true;
        let mut later = s;
        later.sample_ns = NOW + 2 * ADD_AGAIN_NS;
        let waits = hands[RIGHT].step(RIGHT, &later, true, later.sample_ns);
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
                present: present::HEAD | present::LEFT,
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
            h.step(LEFT, &both(sample_ns), headset, now_ns) == Step::Add
        };
        let mut h = Hand::default();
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
        let without = h.step(LEFT, &PoseSample::default(), false, again);
        assert!(matches!(without, Step::Update(u) if u.pose.connected == 0));
    }

    /// A pose plane no read settles on keeps the last sample, and what it holds down, only until
    /// that sample is too old. Unread from the start, it has no controller.
    #[test]
    fn an_unreadable_plane_holds_nothing_for_long() {
        let empty = Hands::new(&TOUCH).steps(None, true, NOW);
        assert_eq!(empty, [Step::Nothing, Step::Nothing]);
        let (hands, _) = both_there();
        let mut s = both(NOW);
        (s.left.trigger, s.right.trigger) = (1.0, 1.0);
        let held = |read, now_ns| {
            hands.steps(read, true, now_ns).map(|step| match step {
                Step::Update(u) => u.inputs.iter().filter(|(_, _, v)| *v != 0.0).count(),
                other => panic!("no update: {other:?}"),
            })
        };
        assert_eq!(held(Some(s), NOW), [1, 1]);
        assert_eq!(held(None, NOW + pose::STALE_NS), [1, 1]);
        assert_eq!(held(None, NOW + pose::STALE_NS + 1), [0, 0]);
        assert_eq!(held(Some(both(NOW)), NOW), [0, 0]);
    }

    /// Nothing stays held when a controller goes, when the session ends, or when the poses stop.
    /// Lost to the cameras alone, a controller keeps its buttons.
    #[test]
    fn a_controller_that_goes_releases_everything() {
        let mut held = both(NOW);
        held.left.buttons = !0;
        held.left.touches = !0;
        held.left.stick = [1.0, -1.0];
        held.left.trigger = 1.0;
        let all = TOUCH.both.len() + TOUCH.own[LEFT].len();
        assert_eq!(moved(&TOUCH, LEFT, &held).len(), all);
        let gone = PoseSample {
            present: present::HEAD,
            ..held
        };
        let stopped = PoseSample {
            sample_ns: NOW - pose::STALE_NS - 1,
            ..held
        };
        for s in [gone, stopped, PoseSample::default()] {
            assert!(moved(&TOUCH, LEFT, &s).is_empty());
        }
        let mut unseen = held;
        unseen.left.pose.tracking = tracking::LOST;
        assert_eq!(moved(&TOUCH, LEFT, &unseen).len(), all);
    }

    /// The charge goes out when it is known and changes; an unknown one says nothing.
    #[test]
    fn the_charge_goes_out_when_it_changes() {
        let (device, _) = activated(&TOUCH, LEFT, 0);
        let mut h = Hand {
            device: Some(device),
            ..Hand::default()
        };
        let mut s = both(NOW);
        for (battery, charging, want) in [
            (BATTERY_UNKNOWN, 0, None),
            (80, 0, Some((80, false))),
            (80, 0, None),
            (80, 1, Some((80, true))),
            (BATTERY_UNKNOWN, 0, None),
            (80, 1, None),
            (79, 0, Some((79, false))),
        ] {
            (s.left.battery, s.left.charging) = (battery, charging);
            assert_eq!(update(&mut h, LEFT, &s).charge, want);
        }
    }

    #[test]
    fn touch_is_the_kind_unless_the_sense_is_named() {
        for name in [None, Some(""), Some("touch"), Some("Sense")] {
            assert_eq!(kind(name).controller_type, "oculus_touch");
        }
        assert_eq!(kind(Some("sense")).controller_type, "playstation_vr2_sense");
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
        let hands = Hands::new(&TOUCH);
        hands.state().hands[LEFT].device = Some(device);
        hands.steps(Some(both(NOW)), true, NOW);
        assert_eq!(hands.pulse(0, 0.1, 160.0, 1.0, NOW), None);
    }
}
