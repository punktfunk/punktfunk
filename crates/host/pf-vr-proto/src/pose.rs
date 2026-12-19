//! The pose sample the host writes and the driver reads in `RunFrame`, and the pose plane that
//! holds it: [`HEADER_WORDS`] words of header and sequence, then the sample, as 64-bit atomics.
//!
//! The pose plane is a seqlock with one writer, the host. A write makes the sequence odd, stores
//! the sample and makes it even again. A read copies the sample between two equal, even reads of
//! the sequence, so it never returns one sample's head beside another's hands. A writer that died
//! mid-write leaves the sequence odd: a read gives up after [`READ_TRIES`] and reports no pose.
//! Every access is a relaxed 64-bit atomic, which is sound on the driver's read-only mapping.

use bytemuck::{Pod, Zeroable};
use std::sync::atomic::{fence, AtomicU64, Ordering};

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

// Every field, bit and value below equals the client's pose datagram (`punktfunk-core`
// `quic::v2::vr`), so the host copies fields across; WP2b's test holds the two together.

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

/// [`Controller::battery`] when the charge is unknown.
pub const BATTERY_UNKNOWN: u32 = 0xFF;

/// One hand's controller: its pose and every input.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Controller {
    /// The OpenXR grip pose. Its origin, axes and units: `punktfunk-core`'s
    /// `quic::v2::vr::Controller`.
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
    /// Charge in percent, or [`BATTERY_UNKNOWN`].
    pub battery: u32,
    /// 1 while charging.
    pub charging: u32,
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Eye {
    /// Where the eye looks: a unit vector in head space.
    pub gaze: [f32; 3],
    /// 0 closed to 1 open.
    pub openness: f32,
}

/// Both eyes, left first.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Eyes {
    pub eyes: [Eye; 2],
    /// [`eye_valid`] bits. A value without its bit is not read.
    pub valid: u32,
    /// Zero.
    pub reserved: u32,
}

/// [`PoseSample::present`] bits: which bodies the client sent.
pub mod present {
    pub const HEAD: u32 = 1 << 0;
    pub const LEFT: u32 = 1 << 1;
    pub const RIGHT: u32 = 1 << 2;
    pub const EYES: u32 = 1 << 3;
}

/// Everything the pose plane holds: the newest of everything the client tracks, sampled at one
/// instant. A body without its [`present`] bit is zero.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct PoseSample {
    /// The instant the pose describes, host `CLOCK_MONOTONIC` ns. It may lead now by the
    /// client's prediction: a client that predicts sends the pose of the next refresh's photons.
    pub sample_ns: u64,
    /// From a frame shown to light leaving the panel; 0 not measured.
    pub photon_latency_us: u32,
    /// The distance between the lens centres; 0 not measured.
    pub lens_distance_m: f32,
    /// [`present`] bits.
    pub present: u32,
    /// Zero.
    pub reserved: u32,
    pub head: BodyPose,
    pub left: Controller,
    pub right: Controller,
    pub eyes: Eyes,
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
        let hand = |k: f32| Controller {
            pose: body(k),
            buttons: n as u32,
            touches: !(n as u32),
            stick: [f, -f],
            trigger: f,
            grip: k,
            trigger_proximity: f,
            grip_proximity: k,
            battery: (n % 101) as u32,
            charging: (n & 1) as u32,
        };
        let eye = Eye {
            gaze: [f; 3],
            openness: -f,
        };
        PoseSample {
            sample_ns: n,
            photon_latency_us: n as u32,
            lens_distance_m: f,
            present: present::HEAD | present::LEFT | present::RIGHT | present::EYES,
            reserved: 0,
            head: body(1.0),
            left: hand(2.0),
            right: hand(3.0),
            eyes: Eyes {
                eyes: [eye; 2],
                valid: eye_valid::LEFT_GAZE | eye_valid::RIGHT_OPENNESS,
                reserved: 0,
            },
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
        assert_eq!(size_of::<Controller>(), 96);
        assert_eq!(size_of::<Eyes>(), 40);
        assert_eq!((size_of::<PoseSample>(), SAMPLE_WORDS), (312, 39));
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
                    Some(got) if got.sample_ns == 0 => {}
                    Some(got) => {
                        assert_eq!(got, sample_for(got.sample_ns));
                        whole += 1;
                    }
                    None => missed += 1,
                }
            }
        });
        assert!(whole > 0, "no sample read whole ({missed} reads gave up)");
    }
}
