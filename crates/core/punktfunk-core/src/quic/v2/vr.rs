//! What a VR session adds to the wire: the headset description in the hellos, the pose
//! datagram, the frame trailer and the haptic pulse. Everything here is in force only when
//! both ends set [`FEATURE_VR`](super::registry::FEATURE_VR).
//!
//! Space is OpenVR's tracking space, so the host's driver passes values through: metres,
//! right-handed, +x right, +y up, −z forward. A quaternion is `[w, x, y, z]`, OpenVR's
//! `HmdQuaternion_t` order. Velocities are m/s and rad/s, angular velocity as axis × angle.
//! Integers and floats are little-endian; a float that is not finite refuses what holds it.
//!
//! Each datagram keeps a fixed layout behind its tag byte, as its neighbours in
//! `quic/datagram.rs` do: a reader takes the prefix it knows and ignores the rest. A body's
//! size never changes; something new takes a new presence bit and rides after the last body.
//! The layouts are pinned byte by byte in this module's tests.

use super::field::*;

/// Client → host pose datagram, under [`DGRAM_POSE`](super::registry::DGRAM_POSE).
pub const POSE_MAGIC: u8 = 0xD6;
/// Host → client haptic pulse, under [`DGRAM_RUMBLE`](super::registry::DGRAM_RUMBLE).
pub const HAPTIC_PULSE_MAGIC: u8 = 0xD7;

/// A position or direction: x, y, z.
pub type Vec3 = [f32; 3];
/// An orientation: w, x, y, z.
pub type Quat = [f32; 4];

fn finite(v: &[f32]) -> bool {
    v.iter().all(|x| x.is_finite())
}

/// Reads little-endian values off the front of a slice the caller sized first.
struct Take<'a>(&'a [u8]);

impl Take<'_> {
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
    fn put(&self, b: &mut Vec<u8>) {
        put_f32s(b, &self.position);
        put_f32s(b, &self.orientation);
        put_f32s(b, &self.linear_velocity);
        put_f32s(b, &self.angular_velocity);
        b.push(self.tracking as u8);
    }

    fn take(t: &mut Take) -> Option<BodyPose> {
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

/// [`Controller::buttons`] and [`Controller::touches`] bits. A touch bit is a finger resting on
/// the control the same bit presses. `A` is the lower face button, `B` the upper one.
pub mod button {
    pub const TRIGGER: u32 = 1 << 0;
    pub const GRIP: u32 = 1 << 1;
    pub const STICK: u32 = 1 << 2;
    pub const SYSTEM: u32 = 1 << 3;
    pub const MENU: u32 = 1 << 4;
    pub const A: u32 = 1 << 5;
    pub const B: u32 = 1 << 6;
}

/// One hand's controller: its pose and every input. 87 bytes on the wire.
///
/// The pose is the OpenXR grip pose (`/input/grip/pose`) in this module's tracking space:
/// - `position`: the grip's origin, metres, at the centre of the palm closed around the handle.
/// - `orientation`: turns the grip's axes into tracking axes. The grip's +x is normal to the palm,
///   leaving the left palm and entering the right one: to the right, with the thumbs up. Its −z
///   runs through the closed hand from the little finger to the thumb. Its +y completes the
///   right-handed frame: towards the player, with the thumbs up.
/// - `linear_velocity`: that origin's, m/s along tracking axes.
/// - `angular_velocity`: rad/s as axis × rate about tracking axes, not the grip's own.
///
/// A PS VR2 Sense points along the −z of `orientation × Rx(−60°)`: this pose turned 60° down
/// about its own +x.
///
/// With [`Tracking::RotationOnly`] the orientation and its rate are measured, their heading is
/// set by the client, and the position is assumed beside the head, its velocity 0. With
/// [`Tracking::Lost`] the pose says nothing and the inputs hold. A controller that is off or has
/// stopped reporting is absent from the datagram.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Controller {
    pub pose: BodyPose,
    /// [`button`] bits held down.
    pub buttons: u32,
    /// [`button`] bits a finger rests on.
    pub touches: u32,
    /// −1..1, x right, y away from the player.
    pub stick: [f32; 2],
    /// 0..1.
    pub trigger: f32,
    /// 0..1; a grip that is only a button reads 0 or 1.
    pub grip: f32,
    /// How near the finger is to the trigger and the hand to the grip, 0..1.
    pub trigger_proximity: f32,
    pub grip_proximity: f32,
    /// Charge in percent; `None` unknown. Rides as `0xFF`; above 100 reads as 100.
    pub battery: Option<u8>,
    pub charging: bool,
}

const CONTROLLER_LEN: usize = BODY_LEN + 4 + 4 + 6 * 4 + 1 + 1;
const BATTERY_UNKNOWN: u8 = 0xFF;

impl Controller {
    fn put(&self, b: &mut Vec<u8>) {
        self.pose.put(b);
        b.extend_from_slice(&self.buttons.to_le_bytes());
        b.extend_from_slice(&self.touches.to_le_bytes());
        put_f32s(b, &self.stick);
        let a = [
            self.trigger,
            self.grip,
            self.trigger_proximity,
            self.grip_proximity,
        ];
        put_f32s(b, &a);
        b.push(self.battery.map_or(BATTERY_UNKNOWN, |p| p.min(100)));
        b.push(u8::from(self.charging));
    }

    fn take(t: &mut Take) -> Option<Controller> {
        let pose = BodyPose::take(t);
        let (buttons, touches) = (t.u32(), t.u32());
        let stick = t.f32s::<2>();
        let a = t.f32s::<4>();
        let battery = match t.u8() {
            BATTERY_UNKNOWN => None,
            p => Some(p.min(100)),
        };
        let charging = t.u8() & 1 != 0;
        (finite(&stick) && finite(&a)).then_some(())?;
        Some(Controller {
            pose: pose?,
            buttons,
            touches,
            stick,
            trigger: a[0],
            grip: a[1],
            trigger_proximity: a[2],
            grip_proximity: a[3],
            battery,
            charging,
        })
    }
}

/// One eye: its gaze as a unit vector in head space, and how open it is, 0 closed to 1 open.
/// Each is `None` while the tracker has no valid reading.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Eye {
    pub gaze: Option<Vec3>,
    pub openness: Option<f32>,
}

/// Both eyes, left first. 33 bytes on the wire: a validity byte (bit 0 and 1 the left and right
/// gaze, bit 2 and 3 their openness), both gazes, both openness values. An invalid value rides
/// as zeros and is not read.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Eyes(pub [Eye; 2]);

const EYES_LEN: usize = 1 + 2 * 12 + 2 * 4;

impl Eyes {
    fn put(&self, b: &mut Vec<u8>) {
        let [l, r] = self.0;
        let bit = |on: bool, n: u8| u8::from(on) << n;
        b.push(
            bit(l.gaze.is_some(), 0)
                | bit(r.gaze.is_some(), 1)
                | bit(l.openness.is_some(), 2)
                | bit(r.openness.is_some(), 3),
        );
        for e in self.0 {
            put_f32s(b, &e.gaze.unwrap_or_default());
        }
        for e in self.0 {
            put_f32s(b, &[e.openness.unwrap_or_default()]);
        }
    }

    fn take(t: &mut Take) -> Option<Eyes> {
        let valid = t.u8();
        let gaze = [t.f32s::<3>(), t.f32s::<3>()];
        let open = [t.f32(), t.f32()];
        let mut eyes = Eyes::default();
        for i in 0..2 {
            if valid & (1 << i) != 0 {
                finite(&gaze[i]).then_some(())?;
                eyes.0[i].gaze = Some(gaze[i]);
            }
            if valid & (1 << (i + 2)) != 0 {
                open[i].is_finite().then_some(())?;
                eyes.0[i].openness = Some(open[i]);
            }
        }
        Some(eyes)
    }
}

/// One pose datagram: the newest of everything the client tracks, sampled at one instant.
/// The client sends each sample once and never queues one; the host takes a datagram only
/// if its `seq` is newer than the last it took ([`PoseGate`]).
///
/// ```text
/// 0      u8   0xD6
/// 1..5   u32  seq, +1 a datagram, wrapping
/// 5..13  u64  sample_ns: the instant the pose describes, on the session clock in a video
///             pts's form; it may lead now by the client's prediction
/// 13..17 u32  photon_latency_us: frame shown to light leaving the panel; 0 not measured
/// 17..21 f32  lens_distance_m: the distance between the lens centres; 0 not measured
/// 21     u8   bodies present: bit 0 head, 1 left, 2 right, 3 eyes
/// 22..        each present body in that order: 53, 87, 87 and 33 bytes
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose {
    pub seq: u32,
    pub sample_ns: u64,
    pub photon_latency_us: u32,
    pub lens_distance_m: f32,
    pub head: Option<BodyPose>,
    pub left: Option<Controller>,
    pub right: Option<Controller>,
    pub eyes: Option<Eyes>,
}

const POSE_HEADER_LEN: usize = 22;
/// The longest pose datagram payload, every body present.
pub const POSE_MAX_LEN: usize = POSE_HEADER_LEN + BODY_LEN + 2 * CONTROLLER_LEN + EYES_LEN;

impl Pose {
    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(POSE_MAX_LEN);
        b.push(POSE_MAGIC);
        b.extend_from_slice(&self.seq.to_le_bytes());
        b.extend_from_slice(&self.sample_ns.to_le_bytes());
        b.extend_from_slice(&self.photon_latency_us.to_le_bytes());
        b.extend_from_slice(&self.lens_distance_m.to_le_bytes());
        let present = [
            self.head.is_some(),
            self.left.is_some(),
            self.right.is_some(),
            self.eyes.is_some(),
        ];
        b.push((0..4).fold(0, |m, i| m | u8::from(present[i]) << i));
        if let Some(h) = &self.head {
            h.put(&mut b);
        }
        for c in [&self.left, &self.right].into_iter().flatten() {
            c.put(&mut b);
        }
        if let Some(e) = &self.eyes {
            e.put(&mut b);
        }
        b
    }

    /// `None` for another tag, a datagram shorter than its bodies, or a float that is not
    /// finite. A presence bit this build does not know, and bytes after the last body, are
    /// skipped.
    pub fn decode(b: &[u8]) -> Option<Pose> {
        if b.len() < POSE_HEADER_LEN || b[0] != POSE_MAGIC {
            return None;
        }
        let mut t = Take(&b[1..]);
        let (seq, sample_ns, photon_latency_us) = (t.u32(), t.u64(), t.u32());
        let lens_distance_m = Some(t.f32()).filter(|f| f.is_finite())?;
        let present = t.u8();
        let has = |bit: u8| present & (1 << bit) != 0;
        let need = [BODY_LEN, CONTROLLER_LEN, CONTROLLER_LEN, EYES_LEN];
        let len: usize = (0..4).filter(|&i| has(i)).map(|i| need[i as usize]).sum();
        if t.0.len() < len {
            return None;
        }
        let head = has(0).then(|| BodyPose::take(&mut t));
        let left = has(1).then(|| Controller::take(&mut t));
        let right = has(2).then(|| Controller::take(&mut t));
        let eyes = has(3).then(|| Eyes::take(&mut t));
        // A body that is present but does not read refuses the datagram.
        Some(Pose {
            seq,
            sample_ns,
            photon_latency_us,
            lens_distance_m,
            head: head.map_or(Some(None), |h| h.map(Some))?,
            left: left.map_or(Some(None), |c| c.map(Some))?,
            right: right.map_or(Some(None), |c| c.map(Some))?,
            eyes: eyes.map_or(Some(None), |e| e.map(Some))?,
        })
    }
}

/// The host's newest-wins rule for poses: a `seq` at or behind the last one taken, within half
/// the `u32` range, is late and dropped.
#[derive(Clone, Copy, Debug, Default)]
pub struct PoseGate {
    last: Option<u32>,
}

impl PoseGate {
    /// Whether to take the pose numbered `seq`; taking it makes it the last.
    pub fn take(&mut self, seq: u32) -> bool {
        let newer = self
            .last
            .is_none_or(|last| seq != last && seq.wrapping_sub(last) <= u32::MAX / 2);
        if newer {
            self.last = Some(seq);
        }
        newer
    }
}

/// A hand, in a haptic pulse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hand {
    Left = 0,
    Right = 1,
}

/// The longest pulse a client plays, seconds. A longer one is cut to it.
pub const PULSE_MAX_S: f32 = 5.0;
/// The highest pulse frequency a client plays, Hz: the top of what skin feels as vibration. A
/// higher one is cut to it.
pub const PULSE_MAX_HZ: f32 = 1000.0;

/// One vibration on one controller, as OpenVR's `VREvent_HapticVibration_t` asks for it. 14
/// bytes: `0xD7`, the hand, then frequency (Hz), amplitude (0..1) and duration (s) as `f32`.
/// A duration of 0 is the shortest pulse the controller plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HapticPulse {
    pub hand: Hand,
    pub frequency_hz: f32,
    pub amplitude: f32,
    pub duration_s: f32,
}

const PULSE_LEN: usize = 14;

impl HapticPulse {
    pub fn encode(&self) -> [u8; PULSE_LEN] {
        let mut b = Vec::with_capacity(PULSE_LEN);
        b.extend_from_slice(&[HAPTIC_PULSE_MAGIC, self.hand as u8]);
        put_f32s(
            &mut b,
            &[self.frequency_hz, self.amplitude, self.duration_s],
        );
        b.try_into().expect("fixed layout")
    }

    /// `None` for another tag, a short datagram, an unknown hand or a value that is not
    /// finite. A negative value reads as 0, amplitude past 1 as 1, frequency past
    /// [`PULSE_MAX_HZ`] and duration past [`PULSE_MAX_S`] as those.
    pub fn decode(b: &[u8]) -> Option<HapticPulse> {
        if b.len() < PULSE_LEN || b[0] != HAPTIC_PULSE_MAGIC {
            return None;
        }
        let hand = match b[1] {
            0 => Hand::Left,
            1 => Hand::Right,
            _ => return None,
        };
        let [f, a, d] = Take(&b[2..]).f32s::<3>();
        finite(&[f, a, d]).then_some(())?;
        Some(HapticPulse {
            hand,
            frequency_hz: f.clamp(0.0, PULSE_MAX_HZ),
            amplitude: a.clamp(0.0, 1.0),
            duration_s: d.clamp(0.0, PULSE_MAX_S),
        })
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
    /// BT.2020 with the PQ curve.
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
///                                 37..55  reserved, written zero
/// 55      u8    version           56..60  "PFVR"        60..64  u32 CRC-32 of bytes 0..60
/// ```
///
/// The footer's place and the 64 bytes hold for every version, so a reader finds the version
/// at nine bytes from the unit's end. Version 1 ignores the reserved bytes on read, so a later
/// host may fill them without a new version.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameTrailer {
    pub position: Vec3,
    pub orientation: Quat,
    pub predicted_ns: u64,
    pub range: DynamicRange,
}

impl FrameTrailer {
    pub fn encode(&self) -> [u8; TRAILER_LEN] {
        let mut b = Vec::with_capacity(TRAILER_LEN);
        put_f32s(&mut b, &self.position);
        put_f32s(&mut b, &self.orientation);
        b.extend_from_slice(&self.predicted_ns.to_le_bytes());
        b.push(self.range as u8);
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
/// | 4 | f32: the panel's peak over SDR white; absent reads 1 |
/// | 5 | u8: bit 0 gaze, bit 1 left controller, bit 2 right controller |
///
/// The panel's size and current rate are `Hello::mode`, both eyes side by side. An eye's x
/// offset is half the lens distance at start; a pose's `lens_distance_m` moves it later.
#[derive(Clone, Debug, PartialEq)]
pub struct VrHeadset {
    /// Left, right, top, bottom, per eye.
    pub projection: [[f32; 4]; 2],
    pub eye_offset: [Vec3; 2],
    pub refresh_mhz: Vec<u32>,
    pub peak_over_sdr_white: f32,
    pub gaze: bool,
    /// Left, right.
    pub controllers: [bool; 2],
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
        let devices = u8::from(self.gaze)
            | u8::from(self.controllers[0]) << 1
            | u8::from(self.controllers[1]) << 2;
        Fields::new()
            .bytes(1, &proj)
            .bytes(2, &eyes)
            .when(!rates.is_empty(), |f| f.bytes(3, &rates))
            .bytes(4, &self.peak_over_sdr_white.to_le_bytes())
            .u8(5, devices)
    }

    /// `None` when the projection or the offsets are missing, a field is torn (rates included:
    /// a length that is not a multiple of 4), or a float is not finite. A client without a
    /// usable description gets no VR, never a failed handshake.
    pub(super) fn from_value(v: &[u8]) -> Option<VrHeadset> {
        let (mut proj, mut eyes, mut rates) = (None, None, Vec::new());
        let (mut peak, mut devices) = (1.0f32, 0u8);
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
            controllers: [devices & 2 != 0, devices & 4 != 0],
        })
    }
}

/// The host's answer to a [`VrHeadset`]: `ServerHello` tag 33, nested fields, tag 1 the size
/// SteamVR renders each eye at (`width u32 ‖ height u32`). The refresh rate the host took is
/// `Welcome::mode`'s, the video stream's own; it is not repeated here.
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

    /// The size SteamVR renders each eye at: width, height.
    pub fn eye_render(&self) -> (u32, u32) {
        self.eye_render
    }

    pub(super) fn fields(&self) -> Fields {
        let (w, h) = self.eye_render;
        Fields::new().bytes(1, &[w.to_le_bytes(), h.to_le_bytes()].concat())
    }

    /// `None` without a render size, with a torn one, or with one [`VrAnswer::new`] refuses.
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
/// trailer, and the client splits none and sends no pose.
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
            tracking: Tracking::Tracked,
        }
    }

    fn controller(seed: f32) -> Controller {
        Controller {
            pose: BodyPose {
                tracking: Tracking::RotationOnly,
                ..body(seed)
            },
            buttons: button::TRIGGER | button::A,
            touches: button::TRIGGER | button::STICK,
            stick: [-0.5, 1.0],
            trigger: 0.75,
            grip: 1.0,
            trigger_proximity: 0.9,
            grip_proximity: 0.25,
            battery: Some(65),
            charging: true,
        }
    }

    fn eyes() -> Eyes {
        Eyes([
            Eye {
                gaze: Some([-0.205, 0.138, -0.969]),
                openness: Some(0.8),
            },
            Eye {
                gaze: None,
                openness: Some(0.0),
            },
        ])
    }

    fn full() -> Pose {
        Pose {
            seq: 0xFFFF_FFFE,
            sample_ns: 1_700_000_000_123_456_000,
            photon_latency_us: 18_500,
            lens_distance_m: 0.0635,
            head: Some(body(0.5)),
            left: Some(controller(-0.2)),
            right: Some(controller(0.2)),
            eyes: Some(eyes()),
        }
    }

    /// Every set of bodies, each absent or present, reads back as sent.
    #[test]
    fn every_set_of_bodies_round_trips() {
        for mask in 0u8..16 {
            let on = |bit: u8| mask & (1 << bit) != 0;
            let f = full();
            let p = Pose {
                head: f.head.filter(|_| on(0)),
                left: f.left.filter(|_| on(1)),
                right: f.right.filter(|_| on(2)),
                eyes: f.eyes.filter(|_| on(3)),
                ..f
            };
            let b = p.encode();
            assert_eq!(b[21], mask);
            let sizes = [BODY_LEN, CONTROLLER_LEN, CONTROLLER_LEN, EYES_LEN];
            let len: usize = (0..4).filter(|&i| on(i)).map(|i| sizes[i as usize]).sum();
            assert_eq!(b.len(), POSE_HEADER_LEN + len, "mask {mask:04b}");
            assert_eq!(Pose::decode(&b), Some(p), "mask {mask:04b}");
            for n in 0..b.len() {
                assert_eq!(Pose::decode(&b[..n]), None, "mask {mask:04b}, {n} bytes");
            }
        }
    }

    /// The bytes on the wire are pinned: a change here is a wire change.
    #[test]
    fn the_pose_layout_is_pinned() {
        let p = Pose {
            seq: 7,
            sample_ns: 0x0102_0304_0506_0708,
            photon_latency_us: 20_000,
            lens_distance_m: 0.5,
            head: Some(BodyPose {
                position: [1.0, 0.0, 0.0],
                orientation: [1.0, 0.0, 0.0, 0.0],
                tracking: Tracking::OutOfRange,
                ..BodyPose::default()
            }),
            ..Pose::default()
        };
        let b = p.encode();
        assert_eq!(
            b[..22],
            [0xD6, 7, 0, 0, 0, 8, 7, 6, 5, 4, 3, 2, 1, 0x20, 0x4E, 0, 0, 0, 0, 0, 0x3F, 1]
        );
        assert_eq!(b[22..26], 1.0f32.to_le_bytes(), "position x");
        assert_eq!(b[34..38], 1.0f32.to_le_bytes(), "orientation w");
        assert_eq!(b[22 + 52], 3, "tracking");
        assert_eq!(b.len(), 22 + 53);
        let c = Pose {
            head: None,
            left: Some(controller(0.0)),
            ..p
        }
        .encode();
        let at = 22 + BODY_LEN;
        assert_eq!(
            c[at..at + 8],
            [0x21, 0, 0, 0, 0x05, 0, 0, 0],
            "buttons, touches"
        );
        assert_eq!(c[at + 32..at + 34], [65, 1], "battery, charging");
    }

    /// The largest pose fits the smallest datagram a session can send. RFC 9000 §14 guarantees
    /// a 1200-byte UDP payload; quinn-proto's `Datagrams::max_size` takes off a short header
    /// with the longest connection id (1 + 20), a 4-byte packet number, the 16-byte AEAD tag
    /// and its 9-byte DATAGRAM frame bound. The kind varint takes one more.
    #[test]
    fn the_largest_pose_fits_the_smallest_datagram() {
        const SMALLEST_DATAGRAM: usize = 1200 - (1 + 20 + 4 + 16) - 9;
        let wire = super::super::dgram::wrap(&full().encode()).unwrap();
        assert_eq!(full().encode().len(), POSE_MAX_LEN);
        assert_eq!(POSE_MAX_LEN, 282);
        assert!(wire.len() <= SMALLEST_DATAGRAM, "{} bytes", wire.len());
    }

    /// A newer reader's body rides after the known ones; this build skips its bit and bytes.
    /// A float that is not finite, or a present body cut short, refuses the datagram.
    #[test]
    fn unknown_bodies_are_skipped_and_bad_floats_refused() {
        let p = Pose {
            eyes: None,
            ..full()
        };
        let mut b = p.encode();
        b[21] |= 0x30;
        b.extend_from_slice(&[0xAA; 40]);
        assert_eq!(Pose::decode(&b), Some(p));

        let mut nan = p.encode();
        nan[22..26].copy_from_slice(&f32::NAN.to_le_bytes());
        assert_eq!(Pose::decode(&nan), None);
        let mut inf = p.encode();
        inf[17..21].copy_from_slice(&f32::INFINITY.to_le_bytes());
        assert_eq!(Pose::decode(&inf), None);
        let mut tag = p.encode();
        tag[0] = HAPTIC_PULSE_MAGIC;
        assert_eq!(Pose::decode(&tag), None);
        // An unknown tracking byte reads as lost, a battery past 100 as 100.
        let mut odd = Pose {
            head: None,
            right: None,
            ..p
        }
        .encode();
        odd[22 + 52] = 9;
        odd[22 + 85] = 140;
        let read = Pose::decode(&odd).unwrap().left.unwrap();
        assert_eq!(
            (read.pose.tracking, read.battery),
            (Tracking::Lost, Some(100))
        );
        // An invalid gaze's bytes are not read, even when they are not a number.
        let mut e = Pose {
            eyes: Some(eyes()),
            ..Pose::default()
        }
        .encode();
        let right_gaze = 22 + 1 + 12;
        e[right_gaze..right_gaze + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert_eq!(Pose::decode(&e).unwrap().eyes, Some(eyes()));
    }

    #[test]
    fn the_newest_pose_wins() {
        let mut g = PoseGate::default();
        assert!(g.take(u32::MAX - 1));
        assert!(!g.take(u32::MAX - 1), "a repeat");
        assert!(g.take(2), "across the wrap");
        assert!(!g.take(u32::MAX), "older, across the wrap");
        assert!(!g.take(1));
        assert!(g.take(10));
    }

    #[test]
    fn a_haptic_pulse_round_trips_and_its_bytes_are_pinned() {
        let p = HapticPulse {
            hand: Hand::Right,
            frequency_hz: 160.0,
            amplitude: 0.5,
            duration_s: 0.25,
        };
        let b = p.encode();
        assert_eq!(b[..2], [0xD7, 1]);
        assert_eq!(b[2..6], 160.0f32.to_le_bytes());
        assert_eq!(b[6..10], 0.5f32.to_le_bytes());
        assert_eq!(b[10..14], 0.25f32.to_le_bytes());
        assert_eq!(HapticPulse::decode(&b), Some(p));
        let mut longer = b.to_vec();
        longer.push(9);
        assert_eq!(
            HapticPulse::decode(&longer),
            Some(p),
            "a longer one keeps its prefix"
        );
        for n in 0..b.len() {
            assert_eq!(HapticPulse::decode(&b[..n]), None);
        }
        let mut hand = b;
        hand[1] = 2;
        assert_eq!(HapticPulse::decode(&hand), None);
        let shrill = HapticPulse {
            frequency_hz: f32::MAX,
            ..p
        };
        let read = HapticPulse::decode(&shrill.encode()).unwrap();
        assert_eq!(read.frequency_hz, PULSE_MAX_HZ);
        let loud = HapticPulse {
            frequency_hz: -3.0,
            amplitude: 4.0,
            duration_s: 60.0,
            ..p
        };
        let read = HapticPulse::decode(&loud.encode()).unwrap();
        assert_eq!(
            (read.frequency_hz, read.amplitude, read.duration_s),
            (0.0, 1.0, PULSE_MAX_S)
        );
        let nan = HapticPulse {
            amplitude: f32::NAN,
            ..p
        };
        assert_eq!(HapticPulse::decode(&nan.encode()), None);
    }

    /// A pose rides under its own kind and reaches no client; a pulse rides with rumble.
    #[test]
    fn poses_and_pulses_ride_their_kinds() {
        use super::super::dgram::{client_payload, decode, wrap, Dgram};
        let pose = full().encode();
        let w = wrap(&pose).unwrap();
        assert_eq!(get_varint(&w).unwrap().0, DGRAM_POSE);
        assert_eq!(decode(&w), Some(Dgram::Pose(&pose)));
        assert_eq!(client_payload(&w), None);
        let pulse = HapticPulse {
            hand: Hand::Left,
            frequency_hz: 1.0,
            amplitude: 1.0,
            duration_s: 0.0,
        }
        .encode();
        let w = wrap(&pulse).unwrap();
        assert_eq!(get_varint(&w).unwrap().0, DGRAM_RUMBLE);
        assert_eq!(client_payload(&w), Some(&pulse[..]));
        // A pose under another kind is dropped.
        assert_eq!(
            decode(&super::super::dgram::encode(DGRAM_INPUT_STATE, &pose)),
            None
        );
    }

    fn trailer() -> FrameTrailer {
        FrameTrailer {
            position: [0.1, 1.62, -0.03],
            orientation: [0.99, 0.01, -0.12, 0.0],
            predicted_ns: 1_700_000_000_500_000_000,
            range: DynamicRange::Pq,
        }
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
        let mut newer = trailer().encode();
        newer[FOOTER] = 2;
        let crc = crc32fast::hash(&newer[..60]).to_le_bytes();
        newer[60..].copy_from_slice(&crc);
        let unit = [body, &newer[..]].concat();
        assert_eq!(split_trailer(&unit), (body, None));
        // A unit shorter than a trailer comes back whole.
        assert_eq!(split_trailer(&sent[..63]), (&sent[..63], None));
        assert_eq!(split_trailer(&sent[3000..]), (&[][..], Some(trailer())));
    }

    /// Version 1 reads past bytes 37..55: a trailer that fills them, with a CRC over them,
    /// gives the same pose, and that pose encodes to the zero-filled form and back.
    #[test]
    fn a_trailer_with_filled_reserved_bytes_reads_the_same() {
        let mut filled = trailer().encode();
        filled[37..FOOTER].fill(0xA5);
        let crc = crc32fast::hash(&filled[..60]).to_le_bytes();
        filled[60..].copy_from_slice(&crc);
        let read = FrameTrailer::decode(&filled).unwrap();
        assert_eq!(read, trailer());
        assert_eq!(FrameTrailer::decode(&read.encode()), Some(read));
    }

    fn headset() -> VrHeadset {
        VrHeadset {
            projection: [[-1.2, 0.9, -1.1, 1.0], [-0.9, 1.2, -1.1, 1.0]],
            eye_offset: [[-0.0315, 0.0, 0.0], [0.0315, 0.0, 0.0]],
            refresh_mhz: vec![90_000, 120_000],
            peak_over_sdr_white: 4.0,
            gaze: true,
            controllers: [true, true],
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
        assert_eq!((v.gaze, v.controllers), (false, [false, false]));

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
    /// the intersection, which lacks it: no trailer, no pose.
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
            if let Some(p) = Pose::decode(&b) {
                prop_assert_eq!(Pose::decode(&p.encode()), Some(p));
            }
            if let Some(p) = HapticPulse::decode(&b) {
                prop_assert_eq!(HapticPulse::decode(&p.encode()), Some(p));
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
