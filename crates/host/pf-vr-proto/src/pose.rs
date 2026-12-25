//! The pose sample the host writes and the driver reads in `RunFrame`, and the pose plane that
//! holds it: [`HEADER_WORDS`] words of header and sequence, then the sample, as 64-bit atomics.
//!
//! The pose plane is a seqlock with one writer, the host. A write makes the sequence odd, stores
//! the sample and makes it even again. A read copies the sample between two equal, even reads of
//! the sequence, so it never returns one sample's head beside another's hands. A writer that died
//! mid-write leaves the sequence odd: a read gives up after [`READ_TRIES`] and reports no pose.
//! Every access is a relaxed 64-bit atomic, which is sound on the driver's read-only mapping.

use bytemuck::{Pod, Zeroable};
use std::fmt;
use std::sync::atomic::{fence, AtomicU64, Ordering};

/// A pose older than this is tracking lost, not a head held still, and a controller whose last
/// report is older holds nothing down.
pub const STALE_NS: u64 = 500_000_000;

/// Whether something stamped `at_ns` is too old to act on, or was never stamped.
pub fn stale(at_ns: u64, now_ns: u64) -> bool {
    at_ns == 0 || now_ns.saturating_sub(at_ns) > STALE_NS
}

/// Whether a report stamped `at_ns` came after the one stamped `last_ns`, both of one controller or
/// both of the eyes. The client and the host read two clocks each for every state, so the stamp of
/// one report moves by tens of microseconds from state to state. Two reports of a controller come
/// 2.5 ms apart or more, two of the eyes about 8 ms.
pub fn newer(at_ns: u64, last_ns: u64) -> bool {
    at_ns.saturating_sub(last_ns) > 500_000
}

/// A position and an orientation in OpenVR's tracking space.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Pose {
    /// Metres.
    pub position: [f32; 3],
    /// A unit quaternion, `w, x, y, z`.
    pub orientation: [f32; 4],
}

impl Pose {
    pub const IDENTITY: Pose = Pose {
        position: [0.0; 3],
        orientation: [1.0, 0.0, 0.0, 0.0],
    };

    pub fn is_finite(&self) -> bool {
        self.position
            .iter()
            .chain(&self.orientation)
            .all(|v| v.is_finite())
    }
}

// Every field, number and bit below equals the client's VR state (`punktfunk-core`
// `quic::v2::vr`), so the host copies values across; a test of the host holds the two together.

/// [`BodyPose::tracking`].
pub mod tracking {
    /// Connected, no pose to trust.
    pub const LOST: u32 = 0;
    pub const TRACKED: u32 = 1;
    /// Orientation from the device's own sensors; position held.
    pub const ROTATION_ONLY: u32 = 2;
    /// Tracked, outside the space the tracker covers well.
    pub const OUT_OF_RANGE: u32 = 3;
}

/// Where one device is and how it moves, so SteamVR can predict it forward.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct BodyPose {
    /// Metres.
    pub position: [f32; 3],
    /// A unit quaternion, `w, x, y, z`.
    pub orientation: [f32; 4],
    /// Metres per second.
    pub linear_velocity: [f32; 3],
    /// Radians per second about each axis.
    pub angular_velocity: [f32; 3],
    /// A [`tracking`] value.
    pub tracking: u32,
}

/// Button numbers: the place of a button's count in [`Edges`], and its bit in
/// [`Controller::touched`]. 7 is free.
pub mod button {
    pub const TRIGGER: usize = 0;
    pub const GRIP: usize = 1;
    pub const STICK: usize = 2;
    pub const SYSTEM: usize = 3;
    pub const MENU: usize = 4;
    /// The lower face button.
    pub const LOWER: usize = 5;
    /// The upper face button.
    pub const UPPER: usize = 6;
}

/// [`Controller::model`]. An unknown number is some controller.
pub mod model {
    pub const PSVR2_SENSE: u16 = 1;
}

/// [`Controller::power`].
pub mod power {
    pub const CHARGING: u8 = 2;
}

/// [`Controller::charge`] when it is unknown.
pub const CHARGE_UNKNOWN: u8 = 0xFF;

/// How often each button was pressed or released in this session, by [`button`] number, wrapping
/// at 256. Odd is held, even is up. The driver does not link `punktfunk-core`, whose `Edges` this
/// equals.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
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

/// One hand's controller: what it is and every input. Where the hand is stands in
/// [`PoseSample::left_hand`] and [`PoseSample::right_hand`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Controller {
    /// A [`model`] number.
    pub model: u16,
    /// What it can play now, as bits: 0 pulses, 1 waveforms, 2 trigger effects.
    pub plays: u8,
    /// Percent, or [`CHARGE_UNKNOWN`].
    pub charge: u8,
    /// 0 unknown, 1 on battery, [`power::CHARGING`], 3 full on a charger, 4 a charging fault.
    pub power: u8,
    /// Bit n: a finger rests on [`button`] n.
    pub touched: u8,
    pub edges: Edges,
    /// Zero.
    pub reserved: [u8; 2],
    /// When the client received the controller's newest report, host `CLOCK_MONOTONIC` ns.
    pub reported_ns: u64,
    /// −1..1, x right, y away from the player.
    pub stick: [f32; 2],
    /// 0 released to 1 fully pulled.
    pub trigger: f32,
    /// 0..1; a grip without travel reads 0 or 1.
    pub grip: f32,
    /// 0 no finger near, 1 a finger on the trigger.
    pub trigger_near: f32,
    /// 0 no hand near, 1 a hand on the grip.
    pub grip_near: f32,
}

/// [`Eyes::valid`] bits: which values hold a reading.
pub mod eye_valid {
    pub const LEFT_GAZE: u32 = 1 << 0;
    pub const RIGHT_GAZE: u32 = 1 << 1;
    pub const LEFT_OPENNESS: u32 = 1 << 2;
    pub const RIGHT_OPENNESS: u32 = 1 << 3;
}

/// One eye.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Pod, Zeroable)]
pub struct Eye {
    /// Where the eye looks: a unit vector in head space.
    pub gaze: [f32; 3],
    /// 0 closed to 1 open.
    pub openness: f32,
}

/// Both eyes, left first.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Pod, Zeroable)]
pub struct Eyes {
    pub eyes: [Eye; 2],
    /// [`eye_valid`] bits. A value without its bit is not read.
    pub valid: u32,
    /// Zero.
    pub reserved: u32,
    /// When the client received the headset's reading, host `CLOCK_MONOTONIC` ns.
    pub measured_ns: u64,
}

/// Prints no value: where a person looks belongs in no log.
impl fmt::Debug for Eye {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Eye").finish_non_exhaustive()
    }
}

/// Prints which values hold a reading, and no value.
impl fmt::Debug for Eyes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let has = |bit: u32| self.valid & bit != 0;
        f.debug_struct("Eyes")
            .field("left_gaze", &has(eye_valid::LEFT_GAZE))
            .field("right_gaze", &has(eye_valid::RIGHT_GAZE))
            .field("left_openness", &has(eye_valid::LEFT_OPENNESS))
            .field("right_openness", &has(eye_valid::RIGHT_OPENNESS))
            .finish_non_exhaustive()
    }
}

/// [`PoseSample::present`] bits: what the client sent.
pub mod present {
    pub const HEAD: u32 = 1 << 0;
    pub const LEFT_HAND: u32 = 1 << 1;
    pub const RIGHT_HAND: u32 = 1 << 2;
    pub const EYES: u32 = 1 << 3;
    pub const LEFT_CONTROLLER: u32 = 1 << 4;
    pub const RIGHT_CONTROLLER: u32 = 1 << 5;
}

/// Everything the pose plane holds: the newest of each thing the client tracks. One without its
/// [`present`] bit is zero.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct PoseSample {
    /// The stamp of the poses, host `CLOCK_MONOTONIC` ns; 0 before the first.
    /// SteamVR carries the poses from it to the moment it predicts for. A client may stamp them
    /// earlier than the instant they describe, so that SteamVR carries them on to the moment the
    /// picture lights. It may lead now by the client's prediction.
    pub pose_ns: u64,
    /// From a frame shown to light leaving the panel; 0 not measured.
    pub photon_latency_us: u32,
    /// The distance between the lens centres; 0 not measured.
    pub lens_distance_m: f32,
    /// [`present`] bits.
    pub present: u32,
    /// Zero.
    pub reserved: u32,
    pub head: BodyPose,
    /// Each hand's OpenXR grip pose. Its origin, axes and units: `punktfunk-core`'s
    /// `quic::v2::vr::State::hands`.
    pub left_hand: BodyPose,
    pub right_hand: BodyPose,
    pub eyes: Eyes,
    pub left: Controller,
    pub right: Controller,
}

/// The sample's size in 64-bit words.
pub const SAMPLE_WORDS: usize = size_of::<PoseSample>() / 8;
/// `MAGIC | VERSION << 32`, the sample's size in bytes, then the sequence.
pub const HEADER_WORDS: usize = 3;
pub const PLANE_WORDS: usize = HEADER_WORDS + SAMPLE_WORDS;
/// The pose plane's memfd: one page.
pub const PLANE_BYTES: usize = 4096;
/// Tries before a read gives up. A write holds the sequence odd for well under a microsecond.
pub const READ_TRIES: usize = 64;

const SEQ: usize = 2;
const _: () = assert!(size_of::<PoseSample>() % 8 == 0 && PLANE_WORDS * 8 <= PLANE_BYTES);

/// The pose plane over its words: the host's mapping, the driver's, or a test's heap.
pub struct Plane<'a> {
    words: &'a [AtomicU64; PLANE_WORDS],
}

impl<'a> Plane<'a> {
    pub fn new(words: &'a [AtomicU64; PLANE_WORDS]) -> Self {
        Plane { words }
    }

    fn header() -> [u64; 2] {
        [
            u64::from(crate::MAGIC) | u64::from(crate::VERSION) << 32,
            size_of::<PoseSample>() as u64,
        ]
    }

    /// Stamp the header, once, before the plane is shared.
    pub fn init(&self) {
        for (w, v) in self.words.iter().zip(Self::header()) {
            w.store(v, Ordering::Relaxed);
        }
    }

    /// The header names this protocol version and this sample layout.
    pub fn is_ours(&self) -> bool {
        self.words
            .iter()
            .zip(Self::header())
            .all(|(w, v)| w.load(Ordering::Relaxed) == v)
    }

    /// Publish `sample`. Only one thread writes a plane.
    pub fn write(&self, sample: &PoseSample) {
        let words: &[u64] = bytemuck::cast_slice(std::slice::from_ref(sample));
        let odd = self.words[SEQ].load(Ordering::Relaxed).wrapping_add(1) | 1;
        self.words[SEQ].store(odd, Ordering::Relaxed);
        fence(Ordering::Release);
        for (w, v) in self.words[HEADER_WORDS..].iter().zip(words) {
            w.store(*v, Ordering::Relaxed);
        }
        self.words[SEQ].store(odd.wrapping_add(1), Ordering::Release);
    }

    /// The newest whole sample, or `None` while a write never settles.
    pub fn read(&self) -> Option<PoseSample> {
        for _ in 0..READ_TRIES {
            let before = self.words[SEQ].load(Ordering::Relaxed);
            fence(Ordering::Acquire);
            if before & 1 == 0 {
                let mut words = [0u64; SAMPLE_WORDS];
                for (v, w) in words.iter_mut().zip(&self.words[HEADER_WORDS..]) {
                    *v = w.load(Ordering::Relaxed);
                }
                fence(Ordering::Acquire);
                if self.words[SEQ].load(Ordering::Relaxed) == before {
                    return Some(bytemuck::cast_slice::<u64, PoseSample>(&words)[0]);
                }
            }
            std::hint::spin_loop();
        }
        None
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn heap_plane() -> Box<[AtomicU64; PLANE_WORDS]> {
        Box::new(std::array::from_fn(|_| AtomicU64::new(0)))
    }

    /// A sample whose every field follows from `n`, so a mix of two samples shows.
    pub(crate) fn sample_for(n: u64) -> PoseSample {
        let f = (n % 1_000_003) as f32;
        let body = |k: f32| BodyPose {
            position: [f, f + k, -f],
            orientation: [f, 0.0, k, 0.0],
            linear_velocity: [k; 3],
            angular_velocity: [f; 3],
            tracking: tracking::TRACKED,
        };
        let controller = |k: f32| Controller {
            model: n as u16,
            plays: n as u8,
            charge: (n % 101) as u8,
            power: (n % 5) as u8,
            touched: !(n as u8),
            edges: Edges(n.to_le_bytes()),
            reserved: [0; 2],
            reported_ns: n,
            stick: [f, -f],
            trigger: f,
            grip: k,
            trigger_near: f,
            grip_near: k,
        };
        let eye = Eye {
            gaze: [f; 3],
            openness: -f,
        };
        PoseSample {
            pose_ns: n,
            photon_latency_us: n as u32,
            lens_distance_m: f,
            present: (n % 64) as u32,
            reserved: 0,
            head: body(1.0),
            left_hand: body(2.0),
            right_hand: body(3.0),
            eyes: Eyes {
                eyes: [eye; 2],
                valid: eye_valid::LEFT_GAZE | eye_valid::RIGHT_OPENNESS,
                reserved: 0,
                measured_ns: n,
            },
            left: controller(2.0),
            right: controller(3.0),
        }
    }

    /// Sets the flag when dropped, so a writer thread stops even when the reading thread panics.
    pub(crate) struct StopOnDrop<'a>(pub(crate) &'a std::sync::atomic::AtomicBool);

    impl Drop for StopOnDrop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    #[test]
    fn the_layout_is_fixed() {
        assert_eq!(size_of::<Pose>(), 28);
        assert_eq!(size_of::<BodyPose>(), 56);
        assert_eq!(size_of::<Controller>(), 48);
        assert_eq!(size_of::<Eyes>(), 48);
        assert_eq!((size_of::<PoseSample>(), SAMPLE_WORDS), (336, 42));
        assert_eq!(std::mem::offset_of!(Eyes, measured_ns), 40);
        assert_eq!(std::mem::offset_of!(Controller, reported_ns), 16);
        assert_eq!(std::mem::offset_of!(PoseSample, left_hand), 80);
        assert_eq!(std::mem::offset_of!(PoseSample, left), 240);
    }

    /// Every log line that prints a sample goes through `Debug`.
    #[test]
    fn the_debug_of_a_sample_holds_no_gaze() {
        let eye = Eye {
            gaze: [0.123456, -0.234567, -0.345678],
            openness: 0.456789,
        };
        let sample = PoseSample {
            eyes: Eyes {
                eyes: [eye; 2],
                valid: eye_valid::LEFT_GAZE | eye_valid::RIGHT_OPENNESS,
                ..Eyes::default()
            },
            ..PoseSample::default()
        };
        for text in [
            format!("{sample:?}"),
            format!("{sample:#?}"),
            format!("{eye:?}"),
        ] {
            for digits in ["123456", "234567", "345678", "456789"] {
                assert!(!text.contains(digits), "{text}");
            }
        }
        let eyes = format!("{:?}", sample.eyes);
        assert!(
            eyes.contains("left_gaze: true, right_gaze: false"),
            "{eyes}"
        );
    }

    /// The cases `punktfunk-core` tests its own `Edges` with.
    #[test]
    fn edges_count_what_changed_since() {
        let seen = Edges([0, 7, 255, 254, 0, 0, 0, 0]);
        let now = Edges([1, 7, 0, 0, 0, 0, 0, 0]);
        assert_eq!(now.since(&seen), [1, 0, 1, 2, 0, 0, 0, 0]);
        assert_eq!(now.since(&now), [0; 8]);
        assert!(now.held(button::TRIGGER) && now.held(button::GRIP));
        assert!(seen.held(button::STICK) && !now.held(button::STICK));
        assert!(!seen.held(button::SYSTEM), "254 is up");
    }

    #[test]
    fn a_fresh_plane_reads_no_device_and_a_write_reads_back() {
        let words = heap_plane();
        let plane = Plane::new(&words);
        assert!(!plane.is_ours());
        plane.init();
        assert!(plane.is_ours());
        assert_eq!(plane.read(), Some(PoseSample::default()));
        plane.write(&sample_for(7));
        assert_eq!(plane.read(), Some(sample_for(7)));
    }

    /// A writer that died between its two sequence stores leaves the plane unreadable, and a
    /// read says so instead of spinning.
    #[test]
    fn a_write_left_open_reads_nothing() {
        let words = heap_plane();
        let plane = Plane::new(&words);
        plane.init();
        words[SEQ].store(5, Ordering::Relaxed);
        assert_eq!(plane.read(), None);
    }

    /// A reader racing a writer that never pauses sees only whole samples.
    #[test]
    fn a_read_never_tears() {
        let words = heap_plane();
        let plane = Plane::new(&words);
        plane.init();
        let done = std::sync::atomic::AtomicBool::new(false);
        let (mut whole, mut missed) = (0u64, 0u64);
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut n = 1;
                while !done.load(Ordering::Relaxed) {
                    plane.write(&sample_for(n));
                    n += 1;
                }
            });
            let _stop = StopOnDrop(&done);
            for _ in 0..200_000 {
                match plane.read() {
                    Some(got) if got.pose_ns == 0 => {}
                    Some(got) => {
                        assert_eq!(got, sample_for(got.pose_ns));
                        whole += 1;
                    }
                    None => missed += 1,
                }
            }
        });
        assert!(whole > 0, "no sample read whole ({missed} reads gave up)");
    }
}
