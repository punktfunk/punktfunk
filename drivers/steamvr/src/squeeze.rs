//! Which shape a frame gets, and what `shaders/blend.frag` needs to squeeze it.
//!
//! The pixels a game drew for an eye decide the shape ([`frame_shape`]). They are the part of the
//! scene's texture that fills the headset's window, so a game that draws into less of the same
//! texture draws smaller. A new shape costs the encoder a frame like a scene cut, so it holds
//! still, by two rules in [`Shapes`]: each process keeps its own, and a process's shape follows
//! the largest picture of its last ten seconds.
//!
//! A session whose client reads no shape gets every frame flat, and each layer is read once for
//! each pixel of the stream, whatever the layer's size. In any other session a frame is averaged
//! over each pixel's footprint, `mean` in the shader, a flat frame too.

use pf_vr_proto::msg::SessionStart;
use pf_vr_proto::shape::{frame_shape, squeezed, Shape, FLAT};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long a picture's size keeps the shape from falling. A game under load changes its size
/// every second or two.
const REMEMBERS: Duration = Duration::from_secs(10);
/// The part by which a process's largest picture must differ from the one its shape was made for,
/// to get a new shape at once. A smaller difference blurs the middle a little for as long as the
/// shape stays, so a size that stays for [`REMEMBERS`] gets its own shape too.
const MOVES_BY: f32 = 0.05;

/// What a game drew: for each eye the part of its texture that fills the eye's window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scene {
    /// The part's pixels, across and down.
    pub pixels: [[f32; 2]; 2],
    /// The texel where the part starts, across. Less than zero when it runs from right to left.
    starts: [f32; 2],
}

impl Scene {
    /// `eyes`: the size of each eye's texture, and the region of it (uMin, vMin, uMax, vMax) that
    /// fills the eye's window.
    pub fn of(eyes: [([f32; 2], [f32; 4]); 2]) -> Scene {
        let along = |r: [f32; 4]| if r[0] < r[2] { r[0] } else { -r[0] };
        Scene {
            pixels: eyes.map(|(size, r)| [0, 1].map(|a| size[a] * (r[a + 2] - r[a]).abs())),
            starts: eyes.map(|(size, r)| size[0] * along(r)),
        }
    }
}

/// What a session's headset shows and its stream holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Per eye the tangents of its window: left, right, top, bottom.
    pub eyes: [[f32; 4]; 2],
    /// One eye's pixels in the stream.
    pub stream: [f32; 2],
    pub strongest: Shape,
}

impl View {
    /// `eye`: one eye's pixels in the lent pool.
    pub fn of(s: &SessionStart, eye: [u32; 2]) -> View {
        View {
            eyes: s.projection,
            stream: eye.map(|v| v as f32),
            strongest: s.strongest_shape,
        }
    }

    /// The numbers with which the shader squeezes a frame with `shape`. An axis that stays flat
    /// takes nothing from the window, so no window can spoil it.
    pub fn squeeze(&self, shape: Shape) -> Squeeze {
        let axis = |eye: usize, a: usize| {
            let [first, last] = if shape[a] == 0.0 {
                [0.0, 1.0]
            } else {
                [self.eyes[eye][2 * a], self.eyes[eye][2 * a + 1]]
            };
            let [from, to] = [first, last].map(|edge| squeezed(shape[a], edge));
            ([first, 1.0 / (last - first)], [from, to - from])
        };
        let eyes = [0, 1].map(|eye| [axis(eye, 0), axis(eye, 1)]);
        Squeeze {
            flat_window: eyes.map(|[(x, _), (y, _)]| [x[0], y[0], x[1], y[1]]),
            curve_window: eyes.map(|[(_, x), (_, y)]| [x[0], y[0], x[1], y[1]]),
            k_squared: shape.map(|k| k * k),
            stream: self.stream,
            once: (self.strongest == FLAT).into(),
        }
    }
}

/// The shader's uniform block `Squeeze`, field for field.
#[derive(Clone, Copy, Debug)]
pub struct Squeeze {
    pub flat_window: [[f32; 4]; 2],
    pub curve_window: [[f32; 4]; 2],
    pub k_squared: [f32; 2],
    pub stream: [f32; 2],
    pub once: u32,
}

impl Squeeze {
    /// The block's bytes in Vulkan's std140 layout, filled up to whole vectors.
    pub const SIZE: usize = 96;

    pub fn bytes(&self) -> [u8; Self::SIZE] {
        let vectors = [self.flat_window, self.curve_window];
        let numbers = vectors.as_flattened().as_flattened().iter();
        let numbers = numbers.chain(&self.k_squared).chain(&self.stream);
        let words = numbers.map(|v| v.to_bits()).chain([self.once]);
        let mut out = [0; Self::SIZE];
        for (to, word) in out.chunks_exact_mut(4).zip(words) {
            to.copy_from_slice(&word.to_ne_bytes());
        }
        out
    }
}

/// The shape of each process that draws the scene. While SteamVR's dashboard is open its own
/// layer is the scene in place of the game's, and both keep their shape through the change. An
/// entry is small and stays until the session's view changes.
#[derive(Default)]
pub struct Shapes {
    view: Option<View>,
    processes: HashMap<u32, Process>,
}

/// What one process draws, and its shape.
struct Process {
    shape: Shape,
    /// What `shape` was made for.
    made_for: Scene,
    /// Each scene it drew in the last [`REMEMBERS`], with two instants: since when it draws the
    /// scene, with no pause that long in between, and when it last did.
    drawn: Vec<(Scene, Instant, Instant)>,
}

impl Shapes {
    /// The shape for a frame in which process `pid` drew `scene` at `now`, and whether it is
    /// another than the one the process had.
    pub fn of(&mut self, view: View, pid: u32, scene: Scene, now: Instant) -> (Shape, bool) {
        if self.view != Some(view) {
            *self = Shapes {
                view: Some(view),
                processes: HashMap::new(),
            };
        }
        let process = self.processes.entry(pid).or_insert(Process {
            shape: FLAT,
            made_for: Scene::default(),
            drawn: Vec::new(),
        });
        let recent = |at: Instant| now.saturating_duration_since(at) < REMEMBERS;
        process.drawn.retain(|&(_, _, last)| recent(last));
        match process.drawn.iter_mut().find(|(s, ..)| *s == scene) {
            Some((_, _, last)) => *last = now,
            None => process.drawn.push((scene, now, now)),
        }
        // The largest picture of each eye and axis, with the start of the widest.
        let mut largest = Scene::default();
        for (s, ..) in &process.drawn {
            for (e, [width, height]) in s.pixels.into_iter().enumerate() {
                if width > largest.pixels[e][0] {
                    (largest.pixels[e][0], largest.starts[e]) = (width, s.starts[e]);
                }
                largest.pixels[e][1] = largest.pixels[e][1].max(height);
            }
        }
        let before = process.shape;
        let moved = |(new, old): (&f32, &f32)| (new - old).abs() > MOVES_BY * old;
        let made_for = process.made_for.pixels;
        let (new, old) = (largest.pixels.as_flattened(), made_for.as_flattened());
        let settled = matches!(process.drawn[..], [(_, since, _)] if !recent(since))
            && scene != process.made_for;
        if settled || new.iter().zip(old).any(moved) {
            process.made_for = largest;
            let Scene { pixels, starts } = largest;
            process.shape = frame_shape(view.eyes, view.stream, pixels, starts, view.strongest);
        }
        (process.shape, process.shape != before)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A PS VR2: 61.5° out, 43.5° in, 53° up and down, in a stream of 2000×2040 an eye.
    pub const LEFT: [f32; 4] = [-1.8418, 0.9490, -1.3270, 1.3270];
    pub const RIGHT: [f32; 4] = [-0.9490, 1.8418, -1.3270, 1.3270];

    pub fn view(strongest: Shape) -> View {
        View {
            eyes: [LEFT, RIGHT],
            stream: [2000.0, 2040.0],
            strongest,
        }
    }

    /// The scene of a game whose two textures of `size` fill the windows.
    pub fn whole(size: [f32; 2]) -> Scene {
        Scene::of([(size, [0.0, 0.0, 1.0, 1.0]); 2])
    }

    /// The shape of a process's first frame.
    pub fn shape_of(view: View, scene: Scene) -> Shape {
        Shapes::default().of(view, 7, scene, Instant::now()).0
    }

    const SECOND: Duration = Duration::from_secs(1);

    /// The largest picture of ten seconds decides, and a twentieth is not enough to move it. A
    /// game that grows gets its shape at once, one that shrinks ten seconds later.
    #[test]
    fn a_shape_follows_the_largest_picture_of_ten_seconds() {
        let start = Instant::now();
        let mut shapes = Shapes::default();
        let mut of = |s: f32, width: f32| {
            let at = start + SECOND.mul_f32(s);
            shapes.of(view([1.0; 2]), 7, whole([width, 2496.0]), at)
        };
        let (first, moved) = of(0.0, 2448.0);
        assert!(moved && (first[0] - 0.4556).abs() < 1e-4, "{first:?}");
        for (s, width) in [(0.1, 2000.0), (1.0, 2570.0), (5.0, 1500.0), (10.9, 2300.0)] {
            assert_eq!(of(s, width), (first, false), "{width} after {s} s");
        }
        // 2570 left the ten seconds, and 2300 is more than a twentieth under 2448.
        let (smaller, moved) = of(11.1, 2300.0);
        assert!(moved && smaller[0] < first[0], "{smaller:?}");
        assert_eq!(of(11.2, 2414.0), (smaller, false));
        let (larger, moved) = of(11.3, 3000.0);
        assert!(moved && larger[0] > first[0], "{larger:?}");
        assert_eq!(of(21.2, 2000.0), (larger, false));
        assert_eq!(of(21.4, 2000.0), ([0.0, larger[1]], true));
    }

    /// 3561 pixels are within a twentieth of 3500, and a shape made for 3500 blurs their middle. It
    /// goes once they stay for ten seconds. A game that keeps changing its size keeps its shape.
    #[test]
    fn a_size_that_stays_gets_its_own_shape() {
        let start = Instant::now();
        let v = view([1.0; 2]);
        let [first, own] = [3500.0, 3561.0].map(|w| shape_of(v, whole([w, 3390.0])));
        assert_ne!(first, own);
        let mut shapes = Shapes::default();
        let mut of = |s: f32, width: f32| {
            let at = start + SECOND.mul_f32(s);
            shapes.of(v, 7, whole([width, 3390.0]), at)
        };
        assert_eq!(of(0.0, 3500.0), (first, true));
        for s in 1..11 {
            assert_eq!(of(s as f32, 3561.0), (first, false), "after {s} s");
        }
        assert_eq!(of(11.0, 3561.0), (own, true));
        assert_eq!(of(40.0, 3561.0), (own, false));
        for s in 41..70 {
            let width = [3500.0, 3530.0, 3561.0][s % 3];
            assert_eq!(of(s as f32, width), (own, false), "{width} after {s} s");
        }
    }

    /// A size that a process comes back with after a pause waits its ten seconds like any other.
    #[test]
    fn a_size_after_a_pause_waits_ten_seconds() {
        let start = Instant::now();
        let v = view([1.0; 2]);
        let [first, own] = [3500.0, 3499.0].map(|w| shape_of(v, whole([w, 3390.0])));
        assert_ne!(first, own);
        let mut shapes = Shapes::default();
        let mut of = |s: f32, width: f32| {
            let at = start + SECOND.mul_f32(s);
            shapes.of(v, 7, whole([width, 3390.0]), at)
        };
        assert_eq!(of(0.0, 3500.0), (first, true));
        for s in 1..6 {
            assert_eq!(of(s as f32, 3500.0), (first, false), "after {s} s");
        }
        for s in 20..30 {
            assert_eq!(of(s as f32, 3499.0), (first, false), "after {s} s");
        }
        assert_eq!(of(30.0, 3499.0), (own, true));
    }

    /// The dashboard's layer comes and goes in place of the game's, and neither process loses its
    /// shape, however long the dashboard is open.
    #[test]
    fn each_process_keeps_its_own_shape() {
        const GAME: (u32, [f32; 2]) = (7, [2448.0, 2496.0]);
        const STEAMVR: (u32, [f32; 2]) = (1, [3000.0, 3060.0]);
        let start = Instant::now();
        let mut shapes = Shapes::default();
        let mut of =
            |(pid, size), s| shapes.of(view([1.0; 2]), pid, whole(size), start + SECOND * s);
        let (game, _) = of(GAME, 0);
        let (dashboard, moved) = of(STEAMVR, 1);
        assert!(moved && dashboard[0] > game[0] + 0.2);
        for (s, who, shape) in [
            (2, GAME, game),
            (3, STEAMVR, dashboard),
            (60, GAME, game),
            (120, STEAMVR, dashboard),
        ] {
            assert_eq!(of(who, s), (shape, false), "after {s} s");
        }
    }

    /// Whatever is drawn and whatever a process had in the session before, no shape is over the
    /// session's strongest on either axis, by no bit: the host ends the link at such a frame. The
    /// size that the strongest shape is for and the ones just over it are where it comes closest.
    #[test]
    fn no_shape_is_over_the_sessions_strongest() {
        let now = Instant::now();
        let mut shapes = Shapes::default();
        for strongest in [
            [1.0; 2],
            [0.8, 0.8],
            [0.799_99, 0.333_33],
            [0.3, 0.0],
            [0.0, 0.7],
            FLAT,
            [1.0; 2],
        ] {
            let near = [3117, 3118, 3119, 3120, 3561, 3562, 3564, 3570].into_iter();
            for width in near.chain((500..9000).step_by(97)) {
                let width = width as f32;
                for game in [
                    whole([width, 2976.0]),
                    Scene::of([
                        ([4000.0, 2977.0], [0.123, 0.0, 0.123 + width / 4000.0, 1.0]),
                        ([width, 3390.0], [1.0, 0.0, 0.0, 1.0]),
                    ]),
                    Scene {
                        pixels: [[width, 3.0 * width], [1.3 * width, 2500.0]],
                        starts: [0.5, -0.7],
                    },
                ] {
                    // Its own process, so no larger picture holds the shape of this one.
                    let own = shape_of(view(strongest), game);
                    let (after, _) = shapes.of(view(strongest), 7, game, now);
                    for shape in [own, after] {
                        let within = [0, 1].map(|a| (0.0..=strongest[a]).contains(&shape[a]));
                        assert_eq!(within, [true; 2], "{game:?}: {shape:?} over {strongest:?}");
                    }
                }
            }
        }
        for (width, least) in [(3118.0, 0.7989), (3119.0, 0.795), (3564.0, 0.8)] {
            let shape = shape_of(view([0.8; 2]), whole([width, 2976.0]));
            assert!((least..=0.8).contains(&shape[0]), "{width}: {shape:?}");
        }
    }

    /// A flat session reads each layer once, and no other session does, for a flat frame either.
    #[test]
    fn only_a_flat_session_reads_a_layer_once() {
        assert_eq!(view(FLAT).squeeze(FLAT).once, 1);
        for strongest in [[1.0; 2], [0.8, 0.0], [0.0, 0.1]] {
            for shape in [FLAT, strongest] {
                assert_eq!(view(strongest).squeeze(shape).once, 0, "{shape:?}");
            }
        }
    }

    /// The part of a texture that an eye sees, also one that runs from right to left.
    #[test]
    fn a_regions_part_of_a_texture_counts() {
        let scene = Scene::of([
            ([7122.0, 3390.0], [0.5, 1.0, 1.0, 0.0]),
            ([4000.0, 1000.0], [0.75, 0.0, 0.25, 0.5]),
        ]);
        assert_eq!(scene.pixels, [[3561.0, 3390.0], [2000.0, 500.0]]);
        assert_eq!(scene.starts, [3561.0, -3000.0]);
    }

    /// The offsets are std140's: two arrays of vectors, two pairs, one word.
    #[test]
    fn the_block_has_the_shaders_layout() {
        let bytes = view(FLAT).squeeze([0.5, 0.25]).bytes();
        let word = |at: usize| u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
        let float = |at| f32::from_bits(word(at));
        assert_eq!([0, 4, 16].map(float), [LEFT[0], LEFT[2], RIGHT[0]]);
        assert_eq!(
            [32, 48].map(float),
            [squeezed(0.5, LEFT[0]), squeezed(0.5, RIGHT[0])]
        );
        assert_eq!([64, 68, 72, 76].map(float), [0.25, 0.0625, 2000.0, 2040.0]);
        assert_eq!((word(80), word(84)), (1, 0));
    }

    /// A flat axis takes nothing from the window: a session whose window is empty, reversed or
    /// endless gives the shader sound numbers.
    #[test]
    fn no_window_spoils_a_flat_picture() {
        for bad in [
            [0.0; 4],
            [1.0, -1.0, 2.0, 2.0],
            [-1e38, 1e38, -5000.0, 5000.0],
        ] {
            let view = View {
                eyes: [bad; 2],
                ..view(FLAT)
            };
            let s = view.squeeze(FLAT);
            assert_eq!(
                (s.flat_window, s.curve_window),
                ([[0.0, 0.0, 1.0, 1.0]; 2], [[0.0, 0.0, 1.0, 1.0]; 2])
            );
            assert_eq!(shape_of(view, whole([9000.0; 2])), FLAT, "{bad:?}");
        }
    }
}
