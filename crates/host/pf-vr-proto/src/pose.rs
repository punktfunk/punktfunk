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
    /// A unit quaternion, `x, y, z, w`.
    pub orientation: [f32; 4],
}

impl Pose {
    pub const IDENTITY: Pose = Pose {
        position: [0.0; 3],
        orientation: [0.0, 0.0, 0.0, 1.0],
    };

    pub fn is_finite(&self) -> bool {
        self.position
            .iter()
            .chain(&self.orientation)
            .all(|v| v.is_finite())
    }
}

/// [`TrackedPose::flags`].
pub mod tracked {
    /// The device is there.
    pub const CONNECTED: u32 = 1 << 0;
    /// The pose is tracked, not held from the last good one.
    pub const VALID: u32 = 1 << 1;
}

/// A device's pose with its velocities, so SteamVR can predict it forward.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct TrackedPose {
    /// When the pose was measured.
    pub time_ns: u64,
    pub pose: Pose,
    /// [`tracked`] bits. Zero: no such device.
    pub flags: u32,
    /// Metres per second.
    pub linear_velocity: [f32; 3],
    /// Radians per second about each axis.
    pub angular_velocity: [f32; 3],
}

/// [`Controller::buttons`] and [`Controller::touches`].
pub mod button {
    pub const SYSTEM: u32 = 1 << 0;
    pub const MENU: u32 = 1 << 1;
    /// The lower face button: A on the right hand, X on the left.
    pub const A: u32 = 1 << 2;
    /// The upper face button: B on the right hand, Y on the left.
    pub const B: u32 = 1 << 3;
    pub const TRIGGER: u32 = 1 << 4;
    pub const GRIP: u32 = 1 << 5;
    pub const STICK: u32 = 1 << 6;
    pub const THUMBREST: u32 = 1 << 7;
}

/// Indices into [`Controller::axes`]. The rest are zero.
pub mod axis {
    pub const STICK_X: usize = 0;
    pub const STICK_Y: usize = 1;
    pub const TRIGGER: usize = 2;
    pub const GRIP: usize = 3;
}

/// One hand's controller.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Controller {
    pub tracked: TrackedPose,
    /// [`button`] bits held down.
    pub buttons: u32,
    /// [`button`] bits touched.
    pub touches: u32,
    /// Sticks from -1 to 1, triggers and grips from 0 to 1, at [`axis`] indices.
    pub axes: [f32; 8],
    /// Charge from 0 to 1.
    pub battery: f32,
    /// 1 while charging.
    pub charging: u32,
}

/// [`Eyes::flags`].
pub mod gaze {
    /// The headset has an eye tracker and it runs.
    pub const ACTIVE: u32 = 1 << 0;
    pub const LEFT_VALID: u32 = 1 << 1;
    pub const RIGHT_VALID: u32 = 1 << 2;
}

/// Where each eye looks, in the head's space. Index 0 is the left eye.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Eyes {
    pub time_ns: u64,
    /// Each gaze ray's origin, metres.
    pub origin: [[f32; 3]; 2],
    /// Each gaze ray's unit direction.
    pub direction: [[f32; 3]; 2],
    /// From 0, closed, to 1, open.
    pub openness: [f32; 2],
    pub pupil_mm: [f32; 2],
    /// [`gaze`] bits.
    pub flags: u32,
    /// Zero.
    pub reserved: u32,
}

/// Everything the pose plane holds. Index 0 of `controllers` is the left hand.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct PoseSample {
    pub head: TrackedPose,
    pub controllers: [Controller; 2],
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
        let tracked = |k: f32| TrackedPose {
            time_ns: n,
            pose: Pose {
                position: [f, f + k, -f],
                orientation: [0.0, k, 0.0, f],
            },
            flags: tracked::CONNECTED | tracked::VALID,
            linear_velocity: [k; 3],
            angular_velocity: [f; 3],
        };
        let hand = |k: f32| Controller {
            tracked: tracked(k),
            buttons: n as u32,
            touches: !(n as u32),
            axes: [f; 8],
            battery: k,
            charging: (n & 1) as u32,
        };
        PoseSample {
            head: tracked(1.0),
            controllers: [hand(2.0), hand(3.0)],
            eyes: Eyes {
                time_ns: n,
                origin: [[f; 3]; 2],
                direction: [[-f; 3]; 2],
                openness: [f, f],
                pupil_mm: [f, f],
                flags: gaze::ACTIVE,
                reserved: 0,
            },
        }
    }

    #[test]
    fn the_layout_is_fixed() {
        assert_eq!(size_of::<Pose>(), 28);
        assert_eq!(size_of::<TrackedPose>(), 64);
        assert_eq!(size_of::<Controller>(), 112);
        assert_eq!(size_of::<Eyes>(), 80);
        assert_eq!((size_of::<PoseSample>(), SAMPLE_WORDS), (368, 46));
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
            for _ in 0..200_000 {
                match plane.read() {
                    Some(got) if got.head.time_ns == 0 => {}
                    Some(got) => {
                        assert_eq!(got, sample_for(got.head.time_ns));
                        whole += 1;
                    }
                    None => missed += 1,
                }
            }
            done.store(true, Ordering::Relaxed);
        });
        assert!(whole > 0, "no sample read whole ({missed} reads gave up)");
    }
}
