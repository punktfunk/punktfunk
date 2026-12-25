//! What a VR session adds to the wire: the headset description in the hellos, the VR state and
//! VR output datagrams, and the frame trailer. Everything here is in force only when both ends
//! set [`FEATURE_VR`](super::registry::FEATURE_VR).
//!
//! Space is OpenVR's tracking space, so the host's driver passes values through: metres,
//! right-handed, +x right, +y up, −z forward. A quaternion is `[w, x, y, z]`, OpenVR's
//! `HmdQuaternion_t` order. Velocities are along tracking axes: m/s, and rad/s with the
//! direction as the axis and the length as the rate. Integers and floats are little-endian.
//!
//! [`State`] and [`Output`] carry state, never an event: the next datagram heals a lost one.
//! Each is its tag, a `u32` number, then [`Fields`]. A reader skips a field number it does not
//! know and reads the part it knows of a longer value, so a later build appends to a value or
//! adds a field. A value shorter than its layout here, a field that occurs twice, or a float
//! that is not finite refuses the datagram.

use super::field::*;
use crate::quic::TRIGGER_EFFECT_MAX;
use std::fmt;
use std::time::{Duration, Instant};

/// Client → host [`State`], under [`DGRAM_POSE`](super::registry::DGRAM_POSE).
pub const STATE_MAGIC: u8 = 0xD8;
/// Host → client [`Output`], under [`DGRAM_RUMBLE`](super::registry::DGRAM_RUMBLE).
pub const OUTPUT_MAGIC: u8 = 0xD9;

/// A position or direction: x, y, z.
pub type Vec3 = [f32; 3];
/// An orientation: w, x, y, z.
pub type Quat = [f32; 4];

fn finite(v: &[f32]) -> bool {
    v.iter().all(|x| x.is_finite())
}

/// How strongly a picture is squeezed towards its rim, along x and along y: 0 is flat, 1 follows
/// the headset's lens. `pf-vr-proto`'s `shape` module has the curve.
pub type Shape = [f32; 2];

/// The picture as the game drew it, even in tangents.
pub const FLAT: Shape = [0.0; 2];

/// Whether both numbers lie in 0..=1. One that is not finite does not.
pub fn is_shape(v: &Shape) -> bool {
    v.iter().all(|k| (0.0..=1.0).contains(k))
}

/// `v`, or [`FLAT`] when it is no shape.
fn shape(v: Shape) -> Shape {
    match is_shape(&v) {
        true => v,
        false => FLAT,
    }
}

/// Reads little-endian values off the front of a slice the caller sized first.
struct Take<'a>(&'a [u8]);

impl Take<'_> {
    /// The first `len` bytes of a field's value; `None` when it is shorter.
    fn of(value: &[u8], len: usize) -> Option<Take<'_>> {
        value.get(..len).map(Take)
    }
    fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let (head, rest) = self.0.split_at(N);
        self.0 = rest;
        head.try_into().expect("sized by the caller")
    }
    fn u8(&mut self) -> u8 {
        self.bytes::<1>()[0]
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.bytes())
    }
    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.bytes())
    }
    fn f32(&mut self) -> f32 {
        f32::from_le_bytes(self.bytes())
    }
    fn f32s<const N: usize>(&mut self) -> [f32; N] {
        std::array::from_fn(|_| self.f32())
    }
}

fn put_f32s(b: &mut Vec<u8>, v: &[f32]) {
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
}

/// `tag ‖ seq ‖ fields`, with each value that is there under its field number.
fn numbered(
    tag: u8,
    seq: u32,
    values: impl IntoIterator<Item = (u64, Option<Vec<u8>>)>,
) -> Vec<u8> {
    let fields = values.into_iter().fold(Fields::new(), |f, (n, v)| match v {
        Some(v) => f.bytes(n, &v),
        None => f,
    });
    [&[tag][..], &seq.to_le_bytes(), &fields.into_body()].concat()
}

/// A datagram's number and its fields; `None` for another tag or a number cut short.
fn split_numbered(tag: u8, b: &[u8]) -> Option<(u32, FieldReader<'_>)> {
    let (seq, fields) = b.strip_prefix(&[tag])?.split_first_chunk()?;
    Some((u32::from_le_bytes(*seq), FieldReader::new(fields)))
}

/// Whether number `seq` comes after `last`, within half the `u32` range of it.
fn newer(seq: u32, last: Option<u32>) -> bool {
    last.is_none_or(|last| seq != last && seq.wrapping_sub(last) <= u32::MAX / 2)
}

/// How well a device is tracked. An unknown byte reads as [`Tracking::Lost`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tracking {
    /// Connected, no pose to trust.
    #[default]
    Lost = 0,
    Tracked = 1,
    /// Orientation from the device's own sensors; position held.
    RotationOnly = 2,
    /// Tracked, outside the space the tracker covers well.
    OutOfRange = 3,
}

impl Tracking {
    fn from_u8(v: u8) -> Tracking {
        match v {
            1 => Tracking::Tracked,
            2 => Tracking::RotationOnly,
            3 => Tracking::OutOfRange,
            _ => Tracking::Lost,
        }
    }
}

/// Where one device is and how it moves. 53 bytes on the wire.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BodyPose {
    pub position: Vec3,
    pub orientation: Quat,
    pub linear_velocity: Vec3,
    pub angular_velocity: Vec3,
    pub tracking: Tracking,
}

const BODY_LEN: usize = 12 + 16 + 12 + 12 + 1;

impl BodyPose {
    fn value(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(BODY_LEN);
        put_f32s(&mut b, &self.position);
        put_f32s(&mut b, &self.orientation);
        put_f32s(&mut b, &self.linear_velocity);
        put_f32s(&mut b, &self.angular_velocity);
        b.push(self.tracking as u8);
        b
    }

    fn read(v: &[u8]) -> Option<BodyPose> {
        let mut t = Take::of(v, BODY_LEN)?;
        let p = BodyPose {
            position: t.f32s(),
            orientation: t.f32s(),
            linear_velocity: t.f32s(),
            angular_velocity: t.f32s(),
            tracking: Tracking::from_u8(t.u8()),
        };
        let all = [
            &p.position[..],
            &p.orientation,
            &p.linear_velocity,
            &p.angular_velocity,
        ];
        all.iter().all(|v| finite(v)).then_some(p)
    }
}

/// The stamp of one datagram's poses. The gaze has a time of its own, [`Eyes::measured_ns`].
/// 12 bytes on the wire.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Moment {
    /// The session clock, in a video pts's form. SteamVR carries the poses from this instant to
    /// the moment it predicts for. A client may stamp them earlier than the instant they
    /// describe, so that SteamVR carries them on to the moment the picture lights. It may lead
    /// now by the client's prediction.
    pub pose_ns: u64,
    /// From a frame shown to light leaving the panel; 0 not measured.
    pub photon_latency_us: u32,
}

const MOMENT_LEN: usize = 8 + 4;

impl Moment {
    fn value(&self) -> Vec<u8> {
        let latency = self.photon_latency_us.to_le_bytes();
        [&self.pose_ns.to_le_bytes()[..], &latency].concat()
    }

    fn read(v: &[u8]) -> Option<Moment> {
        let mut t = Take::of(v, MOMENT_LEN)?;
        Some(Moment {
            pose_ns: t.u64(),
            photon_latency_us: t.u32(),
        })
    }
}

/// The headset. 57 bytes on the wire.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Head {
    pub pose: BodyPose,
    /// The distance between the lens centres, metres; 0 not measured.
    pub lens_distance_m: f32,
}

const HEAD_LEN: usize = BODY_LEN + 4;

impl Head {
    fn value(&self) -> Vec<u8> {
        let mut b = self.pose.value();
        put_f32s(&mut b, &[self.lens_distance_m]);
        b
    }

    fn read(v: &[u8]) -> Option<Head> {
        let pose = BodyPose::read(v)?;
        let lens_distance_m = Take(Take::of(v, HEAD_LEN)?.0.split_at(BODY_LEN).1).f32();
        lens_distance_m.is_finite().then_some(Head {
            pose,
            lens_distance_m,
        })
    }
}

/// Button numbers: the place of a button's count in [`Edges`], and its bit in
/// [`Controller::touched`]. 7 is free.
pub mod button {
    pub const TRIGGER: usize = 0;
    pub const GRIP: usize = 1;
    pub const STICK: usize = 2;
    /// PS, on a PS VR2 Sense.
    pub const SYSTEM: usize = 3;
    /// Create on the left PS VR2 Sense, Options on the right.
    pub const MENU: usize = 4;
    /// The lower face button: Square on the left PS VR2 Sense, Cross on the right.
    pub const LOWER: usize = 5;
    /// The upper face button: Triangle on the left PS VR2 Sense, Circle on the right.
    pub const UPPER: usize = 6;
}

/// [`Controller::plays`] bits. A reader ignores a bit it does not know.
pub mod plays {
    /// A vibration with a pitch, a strength and a length.
    pub const PULSES: u8 = 1 << 0;
    /// Vibration as sound samples. No message carries them yet.
    pub const WAVEFORMS: u8 = 1 << 1;
    /// Resistance or vibration on the trigger.
    pub const TRIGGER_EFFECTS: u8 = 1 << 2;
}

/// Where a controller's power comes from. An unknown byte reads as [`Power::Unknown`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Power {
    #[default]
    Unknown = 0,
    Battery = 1,
    Charging = 2,
    /// Full, on a charger.
    Full = 3,
    /// On a charger that does not charge it: a voltage, temperature or charging fault.
    Fault = 4,
}

impl Power {
    pub fn from_u8(v: u8) -> Power {
        match v {
            1 => Power::Battery,
            2 => Power::Charging,
            3 => Power::Full,
            4 => Power::Fault,
            _ => Power::Unknown,
        }
    }
}

/// How often each button was pressed or released in this session, by [`button`] number, wrapping
/// at 256. Odd is held, even is up, so a press and release that both got lost still show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges(pub [u8; 8]);

impl Edges {
    /// Whether `button` is down.
    pub fn held(&self, button: usize) -> bool {
        self.0[button] % 2 == 1
    }

    /// How many presses and releases of each button came after `seen`.
    pub fn since(&self, seen: &Edges) -> [u8; 8] {
        std::array::from_fn(|n| self.0[n].wrapping_sub(seen.0[n]))
    }
}

/// One hand's controller: what it is and every input. 46 bytes on the wire. Where the hand is
/// stands in [`State::hands`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Controller {
    /// A `VR_MODEL_*` number of the [registry](super::registry). An unknown number is some
    /// controller.
    pub model: u16,
    /// [`plays`] bits: what it can play now.
    pub plays: u8,
    /// Charge in percent; `None` unknown. Rides as `0xFF`; above 100 reads as 100.
    pub charge: Option<u8>,
    pub power: Power,
    /// Bit n: a finger rests on [`button`] n.
    pub touched: u8,
    pub edges: Edges,
    /// When the client received the controller's newest report, on the session clock.
    pub reported_ns: u64,
    /// −1..1, x right, y away from the player.
    pub stick: [f32; 2],
    /// 0 released to 1 fully pulled.
    pub trigger: f32,
    /// 0..1; a grip without travel sends 0 or 1.
    pub grip: f32,
    /// 0 no finger near, 1 a finger on the trigger.
    pub trigger_near: f32,
    /// 0 no hand near, 1 a hand on the grip.
    pub grip_near: f32,
}

const CONTROLLER_LEN: usize = 2 + 1 + 1 + 1 + 1 + 8 + 8 + 6 * 4;
const CHARGE_UNKNOWN: u8 = 0xFF;

impl Controller {
    fn value(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(CONTROLLER_LEN);
        b.extend_from_slice(&self.model.to_le_bytes());
        b.push(self.plays);
        b.push(self.charge.map_or(CHARGE_UNKNOWN, |p| p.min(100)));
        b.push(self.power as u8);
        b.push(self.touched);
        b.extend_from_slice(&self.edges.0);
        b.extend_from_slice(&self.reported_ns.to_le_bytes());
        put_f32s(&mut b, &self.stick);
        let one_axis = [self.trigger, self.grip, self.trigger_near, self.grip_near];
        put_f32s(&mut b, &one_axis);
        b
    }

    fn read(v: &[u8]) -> Option<Controller> {
        let mut t = Take::of(v, CONTROLLER_LEN)?;
        let c = Controller {
            model: u16::from_le_bytes(t.bytes()),
            plays: t.u8(),
            charge: match t.u8() {
                CHARGE_UNKNOWN => None,
                p => Some(p.min(100)),
            },
            power: Power::from_u8(t.u8()),
            touched: t.u8(),
            edges: Edges(t.bytes()),
            reported_ns: t.u64(),
            stick: t.f32s(),
            trigger: t.f32(),
            grip: t.f32(),
            trigger_near: t.f32(),
            grip_near: t.f32(),
        };
        let one_axis = [c.trigger, c.grip, c.trigger_near, c.grip_near];
        (finite(&c.stick) && finite(&one_axis)).then_some(c)
    }
}

/// One eye: its gaze as a unit vector in head space, and how open it is, 0 closed to 1 open.
/// Each is `None` while the tracker has no valid reading.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Eye {
    pub gaze: Option<Vec3>,
    pub openness: Option<f32>,
}

/// Which values are there. A gaze is personal, so no value reaches a log.
impl fmt::Debug for Eye {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Eye")
            .field("gaze", &self.gaze.map(drop))
            .field("openness", &self.openness.map(drop))
            .finish()
    }
}

/// Both eyes, left first. 41 bytes on the wire: a validity byte (bit 0 and 1 the left and right
/// gaze, bit 2 and 3 their openness), both gazes, both openness values, then the time. An
/// invalid value rides as zeros and is not read.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Eyes {
    pub eyes: [Eye; 2],
    /// When the client received the tracker's report, on the session clock. 0 is no time, and a
    /// gaze without a time is no gaze.
    pub measured_ns: u64,
}

/// The time, and which values are there, as in [`Eye`].
impl fmt::Debug for Eyes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Eyes")
            .field("eyes", &self.eyes)
            .field("measured_ns", &self.measured_ns)
            .finish()
    }
}

const EYES_LEN: usize = 1 + 2 * 12 + 2 * 4 + 8;

impl Eyes {
    fn value(&self) -> Vec<u8> {
        let [l, r] = self.eyes;
        let bit = |on: bool, n: u8| u8::from(on) << n;
        let mut b = Vec::with_capacity(EYES_LEN);
        b.push(
            bit(l.gaze.is_some(), 0)
                | bit(r.gaze.is_some(), 1)
                | bit(l.openness.is_some(), 2)
                | bit(r.openness.is_some(), 3),
        );
        for e in self.eyes {
            put_f32s(&mut b, &e.gaze.unwrap_or_default());
        }
        for e in self.eyes {
            put_f32s(&mut b, &[e.openness.unwrap_or_default()]);
        }
        b.extend_from_slice(&self.measured_ns.to_le_bytes());
        b
    }

    fn read(v: &[u8]) -> Option<Eyes> {
        let mut t = Take::of(v, EYES_LEN)?;
        let valid = t.u8();
        let gaze = [t.f32s::<3>(), t.f32s::<3>()];
        let open = [t.f32(), t.f32()];
        let mut eyes = Eyes {
            measured_ns: t.u64(),
            ..Eyes::default()
        };
        for i in 0..2 {
            if valid & (1 << i) != 0 {
                finite(&gaze[i]).then_some(())?;
                eyes.eyes[i].gaze = Some(gaze[i]);
            }
            if valid & (1 << (i + 2)) != 0 {
                open[i].is_finite().then_some(())?;
                eyes.eyes[i].openness = Some(open[i]);
            }
        }
        Some(eyes)
    }
}

/// A hand: its place in every `[left, right]` pair here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hand {
    Left = 0,
    Right = 1,
}

/// One VR state datagram. With a [`moment`](Self::moment) it is complete: it speaks about every
/// field here, and one it lacks is gone. Without one it speaks only about the controllers it
/// carries, and its poses and gaze are ignored. [`NewestState`] keeps both rules.
///
/// ```text
/// 0      u8   0xD8
/// 1..5   u32  seq, +1 a datagram, wrapping
/// field 1     12 bytes  moment
/// field 2     57 bytes  head
/// field 3, 4  53 bytes  left hand, right hand
/// field 5     41 bytes  gaze, with its own time
/// field 6, 7  46 bytes  left controller, right controller
/// ```
///
/// A complete one leaves at every refresh, and again the moment a controller reports, with the
/// refresh's own moment and head. One with only the controllers leaves at a report that comes
/// before the first refresh, or after that moment has passed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    pub moment: Option<Moment>,
    pub head: Option<Head>,
    /// Each hand's OpenXR grip pose (`/input/grip/pose`), in this module's tracking space:
    /// - `position`: the grip's origin, at the centre of the palm closed around the handle.
    /// - `orientation`: turns the grip's axes into tracking axes. The grip's +x is normal to the
    ///   palm, leaving the left palm and entering the right one: to the right, with the thumbs
    ///   up. Its −z runs through the closed hand from the little finger to the thumb. Its +y
    ///   completes the right-handed frame: towards the player, with the thumbs up.
    /// - both velocities: that origin's, about and along tracking axes, not the grip's own.
    ///
    /// A PS VR2 Sense points along the −z of `orientation × Rx(−60°)`: this pose turned 60° down
    /// about its own +x. With [`Tracking::RotationOnly`] the orientation and its rate are
    /// measured, the client sets their heading, and the position is assumed beside the head.
    pub hands: [Option<BodyPose>; 2],
    pub gaze: Option<Eyes>,
    /// A controller that is off or has stopped reporting is absent.
    pub controllers: [Option<Controller>; 2],
}

impl State {
    /// The datagram, as number `seq`.
    pub fn encode(&self, seq: u32) -> Vec<u8> {
        let hands = self.hands.map(|h| h.map(|h| h.value()));
        let controllers = self.controllers.map(|c| c.map(|c| c.value()));
        let ([left_hand, right_hand], [left, right]) = (hands, controllers);
        let values = [
            (1, self.moment.map(|m| m.value())),
            (2, self.head.map(|h| h.value())),
            (3, left_hand),
            (4, right_hand),
            (5, self.gaze.map(|g| g.value())),
            (6, left),
            (7, right),
        ];
        numbered(STATE_MAGIC, seq, values)
    }

    /// The datagram's number and what it says. `None` for another tag, a torn, short or repeated
    /// field, or a float that is not finite.
    pub fn decode(b: &[u8]) -> Option<(u32, State)> {
        let (seq, mut fields) = split_numbered(STATE_MAGIC, b)?;
        let mut s = State::default();
        while let Some((n, v)) = fields.next_field().ok()? {
            match n {
                1 => set_once(&mut s.moment, Moment::read(v)?),
                2 => set_once(&mut s.head, Head::read(v)?),
                3 => set_once(&mut s.hands[0], BodyPose::read(v)?),
                4 => set_once(&mut s.hands[1], BodyPose::read(v)?),
                5 => set_once(&mut s.gaze, Eyes::read(v)?),
                6 => set_once(&mut s.controllers[0], Controller::read(v)?),
                7 => set_once(&mut s.controllers[1], Controller::read(v)?),
                _ => Ok(()),
            }
            .ok()?;
        }
        Some((seq, s))
    }

    /// Whether it holds a hand or a controller: what only the gamepad grant lets in.
    pub fn has_hands(&self) -> bool {
        self.hands.iter().any(Option::is_some) || self.controllers.iter().any(Option::is_some)
    }

    /// It with no hand and no controller, as the host reads it without the gamepad grant.
    pub fn without_hands(self) -> State {
        State {
            hands: [None; 2],
            controllers: [None; 2],
            ..self
        }
    }
}

/// The newest of everything a client's [`State`]s said: the host's order rule. What a datagram
/// says about a field, a value or its absence, counts only when its number is newer than the
/// last one that said something about that field.
#[derive(Clone, Copy, Debug, Default)]
pub struct NewestState {
    state: State,
    /// The newest complete datagram's number. Only a complete one speaks about the moment, the
    /// poses and the gaze, so those five fields share it.
    complete: Option<u32>,
    controllers: [Option<u32>; 2],
}

impl NewestState {
    /// Take datagram `seq`; `false` when nothing in it counts.
    pub fn take(&mut self, seq: u32, s: &State) -> bool {
        let complete = s.moment.is_some();
        let mut counts = false;
        if complete && newer(seq, self.complete) {
            self.complete = Some(seq);
            self.state = State {
                controllers: self.state.controllers,
                ..*s
            };
            counts = true;
        }
        for (i, c) in s.controllers.iter().enumerate() {
            if (complete || c.is_some()) && newer(seq, self.controllers[i]) {
                self.controllers[i] = Some(seq);
                self.state.controllers[i] = *c;
                counts = true;
            }
        }
        counts
    }

    /// Each field as the newest datagram about it left it. `moment` is `None` before the first
    /// complete one.
    pub fn state(&self) -> &State {
        &self.state
    }
}

/// What one hand's controller plays now. 24 bytes on the wire.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HandOutput {
    /// The newest pulse's number, wrapping. It is compared only for "the same or another".
    pub pulse: u8,
    /// 15.26 to 3,333: the range OpenVR's documentation gives a driver.
    pub frequency_hz: f32,
    /// 0..1; 0 is silence, and also "no pulse yet".
    pub amplitude: f32,
    /// For the first 40 ms of a pulse its full length, later what is left of it; at most 10 s.
    pub remaining_us: u32,
    /// The controller's own mode byte and its ten parameters. Mode 0 or 5 is no effect.
    pub trigger_effect: [u8; TRIGGER_EFFECT_MAX],
}

const HAND_OUTPUT_LEN: usize = 1 + 4 + 4 + 4 + TRIGGER_EFFECT_MAX;

impl HandOutput {
    fn value(&self) -> Vec<u8> {
        let mut b = vec![self.pulse];
        put_f32s(&mut b, &[self.frequency_hz, self.amplitude]);
        b.extend_from_slice(&self.remaining_us.to_le_bytes());
        b.extend_from_slice(&self.trigger_effect);
        b
    }

    fn read(v: &[u8]) -> Option<HandOutput> {
        let mut t = Take::of(v, HAND_OUTPUT_LEN)?;
        let h = HandOutput {
            pulse: t.u8(),
            frequency_hz: t.f32(),
            amplitude: t.f32(),
            remaining_us: t.u32(),
            trigger_effect: t.bytes(),
        };
        finite(&[h.frequency_hz, h.amplitude]).then_some(h)
    }
}

/// One VR output datagram: `0xD9`, then `seq` as [`State`] has it, then the left hand as field 1
/// and the right hand as field 2. A host sends both; a datagram that lacks one says nothing
/// about that hand. It leaves at once on a change, and repeats while the client shows a
/// controller.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Output {
    pub hands: [Option<HandOutput>; 2],
}

impl Output {
    /// The datagram, as number `seq`.
    pub fn encode(&self, seq: u32) -> Vec<u8> {
        let [left, right] = self.hands.map(|h| h.map(|h| h.value()));
        numbered(OUTPUT_MAGIC, seq, [(1, left), (2, right)])
    }

    /// The datagram's number and what it says; `None` as [`State::decode`] has it. Values are
    /// not cut to a range: the client's controller code does that.
    pub fn decode(b: &[u8]) -> Option<(u32, Output)> {
        let (seq, mut fields) = split_numbered(OUTPUT_MAGIC, b)?;
        let mut o = Output::default();
        while let Some((n, v)) = fields.next_field().ok()? {
            match n {
                1 => set_once(&mut o.hands[0], HandOutput::read(v)?).ok()?,
                2 => set_once(&mut o.hands[1], HandOutput::read(v)?).ok()?,
                _ => {}
            }
        }
        Some((seq, o))
    }
}

/// How long a hand keeps playing with no output for it: four of the host's repeats.
pub const OUTPUT_SILENCE: Duration = Duration::from_secs(1);

/// The newest output of each hand, and whether the player's app has seen it: the client's rules.
/// Only a datagram newer than the last one taken for a hand counts. A hand with no output for
/// [`OUTPUT_SILENCE`] falls silent and forgets what it played, but not which datagrams it took, so
/// the next newer one resumes a long pulse or an effect.
#[derive(Clone, Copy, Debug, Default)]
pub struct NewestOutput([HandSlot; 2]);

#[derive(Clone, Copy, Debug, Default)]
struct HandSlot {
    /// The newest datagram taken.
    taken: Option<u32>,
    /// What plays and when its datagram arrived; `None` before the first and after silence.
    held: Option<(HandOutput, Instant)>,
    /// The app has not seen what is held.
    unseen: bool,
}

impl NewestOutput {
    /// Take datagram `seq`, which arrived at `now`. A copy of a pulse or an effect renews the hand
    /// and is no change.
    pub fn take(&mut self, seq: u32, o: &Output, now: Instant) {
        self.fall_silent(now);
        for (slot, new) in self.0.iter_mut().zip(o.hands) {
            let Some(new) = new.filter(|_| newer(seq, slot.taken)) else {
                continue;
            };
            slot.taken = Some(seq);
            let plays = |h: &HandOutput| (h.pulse, h.trigger_effect);
            let held = slot.held.replace((new, now));
            slot.unseen |= held.is_none_or(|(h, _)| plays(&h) != plays(&new));
        }
    }

    /// A hand whose pulse number or trigger effect changed since the app last saw it, with all it
    /// plays now. Silence is an output with amplitude 0 and no effect.
    pub fn next_change(&mut self, now: Instant) -> Option<(Hand, HandOutput)> {
        self.fall_silent(now);
        let hand = [Hand::Left, Hand::Right]
            .into_iter()
            .find(|&h| self.0[h as usize].unseen)?;
        let slot = &mut self.0[hand as usize];
        slot.unseen = false;
        Some((hand, slot.held.map_or(HandOutput::default(), |(h, _)| h)))
    }

    /// When the next hand falls silent, if no output comes.
    pub fn silent_at(&self) -> Option<Instant> {
        let at = self.0.iter().filter_map(|s| s.held);
        at.map(|(_, at)| at + OUTPUT_SILENCE).min()
    }

    fn fall_silent(&mut self, now: Instant) {
        for slot in &mut self.0 {
            if slot.held.is_some_and(|(_, at)| now >= at + OUTPUT_SILENCE) {
                slot.held = None;
                slot.unseen = true;
            }
        }
    }
}

/// Length of a frame trailer, every version.
pub const TRAILER_LEN: usize = 64;
/// The layout [`FrameTrailer`] reads and writes.
pub const TRAILER_VERSION: u8 = 1;
const TRAILER_MARK: [u8; 4] = *b"PFVR";
/// Where the footer starts: version, the mark `PFVR`, then a CRC-32 of the 60 bytes before it.
const FOOTER: usize = TRAILER_LEN - 9;

/// What a frame's picture holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DynamicRange {
    /// BT.709 with the sRGB curve.
    Sdr = 0,
    /// BT.2020 with the PQ curve. SDR white is 80 nits, PQ code 0.486, where a flat stream's is
    /// 203 nits: a game's value 1.0 is 80 nits to SteamVR.
    Pq = 1,
}

/// The render pose of one frame: where the head was predicted to be when the game drew it,
/// and for when. The host appends one to every access unit of a VR session's first video
/// stream ([`V2_STREAM_VIDEO`](crate::packet::V2_STREAM_VIDEO)), and to no other stream; the
/// client turns the picture by the difference to the head's pose at scan-out.
///
/// ```text
/// 0..12   f32×3 position          28..36  u64 predicted_ns, session clock, a video pts's form
/// 12..28  f32×4 orientation       36      u8  range: 0 SDR, 1 PQ
///                                 37      u8  bit 0: gaze wanted
///                                 38..46  f32×2 shape
///                                 46..55  reserved, written zero
/// 55      u8    version           56..60  "PFVR"        60..64  u32 CRC-32 of bytes 0..60
/// ```
///
/// The footer's place and the 64 bytes hold for every version, so a reader finds the version
/// at nine bytes from the unit's end. Version 1 ignores the reserved bytes and byte 37's other
/// bits on read, so a later host may fill them without a new version.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameTrailer {
    pub position: Vec3,
    pub orientation: Quat,
    pub predicted_ns: u64,
    pub range: DynamicRange,
    /// The host asks for the player's gaze in the [`State`]s that follow. False from a host that
    /// has no use for it.
    pub gaze_wanted: bool,
    /// How the frame's picture is squeezed, two numbers from 0 to 1. Bytes that hold no shape read
    /// as [`FLAT`]. [`FrameTrailer::decode`] does not compare it with the
    /// [`VrHeadset::strongest_shape`]: a reader takes a frame over that on either axis as flat.
    pub shape: Shape,
}

impl FrameTrailer {
    pub fn encode(&self) -> [u8; TRAILER_LEN] {
        let mut b = Vec::with_capacity(TRAILER_LEN);
        put_f32s(&mut b, &self.position);
        put_f32s(&mut b, &self.orientation);
        b.extend_from_slice(&self.predicted_ns.to_le_bytes());
        b.push(self.range as u8);
        b.push(u8::from(self.gaze_wanted));
        put_f32s(&mut b, &self.shape);
        b.resize(FOOTER, 0);
        b.push(TRAILER_VERSION);
        b.extend_from_slice(&TRAILER_MARK);
        b.extend_from_slice(&crc32fast::hash(&b).to_le_bytes());
        b.try_into().expect("fixed layout")
    }

    /// The trailer `t` holds, if its mark and CRC check out and this build reads its
    /// version. Anything else is no pose.
    pub fn decode(t: &[u8; TRAILER_LEN]) -> Option<FrameTrailer> {
        let crc = u32::from_le_bytes(t[60..].try_into().expect("4 bytes"));
        if t[56..60] != TRAILER_MARK || crc32fast::hash(&t[..60]) != crc {
            return None;
        }
        if t[FOOTER] != TRAILER_VERSION {
            return None;
        }
        let mut r = Take(&t[..]);
        let (position, orientation) = (r.f32s::<3>(), r.f32s::<4>());
        let predicted_ns = r.u64();
        let range = match r.u8() {
            0 => DynamicRange::Sdr,
            1 => DynamicRange::Pq,
            _ => return None,
        };
        (finite(&position) && finite(&orientation)).then_some(FrameTrailer {
            position,
            orientation,
            predicted_ns,
            range,
            gaze_wanted: r.u8() & 1 != 0,
            shape: shape(r.f32s()),
        })
    }
}

/// `au` with `t` as its last [`TRAILER_LEN`] bytes.
pub fn append_trailer(au: &mut Vec<u8>, t: &FrameTrailer) {
    au.extend_from_slice(&t.encode());
}

/// The unit without its last [`TRAILER_LEN`] bytes, and the trailer they hold. Every unit of a
/// VR session's first video stream carries those bytes, so they come off whether or not they check out: a unit
/// whose tail was lost and zero-filled still loses them, with no pose. A unit shorter than a
/// trailer comes back whole, with no pose.
pub fn split_trailer(au: &[u8]) -> (&[u8], Option<FrameTrailer>) {
    let Some(body_len) = au.len().checked_sub(TRAILER_LEN) else {
        return (au, None);
    };
    let (body, tail) = au.split_at(body_len);
    let tail: &[u8; TRAILER_LEN] = tail.try_into().expect("TRAILER_LEN bytes");
    (body, FrameTrailer::decode(tail))
}

/// Most refresh rates a headset description lists; the rest are dropped.
pub const REFRESH_RATES_MAX: usize = 8;

/// The headset a client streams to, as the host's driver describes it to SteamVR at start.
/// `ClientHello` tag 41, nested fields:
///
/// | tag | value |
/// |---|---|
/// | 1 | 8 × f32: each eye's tangents as OpenVR's `GetProjectionRaw` gives them, left eye first |
/// | 2 | 6 × f32: each eye's offset from the head, metres, left eye first |
/// | 3 | n × u32: refresh rates the panel offers, mHz, at most [`REFRESH_RATES_MAX`] |
/// | 4 | f32: the panel's peak over SDR white while the client shows HDR; absent reads 1 |
/// | 5 | u8: bit 0 gaze |
/// | 6 | 2 × f32: the strongest shape the client reads; absent is none |
///
/// A host sends no [`DynamicRange::Pq`] to a peak of 1 or less, whatever the capability bits say.
/// The peak is what the panel reaches in HDR, not its state at the dial.
///
/// The panel's size and current rate are `Hello::mode`, both eyes side by side. An eye's x
/// offset is half the lens distance at start; [`Head::lens_distance_m`] moves it later.
#[derive(Clone, Debug, PartialEq)]
pub struct VrHeadset {
    /// Left, right, top, bottom, per eye.
    pub projection: [[f32; 4]; 2],
    pub eye_offset: [Vec3; 2],
    pub refresh_mhz: Vec<u32>,
    pub peak_over_sdr_white: f32,
    pub gaze: bool,
    /// The strongest shape the client reads, two numbers from 0 to 1. [`FLAT`] is none.
    pub strongest_shape: Shape,
}

/// Decoding refuses a float that is not finite, so equality is total on what crosses the wire.
impl Eq for VrHeadset {}

impl VrHeadset {
    pub(super) fn fields(&self) -> Fields {
        let mut proj = Vec::with_capacity(32);
        put_f32s(&mut proj, self.projection.as_flattened());
        let mut eyes = Vec::with_capacity(24);
        put_f32s(&mut eyes, self.eye_offset.as_flattened());
        let rates: Vec<u8> = self
            .refresh_mhz
            .iter()
            .filter(|&&r| r > 0)
            .take(REFRESH_RATES_MAX)
            .flat_map(|r| r.to_le_bytes())
            .collect();
        Fields::new()
            .bytes(1, &proj)
            .bytes(2, &eyes)
            .when(!rates.is_empty(), |f| f.bytes(3, &rates))
            .bytes(4, &self.peak_over_sdr_white.to_le_bytes())
            .u8(5, u8::from(self.gaze))
            .when(self.strongest_shape != FLAT, |f| {
                let mut strongest = Vec::with_capacity(8);
                put_f32s(&mut strongest, &self.strongest_shape);
                f.bytes(6, &strongest)
            })
    }

    /// `None` when the projection or the offsets are missing, a field is torn (rates included:
    /// a length that is not a multiple of 4), or a float is not finite. A client without a
    /// usable description gets no VR, never a failed handshake. A strongest shape that does not
    /// read is none, and the rest holds.
    pub(super) fn from_value(v: &[u8]) -> Option<VrHeadset> {
        let (mut proj, mut eyes, mut rates) = (None, None, Vec::new());
        let (mut peak, mut devices, mut strongest) = (1.0f32, 0u8, FLAT);
        let mut r = FieldReader::new(v);
        while let Some((tag, v)) = r.next_field().ok()? {
            match tag {
                1 => proj = <[u8; 32]>::try_from(v).ok(),
                2 => eyes = <[u8; 24]>::try_from(v).ok(),
                3 => {
                    (v.len() % 4 == 0).then_some(())?;
                    rates = v
                        .chunks_exact(4)
                        .map(|c| u32::from_le_bytes(c.try_into().expect("4 bytes")))
                        .filter(|&r| r > 0)
                        .take(REFRESH_RATES_MAX)
                        .collect()
                }
                4 => peak = f32::from_le_bytes(v.try_into().ok()?),
                5 => devices = v.first().copied().unwrap_or(0),
                6 => strongest = <[u8; 8]>::try_from(v).map_or(FLAT, |b| shape(Take(&b).f32s())),
                _ => {}
            }
        }
        let (proj, eyes) = (Take(&proj?).f32s::<8>(), Take(&eyes?).f32s::<6>());
        (finite(&proj) && finite(&eyes) && peak.is_finite()).then_some(())?;
        Some(VrHeadset {
            projection: [proj[..4].try_into().ok()?, proj[4..].try_into().ok()?],
            eye_offset: [eyes[..3].try_into().ok()?, eyes[3..].try_into().ok()?],
            refresh_mhz: rates,
            peak_over_sdr_white: peak,
            gaze: devices & 1 != 0,
            strongest_shape: strongest,
        })
    }
}

/// The host's answer to a [`VrHeadset`]: `ServerHello` tag 33, nested fields, tag 1 the size of
/// an eye in the stream (`width u32 ‖ height u32`). The size a game draws at is SteamVR's to
/// choose and crosses no wire. The refresh rate the host took is `Welcome::mode`'s, the video
/// stream's own; it is not repeated here.
///
/// Only [`VrAnswer::new`] makes one, so a host cannot send an answer a client refuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VrAnswer {
    eye_render: (u32, u32),
}

impl VrAnswer {
    /// `None` with a side of zero or past [`AXIS_MAX`](crate::config::AXIS_MAX), the longest
    /// axis a client takes.
    pub fn new(width: u32, height: u32) -> Option<VrAnswer> {
        let side = 1..=crate::config::AXIS_MAX;
        (side.contains(&width) && side.contains(&height)).then_some(VrAnswer {
            eye_render: (width, height),
        })
    }

    /// The size of an eye in the stream: width, height.
    pub fn eye_render(&self) -> (u32, u32) {
        self.eye_render
    }

    pub(super) fn fields(&self) -> Fields {
        let (w, h) = self.eye_render;
        Fields::new().bytes(1, &[w.to_le_bytes(), h.to_le_bytes()].concat())
    }

    /// `None` without the size of an eye, with a torn one, or with one [`VrAnswer::new`] refuses.
    pub(super) fn from_value(v: &[u8]) -> Option<VrAnswer> {
        let mut size = None;
        let mut r = FieldReader::new(v);
        while let Some((tag, v)) = r.next_field().ok()? {
            if tag == 1 {
                let b = <[u8; 8]>::try_from(v).ok()?;
                let mut t = Take(&b);
                size = Some((t.u32(), t.u32()));
            }
        }
        let (w, h) = size?;
        VrAnswer::new(w, h)
    }
}

/// The VR answer a session runs on: the host's, when both ends set
/// [`FEATURE_VR`](super::registry::FEATURE_VR). `None` is a plain session: the host appends no
/// trailer, and the client splits none and sends no state.
pub fn in_force(sh: &super::hello::ServerHello) -> Option<VrAnswer> {
    sh.vr
        .filter(|_| sh.features.has(super::registry::FEATURE_VR))
}

#[cfg(test)]
mod tests {
    use super::super::features::FeatureSet;
    use super::super::hello::{ClientHello, ServerHello};
    use super::super::msg::V2Message;
    use super::super::registry::*;
    use super::*;
    use proptest::prelude::*;

    fn body(seed: f32) -> BodyPose {
        BodyPose {
            position: [seed, 1.6, -0.25],
            orientation: [0.92, 0.0, 0.38, 0.0],
            linear_velocity: [0.1, -0.2, seed],
            angular_velocity: [0.0, 1.5, -0.5],
            tracking: Tracking::RotationOnly,
        }
    }

    fn controller(model: u16) -> Controller {
        Controller {
            model,
            plays: plays::PULSES | plays::TRIGGER_EFFECTS,
            charge: Some(65),
            power: Power::Fault,
            touched: 1 << button::TRIGGER | 1 << button::UPPER,
            edges: Edges([1, 2, 3, 4, 5, 6, 255, 0]),
            reported_ns: 0x1112_1314_1516_1718,
            stick: [-0.5, 1.0],
            trigger: 0.75,
            grip: 0.125,
            trigger_near: 0.25,
            grip_near: 0.0625,
        }
    }

    fn eyes() -> Eyes {
        Eyes {
            eyes: [
                Eye {
                    gaze: Some([-0.205, 0.138, -0.969]),
                    openness: Some(0.8),
                },
                Eye {
                    gaze: None,
                    openness: Some(0.0),
                },
            ],
            measured_ns: 0x2122_2324_2526_2728,
        }
    }

    fn full() -> State {
        State {
            moment: Some(Moment {
                pose_ns: 0x0102_0304_0506_0708,
                photon_latency_us: 20_000,
            }),
            head: Some(Head {
                pose: body(0.5),
                lens_distance_m: 0.0635,
            }),
            hands: [Some(body(-0.2)), Some(body(0.2))],
            gaze: Some(eyes()),
            controllers: [Some(controller(1)), Some(controller(0x0203))],
        }
    }

    /// `full()` with its left controller alone, as a press sends it.
    fn left_only() -> State {
        State {
            controllers: [full().controllers[0], None],
            ..State::default()
        }
    }

    fn output() -> Output {
        let effect = [0x25, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        Output {
            hands: [
                Some(HandOutput::default()),
                Some(HandOutput {
                    pulse: 200,
                    frequency_hz: 160.0,
                    amplitude: 0.5,
                    remaining_us: 250_000,
                    trigger_effect: effect,
                }),
            ],
        }
    }

    /// The start of field `n` in an encoded datagram: its value's place and length.
    fn field_at(b: &[u8], n: u64) -> (usize, usize) {
        let mut at = 5;
        while at < b.len() {
            let (tag, a) = get_varint(&b[at..]).unwrap();
            let (len, c) = get_varint(&b[at + a..]).unwrap();
            if tag == n {
                return (at + a + c, len as usize);
            }
            at += a + c + len as usize;
        }
        panic!("no field {n}");
    }

    /// Every set of fields, each absent or there, reads back as sent, and cut short it reads as
    /// nothing or as the fields before the cut.
    #[test]
    fn every_set_of_fields_round_trips() {
        for mask in 0u8..128 {
            let on = |bit: u8| mask & (1 << bit) != 0;
            let f = full();
            let s = State {
                moment: f.moment.filter(|_| on(0)),
                head: f.head.filter(|_| on(1)),
                hands: [f.hands[0].filter(|_| on(2)), f.hands[1].filter(|_| on(3))],
                gaze: f.gaze.filter(|_| on(4)),
                controllers: [
                    f.controllers[0].filter(|_| on(5)),
                    f.controllers[1].filter(|_| on(6)),
                ],
            };
            let b = s.encode(9);
            let sizes = [12, 57, 53, 53, 41, 46, 46];
            let len: usize = (0..7)
                .filter(|&i| on(i))
                .map(|i| 2 + sizes[i as usize])
                .sum();
            assert_eq!(b.len(), 5 + len, "fields {mask:07b}");
            assert_eq!(State::decode(&b), Some((9, s)), "fields {mask:07b}");
            assert_eq!(s.has_hands(), mask & 0b110_1100 != 0, "fields {mask:07b}");
            assert!(!s.without_hands().has_hands());
        }
    }

    /// The bytes on the wire are pinned: a change here is a wire change. One complete state, one
    /// with a controller alone, one output.
    #[test]
    fn the_layouts_are_pinned() {
        let s = full().encode(7);
        assert_eq!(s[..5], [0xD8, 7, 0, 0, 0]);
        assert_eq!(
            s[5..19],
            [1, 12, 8, 7, 6, 5, 4, 3, 2, 1, 0x20, 0x4E, 0, 0],
            "moment"
        );
        // Field number, value length, place of the value.
        let fields = [
            (2, 57, 21),
            (3, 53, 80),
            (4, 53, 135),
            (5, 41, 190),
            (6, 46, 233),
        ];
        for (n, len, at) in fields {
            assert_eq!(s[at - 2..at], [n, len], "field {n}");
            assert_eq!(field_at(&s, n.into()), (at, len.into()));
        }
        assert_eq!(s[21..25], 0.5f32.to_le_bytes(), "the head's x");
        assert_eq!(s[33..37], 0.92f32.to_le_bytes(), "the head's w");
        assert_eq!(s[21 + 52], 2, "the head's tracking");
        assert_eq!(
            s[21 + 53..21 + 57],
            0.0635f32.to_le_bytes(),
            "lens distance"
        );
        assert_eq!(s[80..84], (-0.2f32).to_le_bytes(), "the left hand's x");
        assert_eq!(s[190], 0b1101, "which eye values hold");
        let eyes = [-0.205f32, 0.138, -0.969, 0.0, 0.0, 0.0, 0.8, 0.0].map(f32::to_le_bytes);
        assert_eq!(s[191..223], *eyes.as_flattened(), "left first");
        assert_eq!(
            s[223..231],
            [0x28, 0x27, 0x26, 0x25, 0x24, 0x23, 0x22, 0x21],
            "the gaze's time"
        );
        let (right, _) = field_at(&s, 7);
        assert_eq!(s[right..right + 2], [3, 2], "the right controller's model");
        assert_eq!(s.len(), 327);

        let pressed = left_only().encode(0x0A0B_0C0D);
        let head = [0xD8, 0x0D, 0x0C, 0x0B, 0x0A, 6, 46];
        #[rustfmt::skip]
        let body = [
            1, 0, 0b101, 65, 4, 0b100_0001, 1, 2, 3, 4, 5, 6, 255, 0, // model to edges
            0x18, 0x17, 0x16, 0x15, 0x14, 0x13, 0x12, 0x11, // reported_ns
            0, 0, 0, 0xBF, 0, 0, 0x80, 0x3F, // stick
            0, 0, 0x40, 0x3F, 0, 0, 0, 0x3E, // trigger, grip
            0, 0, 0x80, 0x3E, 0, 0, 0x80, 0x3D, // trigger_near, grip_near
        ];
        assert_eq!(pressed, [&head[..], &body].concat());

        #[rustfmt::skip]
        let out = [
            0xD9, 1, 0, 0, 0,
            1, 24, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            2, 24, 200, 0, 0, 0x20, 0x43, 0, 0, 0, 0x3F, 0x90, 0xD0, 3, 0,
            0x25, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10,
        ];
        assert_eq!(output().encode(1), out);
        assert_eq!(Output::decode(&out), Some((1, output())));
    }

    /// The largest state fits the smallest datagram a session can send. RFC 9000 §14 guarantees
    /// a 1200-byte UDP payload; quinn-proto's `Datagrams::max_size` takes off a short header
    /// with the longest connection id (1 + 20), a 4-byte packet number, the 16-byte AEAD tag
    /// and its 9-byte DATAGRAM frame bound.
    #[test]
    fn the_largest_state_fits_the_smallest_datagram() {
        const SMALLEST_DATAGRAM: usize = 1200 - (1 + 20 + 4 + 16) - 9;
        let wire = super::super::dgram::wrap(&full().encode(0)).unwrap();
        assert_eq!(wire.len(), 328);
        assert!(wire.len() <= SMALLEST_DATAGRAM);
        let both = State {
            controllers: full().controllers,
            ..State::default()
        };
        let wire = super::super::dgram::wrap(&both.encode(0)).unwrap();
        assert_eq!(wire.len(), 102);
    }

    /// A value a later build made longer is read by the part this one knows, and a field number it
    /// does not know is skipped, in both directions.
    #[test]
    fn longer_values_and_unknown_fields_are_read_past() {
        fn grown(b: &[u8]) -> Vec<u8> {
            let mut out = Fields::new().bytes(90, &[0xAA; 70]);
            let mut r = FieldReader::new(&b[5..]);
            while let Some((n, v)) = r.next_field().unwrap() {
                out = out.bytes(n, &[v, &[0xFF; 9]].concat());
            }
            [&b[..5], &out.bytes(8, &[]).into_body()].concat()
        }
        let s = grown(&full().encode(3));
        assert_eq!(State::decode(&s), Some((3, full())));
        let o = grown(&output().encode(4));
        assert_eq!(Output::decode(&o), Some((4, output())));
    }

    /// A short value, a repeated field, a torn field, a float that is not finite or another tag
    /// refuses the whole datagram.
    #[test]
    fn a_datagram_that_does_not_read_is_refused() {
        let read = |b: &[u8]| State::decode(b).is_some() || Output::decode(b).is_some();
        for b in [full().encode(1), output().encode(1)] {
            assert!(read(&b));
            let mut r = FieldReader::new(&b[5..]);
            while let Some((n, v)) = r.next_field().unwrap() {
                let alone = |v: &[u8]| [&b[..5], &Fields::new().bytes(n, v).into_body()].concat();
                assert!(read(&alone(v)), "field {n}");
                assert!(!read(&alone(&v[..v.len() - 1])), "field {n}, short");
                let twice = [&alone(v)[..], &alone(v)[5..]].concat();
                assert!(!read(&twice), "field {n}, repeated");
            }
            assert!(!read(&b[..b.len() - 1]), "torn");
            assert!(!read(&b[..4]), "a number cut short");
            assert!(!read(&[&[0xD6], &b[1..]].concat()), "another tag");
        }
        // Where each field's floats start, and how many there are.
        let floats = [
            (2, 0, 13),
            (2, 53, 1),
            (3, 0, 13),
            (4, 0, 13),
            (5, 1, 3),
            (5, 25, 2),
            (6, 22, 6),
            (7, 22, 6),
        ];
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for (n, start, count) in floats {
                for i in 0..count {
                    let mut b = full().encode(1);
                    let at = field_at(&b, n).0 + start + 4 * i;
                    b[at..at + 4].copy_from_slice(&bad.to_le_bytes());
                    assert_eq!(State::decode(&b), None, "field {n}, float {i}, {bad}");
                }
            }
            for at in [1, 5] {
                let mut b = output().encode(1);
                let at = field_at(&b, 2).0 + at;
                b[at..at + 4].copy_from_slice(&bad.to_le_bytes());
                assert_eq!(Output::decode(&b), None, "output float at {at}, {bad}");
            }
        }
    }

    /// The first 33 bytes of the gaze, all but its time, refuse the datagram: a gaze of unknown
    /// age is not read.
    #[test]
    fn a_gaze_without_its_time_refuses_the_datagram() {
        let value = eyes().value();
        let read = |v: &[u8]| {
            let fields = Fields::new().bytes(5, v).into_body();
            State::decode(&[&[STATE_MAGIC, 1, 0, 0, 0][..], &fields].concat())
        };
        assert_eq!(read(&value).unwrap().1.gaze, Some(eyes()));
        assert_eq!(read(&value[..33]), None);
    }

    /// `Debug` of everything that holds a gaze says which values are there and prints none.
    #[test]
    fn the_debug_of_a_state_holds_no_gaze() {
        let made = Eyes {
            eyes: [
                Eye {
                    gaze: Some([0.123456, -0.234567, 0.345678]),
                    openness: Some(0.456789),
                },
                Eye {
                    gaze: Some([0.567891, 0.678912, -0.789123]),
                    openness: None,
                },
            ],
            measured_ns: 7,
        };
        let state = State {
            gaze: Some(made),
            ..full()
        };
        let mut newest = NewestState::default();
        assert!(newest.take(1, &state));
        for said in [
            format!("{:?} {made:?} {state:?} {newest:?}", made.eyes[0]),
            format!("{:#?} {made:#?} {state:#?} {newest:#?}", made.eyes[0]),
        ] {
            for digits in [
                "123456", "234567", "345678", "456789", "567891", "678912", "789123",
            ] {
                assert!(!said.contains(digits), "{digits}");
            }
        }
        let eyes =
            "[Eye { gaze: Some(()), openness: Some(()) }, Eye { gaze: Some(()), openness: None }]";
        let want = format!("Eyes {{ eyes: {eyes}, measured_ns: 7 }}");
        assert_eq!(format!("{made:?}"), want);
    }

    /// A byte with no meaning here reads as unknown, and an eye value that does not hold is not
    /// read, even when its bytes are not a number.
    #[test]
    fn unknown_bytes_read_as_unknown() {
        let mut b = full().encode(1);
        let (hand, eyes_at, left) = (field_at(&b, 3).0, field_at(&b, 5).0, field_at(&b, 6).0);
        b[hand + 52] = 9;
        b[eyes_at + 1 + 12..eyes_at + 1 + 16].copy_from_slice(&f32::NAN.to_le_bytes());
        (b[left + 3], b[left + 4]) = (140, 9);
        let (_, s) = State::decode(&b).unwrap();
        assert_eq!(s.hands[0].unwrap().tracking, Tracking::Lost);
        assert_eq!(s.gaze, Some(eyes()));
        let c = s.controllers[0].unwrap();
        assert_eq!((c.charge, c.power), (Some(100), Power::Unknown));
        b[left + 3] = 0xFF;
        let (_, s) = State::decode(&b).unwrap();
        assert_eq!(s.controllers[0].unwrap().charge, None);
        for (byte, power) in [
            (0, Power::Unknown),
            (1, Power::Battery),
            (2, Power::Charging),
            (3, Power::Full),
            (4, Power::Fault),
        ] {
            assert_eq!((Power::from_u8(byte), power as u8), (power, byte));
        }
        for (byte, tracking) in [
            (0, Tracking::Lost),
            (1, Tracking::Tracked),
            (2, Tracking::RotationOnly),
            (3, Tracking::OutOfRange),
        ] {
            let read = (Tracking::from_u8(byte), tracking as u8);
            assert_eq!(read, (tracking, byte));
        }
    }

    /// The count moves by one for a press and by one for a release. Across the wrap, 255 to 0 is
    /// one release, and a tap lost with both its datagrams is two.
    #[test]
    fn edges_count_what_changed_since() {
        let seen = Edges([0, 7, 255, 254, 0, 0, 0, 0]);
        let now = Edges([1, 7, 0, 0, 0, 0, 0, 0]);
        assert_eq!(now.since(&seen), [1, 0, 1, 2, 0, 0, 0, 0]);
        assert_eq!(now.since(&now), [0; 8]);
        assert!(now.held(button::TRIGGER) && now.held(button::GRIP));
        assert!(seen.held(button::STICK) && !now.held(button::STICK));
        assert!(!seen.held(button::SYSTEM), "254 is even: up");
    }

    #[test]
    fn a_number_is_newer_across_the_wrap() {
        assert!(newer(0, None) && newer(u32::MAX, None));
        assert!(newer(8, Some(7)) && !newer(7, Some(7)) && !newer(6, Some(7)));
        assert!(newer(2, Some(u32::MAX)) && !newer(u32::MAX, Some(2)));
        assert!(newer(5 + u32::MAX / 2, Some(5)) && !newer(6 + u32::MAX / 2, Some(5)));
    }

    /// The right controller alone, its model `n`.
    fn right(n: u16) -> State {
        State {
            controllers: [None, Some(controller(n))],
            ..State::default()
        }
    }

    /// A complete state with the head at `x` and the given controllers.
    fn complete(x: f32, controllers: [Option<Controller>; 2]) -> State {
        let head = Head {
            pose: body(x),
            ..Head::default()
        };
        State {
            moment: full().moment,
            head: Some(head),
            controllers,
            ..State::default()
        }
    }

    fn head_x(n: &NewestState) -> Option<f32> {
        n.state().head.map(|h| h.pose.position[0])
    }

    /// A late complete state without the controller does not undo a press that overtook it, and
    /// its poses still count.
    #[test]
    fn a_late_pose_behind_an_early_press_is_taken() {
        let mut n = NewestState::default();
        assert!(n.take(9, &complete(9.0, [None; 2])));
        assert!(n.take(11, &right(11)));
        assert!(n.take(10, &complete(10.0, [None; 2])));
        assert_eq!(n.state().controllers, [None, Some(controller(11))]);
        assert_eq!(head_x(&n), Some(10.0));
        assert!(!n.take(10, &complete(1.0, [None; 2])), "a copy");
        assert!(n.take(12, &complete(12.0, [None; 2])));
        assert_eq!(n.state().controllers, [None; 2], "12 says it is gone");
    }

    /// A late press behind a complete state that says the controller is gone stays gone.
    #[test]
    fn a_late_press_behind_an_absence_changes_nothing() {
        let mut n = NewestState::default();
        assert!(n.take(12, &complete(12.0, [None; 2])));
        assert!(!n.take(11, &right(11)));
        assert_eq!(n.state().controllers, [None; 2]);
        assert_eq!(head_x(&n), Some(12.0));
    }

    /// A complete state speaks about every field: each one it lacks is gone. One without a moment
    /// speaks about the controllers it carries and nothing else.
    #[test]
    fn what_a_state_speaks_about() {
        let mut n = NewestState::default();
        assert!(!n.take(0, &State::default()), "it says nothing");
        let posed = State {
            moment: None,
            ..full()
        };
        assert!(n.take(1, &posed));
        let bare = State {
            controllers: full().controllers,
            ..State::default()
        };
        assert_eq!(*n.state(), bare, "poses without a moment are ignored");
        assert!(n.take(2, &full()));
        assert_eq!(*n.state(), full());
        assert!(n.take(3, &right(3)));
        let want = [full().controllers[0], Some(controller(3))];
        assert_eq!(
            n.state().controllers,
            want,
            "the left one is not spoken about"
        );
        assert_eq!(n.state().gaze, full().gaze);
        let empty = State {
            moment: full().moment,
            ..State::default()
        };
        assert!(n.take(4, &empty));
        assert_eq!(*n.state(), empty);
    }

    /// Each order of any three datagrams ends in the same state: what arrives last does not win,
    /// what was sent last does.
    #[test]
    fn the_order_of_arrival_does_not_matter() {
        let sent = [
            (u32::MAX, complete(1.0, full().controllers)),
            (0, right(7)),
            (1, left_only()),
            (2, complete(2.0, [None, Some(controller(8))])),
            (3, right(9)),
        ];
        for [a, b, c] in [[0, 1, 2], [1, 2, 3], [2, 3, 4], [0, 3, 4], [1, 3, 4]] {
            let end = |order: [usize; 3]| {
                let mut n = NewestState::default();
                for i in order {
                    n.take(sent[i].0, &sent[i].1);
                }
                *n.state()
            };
            for order in [[a, c, b], [b, a, c], [b, c, a], [c, a, b], [c, b, a]] {
                assert_eq!(end(order), end([a, b, c]), "{order:?}");
            }
        }
    }

    /// Both hands with pulse `n` and trigger mode `mode`.
    fn playing(n: u8, mode: u8) -> Output {
        let mut trigger_effect = [0; 11];
        trigger_effect[0] = mode;
        let hand = HandOutput {
            pulse: n,
            frequency_hz: 160.0,
            amplitude: 1.0,
            remaining_us: 5_000,
            trigger_effect,
        };
        Output {
            hands: [Some(hand); 2],
        }
    }

    /// `n`'s changes at `now`: the pulse number and trigger mode of each hand that has one. Three
    /// at most, one more than there can be, so a change told again and again ends the test.
    fn changes(n: &mut NewestOutput, now: Instant) -> Vec<(Hand, u8, u8)> {
        std::iter::from_fn(|| n.next_change(now))
            .take(3)
            .map(|(hand, o)| (hand, o.pulse, o.trigger_effect[0]))
            .collect()
    }

    fn both(n: u8, mode: u8) -> Vec<(Hand, u8, u8)> {
        vec![(Hand::Left, n, mode), (Hand::Right, n, mode)]
    }

    /// A copy is never a change, so it plays once; an older output behind a newer one changes
    /// nothing; another pulse number or another effect is a change. Each hand has its own order.
    #[test]
    fn the_newest_output_wins_for_each_hand() {
        let (mut n, t) = (NewestOutput::default(), Instant::now());
        assert_eq!(changes(&mut n, t), []);
        let same = |n: &mut NewestOutput, seq, o: Output| {
            n.take(seq, &o, t);
            changes(n, t)
        };
        assert_eq!(same(&mut n, 5, playing(1, 0)), both(1, 0), "the first");
        assert_eq!(same(&mut n, 5, playing(2, 0)), [], "the datagram again");
        assert_eq!(same(&mut n, 6, playing(1, 0)), [], "a copy of the pulse");
        assert_eq!(same(&mut n, 4, playing(0, 0x21)), [], "an older one");
        assert_eq!(same(&mut n, 7, playing(2, 0)), both(2, 0), "a pulse");
        assert_eq!(
            same(&mut n, 8, playing(2, 0x21)),
            both(2, 0x21),
            "an effect"
        );
        let left = Output {
            hands: [playing(3, 0x21).hands[0], None],
        };
        assert_eq!(same(&mut n, 10, left), [(Hand::Left, 3, 0x21)]);
        let late = same(&mut n, 9, playing(4, 0x21));
        assert_eq!(late, [(Hand::Right, 4, 0x21)], "late for the left");
        let mut stiffer = left;
        stiffer.hands[0].as_mut().unwrap().trigger_effect[10] = 7;
        let told = same(&mut n, 11, stiffer);
        assert_eq!(told, [(Hand::Left, 3, 0x21)], "the same effect, stiffer");
    }

    /// A 5 ms pulse whose datagram and first copy are lost still plays off the second copy, and a
    /// lost stop and a lost release heal with the next datagram.
    #[test]
    fn a_copy_heals_a_lost_output() {
        let (mut n, t) = (NewestOutput::default(), Instant::now());
        n.take(0, &playing(1, 0x21), t);
        changes(&mut n, t);
        // Numbers 1 and 2 are lost.
        n.take(3, &playing(2, 0x21), t + Duration::from_millis(16));
        let (_, played) = n.next_change(t).unwrap();
        assert_eq!((played.pulse, played.remaining_us), (2, 5_000));
        // Numbers 4 to 6 said stop and release, and are lost; 7 repeats it.
        let mut stop = playing(3, 5);
        stop.hands[0].as_mut().unwrap().amplitude = 0.0;
        n.take(7, &stop, t + Duration::from_millis(250));
        let (hand, stopped) = n.next_change(t).unwrap();
        assert_eq!((hand, stopped.amplitude), (Hand::Left, 0.0));
        assert_eq!(stopped.trigger_effect[0], 5);
    }

    /// An app that reads late misses an older pulse but never the stop, and gets one output a hand,
    /// not a queue. A change it did not see is not lost to a copy that came behind it.
    #[test]
    fn an_app_that_reads_late_gets_the_stop() {
        let (mut n, t) = (NewestOutput::default(), Instant::now());
        for (seq, pulse) in [(0, 1), (1, 2), (2, 3), (3, 3)] {
            let mut o = playing(pulse, 0);
            if pulse == 3 {
                o.hands.iter_mut().flatten().for_each(|h| h.amplitude = 0.0);
            }
            n.take(seq, &o, t);
        }
        let seen: Vec<_> = std::iter::from_fn(|| n.next_change(t)).collect();
        assert_eq!(seen.len(), 2);
        assert!(seen.iter().all(|(_, o)| (o.pulse, o.amplitude) == (3, 0.0)));
    }

    /// One second without output ends a hand's vibration and effect, once. The next newer datagram
    /// is then taken whole, the same pulse included; an older one still changes nothing. Before the
    /// first output silence does nothing.
    #[test]
    fn a_silent_host_ends_what_plays() {
        let (mut n, t) = (NewestOutput::default(), Instant::now());
        let at = |ms: u64| t + Duration::from_millis(ms);
        assert_eq!(n.silent_at(), None);
        assert_eq!(changes(&mut n, at(5_000)), []);
        n.take(5, &playing(1, 0x21), at(5_000));
        assert_eq!(changes(&mut n, at(5_000)), both(1, 0x21));
        n.take(6, &playing(1, 0x21), at(5_900));
        assert_eq!(n.silent_at(), Some(at(6_900)), "a copy renews");
        assert_eq!(changes(&mut n, at(6_899)), []);
        let silent = [
            (Hand::Left, HandOutput::default()),
            (Hand::Right, HandOutput::default()),
        ];
        let seen: Vec<_> = std::iter::from_fn(|| n.next_change(at(6_900))).collect();
        assert_eq!(seen, silent);
        assert_eq!((n.silent_at(), n.next_change(at(9_000))), (None, None));
        n.take(6, &playing(1, 0x21), at(9_000));
        assert_eq!(changes(&mut n, at(9_000)), [], "a late copy");
        n.take(7, &playing(1, 0x21), at(9_000));
        assert_eq!(changes(&mut n, at(9_000)), both(1, 0x21), "it resumes");
        // Nobody asked while the host was silent: the next output is still taken whole.
        n.take(8, &playing(1, 0x21), at(11_000));
        assert_eq!(changes(&mut n, at(11_000)), both(1, 0x21));
        // One hand alone falls silent.
        let left = Output {
            hands: [playing(1, 0x21).hands[0], None],
        };
        n.take(9, &left, at(11_500));
        assert_eq!(changes(&mut n, at(12_200)), [(Hand::Right, 0, 0)]);
    }

    /// State rides under its own kind and reaches no client; output rides with rumble. The tags of
    /// the first VR builds ride under none.
    #[test]
    fn state_and_output_ride_their_kinds() {
        use super::super::dgram::{client_payload, decode, encode, wrap, Dgram};
        let state = full().encode(1);
        let w = wrap(&state).unwrap();
        assert_eq!(get_varint(&w).unwrap().0, DGRAM_POSE);
        assert_eq!(decode(&w), Some(Dgram::Pose(&state)));
        assert_eq!(client_payload(&w), None);
        let out = output().encode(1);
        let w = wrap(&out).unwrap();
        assert_eq!(get_varint(&w).unwrap().0, DGRAM_RUMBLE);
        assert_eq!(client_payload(&w), Some(&out[..]));
        assert_eq!(decode(&encode(DGRAM_INPUT_STATE, &state)), None);
        for tag in [0xD6, 0xD7, 0xDA] {
            assert_eq!(wrap(&[tag, 0, 0, 0, 0]), None);
            assert_eq!(decode(&encode(DGRAM_POSE, &[tag, 0])), None);
            assert_eq!(decode(&encode(DGRAM_RUMBLE, &[tag, 0])), None);
        }
    }

    fn trailer() -> FrameTrailer {
        FrameTrailer {
            position: [0.1, 1.62, -0.03],
            orientation: [0.99, 0.01, -0.12, 0.0],
            predicted_ns: 1_700_000_000_500_000_000,
            range: DynamicRange::Pq,
            gaze_wanted: false,
            shape: FLAT,
        }
    }

    /// `t` with `change` made to it and a CRC that fits.
    fn changed(t: FrameTrailer, change: impl FnOnce(&mut [u8; TRAILER_LEN])) -> [u8; TRAILER_LEN] {
        let mut b = t.encode();
        change(&mut b);
        let crc = crc32fast::hash(&b[..60]).to_le_bytes();
        b[60..].copy_from_slice(&crc);
        b
    }

    #[test]
    fn a_trailer_appends_and_splits_off() {
        let au = vec![0x5A; 3000];
        let mut sent = au.clone();
        append_trailer(&mut sent, &trailer());
        assert_eq!(sent.len(), au.len() + TRAILER_LEN);
        assert_eq!(
            sent[sent.len() - 9],
            TRAILER_VERSION,
            "the version, nine from the end"
        );
        assert_eq!(&sent[sent.len() - 8..sent.len() - 4], b"PFVR");
        assert_eq!(split_trailer(&sent), (&au[..], Some(trailer())));
        // The bytes on the wire are pinned: a change here is a wire change.
        let t = trailer().encode();
        assert_eq!(t[..4], 0.1f32.to_le_bytes());
        assert_eq!(t[28..36], 1_700_000_000_500_000_000u64.to_le_bytes());
        assert_eq!(t[36], 1);
        assert!(t[37..55].iter().all(|&b| b == 0));
        assert_eq!(t[60..], crc32fast::hash(&t[..60]).to_le_bytes());
    }

    /// A unit whose tail was lost reaches the client zero-filled, or with a stale or torn
    /// trailer. Each loses its last 64 bytes and carries no pose.
    #[test]
    fn a_trailer_that_does_not_check_out_is_no_pose() {
        let mut sent = vec![0x5A; 3000];
        append_trailer(&mut sent, &trailer());
        let body = &sent[..3000];
        let mut zeroed = sent.clone();
        zeroed[3000..].fill(0);
        assert_eq!(split_trailer(&zeroed), (body, None));
        // A hole that ends inside the trailer: its first bytes zero, its footer intact.
        let mut torn = sent.clone();
        torn[3000..3020].fill(0);
        assert_eq!(split_trailer(&torn), (body, None));
        for i in [0, 30, 55, 57, 63] {
            let mut flipped = sent.clone();
            flipped[3000 + i] ^= 0x01;
            assert_eq!(split_trailer(&flipped), (body, None), "byte {i}");
        }
        // A version this build does not read still comes off, with no pose.
        let newer = changed(trailer(), |t| t[FOOTER] = 2);
        let unit = [body, &newer[..]].concat();
        assert_eq!(split_trailer(&unit), (body, None));
        // A unit shorter than a trailer comes back whole.
        assert_eq!(split_trailer(&sent[..63]), (&sent[..63], None));
        assert_eq!(split_trailer(&sent[3000..]), (&[][..], Some(trailer())));
    }

    /// Version 1 reads past bytes 46..55 and the upper bits of byte 37: a trailer that fills
    /// them, with a CRC over them, gives the same pose, and that pose encodes to the zero-filled
    /// form and back.
    #[test]
    fn a_trailer_with_filled_reserved_bytes_reads_the_same() {
        let filled = changed(trailer(), |t| {
            t[37] = 0xFE;
            t[46..FOOTER].fill(0xA5);
        });
        let read = FrameTrailer::decode(&filled).unwrap();
        assert_eq!(read, trailer());
        assert_eq!(FrameTrailer::decode(&read.encode()), Some(read));
    }

    /// Bit 0 of byte 37 is "gaze wanted", there and back. It moves no other byte before the CRC,
    /// and no other bit of the byte says it.
    #[test]
    fn byte_37_is_gaze_wanted_and_nothing_else() {
        let wanted = FrameTrailer {
            gaze_wanted: true,
            ..trailer()
        };
        assert_eq!(FrameTrailer::decode(&wanted.encode()), Some(wanted));
        let mut plain = trailer().encode();
        plain[37] = 1;
        assert_eq!(wanted.encode()[..60], plain[..60]);
        for bit in 0..8 {
            let one = changed(trailer(), |t| t[37] = 1 << bit);
            let read = FrameTrailer::decode(&one).unwrap();
            assert_eq!(read.gaze_wanted, bit == 0, "bit {bit}");
        }
    }

    /// A host without the flag writes zeros from byte 37 on, which asks for no gaze, and one
    /// without shapes from byte 38 on, which is a flat picture.
    #[test]
    fn an_older_hosts_trailer_wants_no_gaze_and_is_flat() {
        let newest = FrameTrailer {
            gaze_wanted: true,
            shape: [0.5, 1.0],
            ..trailer()
        };
        let no_shape = changed(newest, |t| t[38..FOOTER].fill(0));
        let read = FrameTrailer::decode(&no_shape).unwrap();
        assert_eq!((read.gaze_wanted, read.shape), (true, FLAT));
        let no_gaze = changed(newest, |t| t[37..FOOTER].fill(0));
        assert_eq!(FrameTrailer::decode(&no_gaze), Some(trailer()));
    }

    /// Bytes 38..46 are the frame's shape, x first, and nothing else moves: a client that reads
    /// past them finds the pose it always found. The version stays 1.
    #[test]
    fn a_frames_shape_rides_in_bytes_38_to_45() {
        let shaped = FrameTrailer {
            shape: [0.487, 1.0],
            ..trailer()
        };
        assert_eq!(FrameTrailer::decode(&shaped.encode()), Some(shaped));
        let (mut b, flat) = (shaped.encode(), trailer().encode());
        assert_eq!(b[38..42], 0.487f32.to_le_bytes());
        assert_eq!(b[42..46], 1.0f32.to_le_bytes());
        b[38..46].fill(0);
        assert_eq!(b[..60], flat[..60]);
    }

    /// What is no shape on one axis is none on both, in a trailer and in a hello, and it takes
    /// nothing else with it.
    #[test]
    fn a_number_that_is_no_shape_reads_as_flat() {
        let (inf, over) = (f32::INFINITY, 1.0f32.next_up());
        for bad in [f32::NAN, inf, -inf, -0.01, over] {
            for shape in [[bad, 0.5], [0.5, bad]] {
                let t = FrameTrailer { shape, ..trailer() };
                assert_eq!(FrameTrailer::decode(&t.encode()), Some(trailer()));
                let h = VrHeadset {
                    strongest_shape: shape,
                    ..headset()
                };
                let read = VrHeadset::from_value(&h.fields().into_body()).unwrap();
                assert_eq!(read.strongest_shape, FLAT);
                assert_eq!(read.projection, headset().projection);
            }
        }
    }

    /// Tag 6 follows what a hello without it holds, so a client that reads no shape sends the
    /// bytes it always sent, and a host that skips the tag reads the same headset.
    #[test]
    fn the_strongest_shape_is_a_field_of_its_own() {
        let none = VrHeadset {
            strongest_shape: FLAT,
            ..headset()
        };
        let (with, without) = (headset().fields(), none.fields());
        let (with, without) = (with.into_body(), without.into_body());
        let six = [&[6, 8][..], &1.0f32.to_le_bytes(), &0.8f32.to_le_bytes()].concat();
        assert_eq!(with, [&without[..], &six].concat());
        assert_eq!(VrHeadset::from_value(&without), Some(none.clone()));
        assert_eq!(VrHeadset::from_value(&with), Some(headset()));
        // A field this build does not know is skipped wherever it stands.
        let later = Fields::new().bytes(7, &[1, 2, 3]).into_body();
        let later = [&later[..], &with].concat();
        assert_eq!(VrHeadset::from_value(&later), Some(headset()));
        for torn in [&[][..], &[0; 4], &[0x3F; 7], &[0; 12]] {
            let torn = Fields::new().bytes(6, torn).into_body();
            let read = VrHeadset::from_value(&[&without[..], &torn].concat());
            assert_eq!(read, Some(none.clone()));
        }
    }

    fn headset() -> VrHeadset {
        VrHeadset {
            projection: [[-1.2, 0.9, -1.1, 1.0], [-0.9, 1.2, -1.1, 1.0]],
            eye_offset: [[-0.0315, 0.0, 0.0], [0.0315, 0.0, 0.0]],
            refresh_mhz: vec![90_000, 120_000],
            peak_over_sdr_white: 4.0,
            gaze: true,
            strongest_shape: [1.0, 0.8],
        }
    }

    fn plain_client() -> ClientHello {
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        ch.hello.mode = crate::config::Mode::exact(4000, 2040, 90_000);
        ch.hello.name = Some("Mac".into());
        ch.hello.video_codecs = crate::quic::CODEC_HEVC | crate::quic::CODEC_PYROWAVE;
        ch.client_label = Some("macos 1.0.0".into());
        ch.features = FeatureSet::default()
            .with(FEATURE_STREAM_CONFIG)
            .with(FEATURE_HDR_ASK);
        ch.display_mm = Some((120, 60));
        ch.platform = Some("macos".into());
        ch
    }

    fn plain_server() -> ServerHello {
        let sid = Fields::new().bytes(1, &[5; 16]).into_body();
        let mut sh = ServerHello::from_body(&sid).unwrap();
        sh.welcome.mode = crate::config::Mode::exact(4000, 2040, 90_000);
        sh.clock_origin_ns = 1_700_000_000_000_000_000;
        sh.features = FeatureSet::default().with(FEATURE_STREAM_CONFIG);
        sh.profile = Some("p1".into());
        sh.picture = Some((4000, 2040));
        sh
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// A hello with no VR fields encodes to exactly these bytes.
    #[test]
    fn hellos_without_vr_are_unchanged() {
        assert_eq!(
            hex(&plain_client().encode_v2()),
            "01405d030ca00f0000f80700005a00000004010005010006040000000007034d616309060000000001\
             800a01020b010a0c01000e0200000f0480bb0000100110110100120100130b6d61636f7320312e30\
             2e30220478003c0023056d61636f73"
        );
        assert_eq!(
            hex(&plain_server().encode_v2()),
            "024094011005050505050505050505050505050505020800002a36fe9c971704050000000001050ca0\
             0f0000f80700005a00000006010107010008020000090200000a04000000000b01000c01000d040000\
             00000e01080f0401010101100101110102120102130200001404ff0100001504000000001601001704\
             80bb0000180110190200001a01001b0270311d08a00f0000f8070000"
        );
    }

    /// The VR fields ride last, as tags 41 and 33: what comes before is the hello without them,
    /// so a reader that skips an unknown tag reads the same hello it read before.
    #[test]
    fn vr_fields_ride_last_and_round_trip() {
        let mut plain = plain_client();
        plain.features = plain.features.with(FEATURE_VR);
        let vr = ClientHello {
            vr: Some(headset()),
            ..plain.clone()
        };
        let (a, b) = (plain.fields().into_body(), vr.fields().into_body());
        assert_eq!(b[..a.len()], a[..]);
        assert_eq!(
            b[a.len()..a.len() + 2],
            [41, 0x40],
            "tag 41, a two-byte length"
        );
        assert_eq!(ClientHello::from_body(&b).unwrap(), vr);

        let mut sh = plain_server();
        sh.features = sh.features.with(FEATURE_VR);
        let answered = ServerHello {
            vr: Some(VrAnswer {
                eye_render: (2496, 2528),
            }),
            ..sh.clone()
        };
        let body = answered.fields().into_body();
        let tail = [33, 10, 1, 8, 0xC0, 9, 0, 0, 0xE0, 9, 0, 0];
        assert_eq!(body, [&sh.fields().into_body()[..], &tail].concat());
        assert_eq!(ServerHello::from_body(&body).unwrap(), answered);
    }

    /// A reader that knows no VR reads a VR hello as the same hello without it: the skip rule.
    #[test]
    fn a_reader_without_vr_skips_it() {
        let skip = |body: &[u8], tag: u64| {
            let mut out = Fields::new();
            let mut r = FieldReader::new(body);
            while let Some((t, v)) = r.next_field().unwrap() {
                if t != tag {
                    out = out.bytes(t, v);
                }
            }
            out.into_body()
        };
        let vr = ClientHello {
            vr: Some(headset()),
            ..plain_client()
        };
        let body = vr.fields().into_body();
        let old = ClientHello::from_body(&skip(&body, 41)).unwrap();
        assert_eq!(old, plain_client());
        let sh = ServerHello {
            vr: Some(VrAnswer {
                eye_render: (2000, 2040),
            }),
            ..plain_server()
        };
        let old = ServerHello::from_body(&skip(&sh.fields().into_body(), 33)).unwrap();
        assert_eq!(old, plain_server());
    }

    /// A description or answer that does not read is none, never a failed handshake.
    #[test]
    fn a_bad_description_is_no_vr() {
        let read = |v: Vec<u8>| {
            let body = Fields::new().bytes(41, &v).into_body();
            ClientHello::from_body(&body).unwrap().vr
        };
        let good = headset().fields().into_body();
        assert_eq!(read(good.clone()), Some(headset()));
        assert_eq!(read(good[..good.len() - 1].to_vec()), None, "torn");
        let mut nan = headset();
        nan.projection[1][2] = f32::NAN;
        assert_eq!(read(nan.fields().into_body()), None);
        let no_offsets = Fields::new().bytes(1, &[0; 32]).into_body();
        assert_eq!(read(no_offsets), None);
        // Absent peak reads 1; zero rates and rates past the bound are dropped.
        let bare = Fields::new().bytes(1, &[0; 32]).bytes(2, &[0; 24]);
        let rates: Vec<u8> = (0..12u32).flat_map(|r| (r * 1000).to_le_bytes()).collect();
        let v = read(bare.bytes(3, &rates).into_body()).unwrap();
        assert_eq!(v.peak_over_sdr_white, 1.0);
        assert_eq!(v.refresh_mhz, (1..=8).map(|r| r * 1000).collect::<Vec<_>>());
        assert!(!v.gaze);
        assert_eq!(v.strongest_shape, FLAT);

        let answer = |v: &[u8]| {
            let body = Fields::new().bytes(1, &[0; 16]).bytes(33, v).into_body();
            ServerHello::from_body(&body).unwrap().vr
        };
        let size = |w: u32, h: u32| {
            let s = [w.to_le_bytes(), h.to_le_bytes()].concat();
            Fields::new().bytes(1, &s).into_body()
        };
        assert_eq!(
            answer(&size(2000, 2040)).map(|a| a.eye_render),
            Some((2000, 2040))
        );
        assert_eq!(answer(&size(0, 2040)), None);
        assert_eq!(answer(&size(16_385, 2040)), None);
        assert_eq!(answer(&[]), None);
        // The rule a host builds with is the one a client reads with.
        for (w, h) in [(0, 2040), (2000, 0), (16_385, 2040), (1, 16_384)] {
            let built = VrAnswer::new(w, h);
            assert_eq!(answer(&size(w, h)), built, "{w}×{h}");
        }

        let torn_rates = Fields::new().bytes(1, &[0; 32]).bytes(2, &[0; 24]);
        assert_eq!(read(torn_rates.bytes(3, &[0; 7]).into_body()), None);
    }

    /// VR runs only when both ends set the bit. A host that does not offer it answers with
    /// the intersection, which lacks it: no trailer, no state.
    #[test]
    fn vr_is_in_force_only_when_both_ends_set_it() {
        let answer = Some(VrAnswer {
            eye_render: (2000, 2040),
        });
        let client = FeatureSet::default().with(FEATURE_VR);
        for (host, on) in [
            (FeatureSet::default(), false),
            (FeatureSet::default().with(FEATURE_VR), true),
        ] {
            let sh = ServerHello {
                features: client.intersect(host),
                vr: answer,
                ..plain_server()
            };
            assert_eq!(in_force(&sh).is_some(), on);
        }
        let host_alone = ServerHello {
            features: FeatureSet::default().intersect(FeatureSet::default().with(FEATURE_VR)),
            vr: answer,
            ..plain_server()
        };
        assert_eq!(in_force(&host_alone), None);
        let no_answer = ServerHello {
            features: client,
            ..plain_server()
        };
        assert_eq!(in_force(&no_answer), None);
    }

    proptest! {
        /// Hostile bytes never panic a VR decoder, and what decodes encodes back the same.
        #[test]
        fn vr_decoders_survive_any_bytes(b in proptest::collection::vec(any::<u8>(), 0..400)) {
            for tag in [STATE_MAGIC, OUTPUT_MAGIC] {
                let d = [&[tag][..], &b].concat();
                if let Some((seq, s)) = State::decode(&d) {
                    prop_assert_eq!(State::decode(&s.encode(seq)), Some((seq, s)));
                }
                if let Some((seq, o)) = Output::decode(&d) {
                    prop_assert_eq!(Output::decode(&o.encode(seq)), Some((seq, o)));
                }
            }
            let (body, t) = split_trailer(&b);
            prop_assert_eq!(body.len(), b.len().saturating_sub(if b.len() >= TRAILER_LEN { TRAILER_LEN } else { 0 }));
            if let Some(t) = t {
                prop_assert_eq!(FrameTrailer::decode(&t.encode()), Some(t));
            }
            if let Some(h) = VrHeadset::from_value(&b) {
                prop_assert_eq!(VrHeadset::from_value(&h.fields().into_body()), Some(h));
            }
            let _ = VrAnswer::from_value(&b);
        }
    }
}
