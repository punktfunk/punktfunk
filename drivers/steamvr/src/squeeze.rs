//! Which shape a frame gets, and what `shaders/blend.frag` needs to squeeze it.
//!
//! The pixels a game drew for an eye decide the shape ([`frame_shape`]). They are the part of the
//! scene's texture that fills the headset's window, so a game that draws into less of the same
//! texture draws smaller. A new shape costs the encoder a frame like a scene cut, so it holds
//! still, by two rules in [`Shapes`]: each process keeps its own, and a process's shape follows
//! the largest picture of its last ten seconds.
//!
//! A session whose client reads no shape gets every frame flat. While the game's picture is near
//! the stream's size, each layer is then read once for each pixel of the stream ([`View::once`]).
//! Any other frame is averaged over each pixel's footprint, `mean` in the shader.

use pf_vr_proto::msg::SessionStart;
use pf_vr_proto::shape::{frame_shape, squeezed, Shape, FLAT};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long a picture's size keeps the shape from falling. A game under load changes its size
/// every second or two.
const REMEMBERS: Duration = Duration::from_secs(10);
/// The part by which a process's largest picture must differ from the one its shape was made for.
/// Smaller steps cost the picture less than a scene cut does.
const MOVES_BY: f32 = 0.05;
/// A flat session reads each layer once while the game's picture is at most this much larger than
/// the stream, each way. What SteamVR adds to the size it is told, 1.5 in area, stays under it.
const ONCE_UP_TO: f32 = 1.25;

/// The pixels drawn for each eye, across and down.
pub type Pixels = [[f32; 2]; 2];

/// The pixels of a texture of `size` that fill an eye's window, which shows its `region` (uMin,
/// vMin, uMax, vMax). A flipped region counts alike.
pub fn pixels(size: [f32; 2], region: [f32; 4]) -> [f32; 2] {
    [0, 1].map(|axis| size[axis] * (region[axis + 2] - region[axis]).abs())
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

    /// Whether a frame whose scene has `game` pixels reads each layer once for each pixel of the
    /// stream: in a flat session, up to [`ONCE_UP_TO`] times the stream's size.
    pub fn once(&self, game: Pixels) -> bool {
        let near =
            |[w, h]: [f32; 2]| w <= ONCE_UP_TO * self.stream[0] && h <= ONCE_UP_TO * self.stream[1];
        self.strongest == FLAT && game.into_iter().all(near)
    }

    /// The numbers with which the shader squeezes a frame with `shape`. An axis that stays flat
    /// takes nothing from the window, so no window can spoil it.
    pub fn squeeze(&self, shape: Shape, once: bool) -> Squeeze {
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
            once: once.into(),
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
    held: HashMap<u32, Held>,
}

struct Held {
    shape: Shape,
    /// The pixels `shape` was made for.
    made_for: Pixels,
    /// Each size the process drew in the last [`REMEMBERS`], and when it last did.
    drawn: Vec<(Pixels, Instant)>,
}

impl Shapes {
    /// The shape for a frame that process `pid` drew with `game` pixels at `now`, and whether it
    /// is another than the one the process had.
    pub fn of(&mut self, view: View, pid: u32, game: Pixels, now: Instant) -> (Shape, bool) {
        if self.view != Some(view) {
            *self = Shapes {
                view: Some(view),
                held: HashMap::new(),
            };
        }
        let held = self.held.entry(pid).or_insert(Held {
            shape: FLAT,
            made_for: [[0.0; 2]; 2],
            drawn: Vec::new(),
        });
        let recent = |at: Instant| now.saturating_duration_since(at) < REMEMBERS;
        held.drawn.retain(|&(size, at)| size != game && recent(at));
        held.drawn.push((game, now));
        let largest = [0, 1].map(|e| {
            [0, 1].map(|a| {
                held.drawn
                    .iter()
                    .fold(0.0, |m: f32, (size, _)| m.max(size[e][a]))
            })
        });
        let before = held.shape;
        let moved = |(new, old): (&f32, &f32)| (new - old).abs() > MOVES_BY * old;
        let (new, old) = (largest.as_flattened(), held.made_for.as_flattened());
        if new.iter().zip(old).any(moved) {
            held.made_for = largest;
            held.shape = frame_shape(view.eyes, view.stream, largest, view.strongest);
        }
        (held.shape, held.shape != before)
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

    const SECOND: Duration = Duration::from_secs(1);

    /// The largest picture of ten seconds decides, and a twentieth is not enough to move it. A
    /// game that grows gets its shape at once, one that shrinks ten seconds later.
    #[test]
    fn a_shape_follows_the_largest_picture_of_ten_seconds() {
        let start = Instant::now();
        let mut shapes = Shapes::default();
        let mut of = |s: f32, width: f32| {
            let at = start + SECOND.mul_f32(s);
            shapes.of(view([1.0; 2]), 7, [[width, 2496.0]; 2], at)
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

    /// The dashboard's layer comes and goes in place of the game's, and neither process loses its
    /// shape, however long the dashboard is open.
    #[test]
    fn each_process_keeps_its_own_shape() {
        const GAME: (u32, [f32; 2]) = (7, [2448.0, 2496.0]);
        const STEAMVR: (u32, [f32; 2]) = (1, [3000.0, 3060.0]);
        let start = Instant::now();
        let mut shapes = Shapes::default();
        let mut of = |(pid, size), s| shapes.of(view([1.0; 2]), pid, [size; 2], start + SECOND * s);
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
                    [[width, 2976.0]; 2],
                    [[width, 2977.0], [width, 3390.0]],
                    [[width, 3.0 * width], [1.3 * width, 2500.0]],
                ] {
                    // Its own process, so no larger picture holds the shape of this one.
                    let (own, _) = Shapes::default().of(view(strongest), 7, game, now);
                    let (after, _) = shapes.of(view(strongest), 7, game, now);
                    for shape in [own, after] {
                        let within = [0, 1].map(|a| (0.0..=strongest[a]).contains(&shape[a]));
                        assert_eq!(within, [true; 2], "{game:?}: {shape:?} over {strongest:?}");
                    }
                }
            }
        }
        for (width, least) in [(3118.0, 0.7989), (3119.0, 0.795), (3564.0, 0.8)] {
            let game = [[width, 2976.0]; 2];
            let (shape, _) = Shapes::default().of(view([0.8; 2]), 7, game, now);
            assert!((least..=0.8).contains(&shape[0]), "{width}: {shape:?}");
        }
    }

    /// One read is for a flat session alone, and there for a picture near the stream's size in
    /// both eyes and both ways.
    #[test]
    fn only_a_flat_session_reads_a_layer_once() {
        let small = [2000.0, 2040.0];
        for (eye, once) in [
            ([64.0, 64.0], true),
            ([2500.0, 2550.0], true),
            ([2501.0, 2040.0], false),
            ([2000.0, 2551.0], false),
        ] {
            for game in [[small, eye], [eye, small]] {
                assert_eq!(view(FLAT).once(game), once, "{game:?}");
                for strongest in [[1.0; 2], [0.8, 0.0], [0.0, 0.1]] {
                    assert!(!view(strongest).once(game));
                }
            }
        }
    }

    #[test]
    fn a_regions_part_of_a_texture_counts() {
        assert_eq!(
            pixels([7122.0, 3390.0], [0.5, 1.0, 1.0, 0.0]),
            [3561.0, 3390.0]
        );
        assert_eq!(
            pixels([4000.0, 1000.0], [0.25, 0.0, 0.75, 0.5]),
            [2000.0, 500.0]
        );
    }

    /// The offsets are std140's: two arrays of vectors, two pairs, one word.
    #[test]
    fn the_block_has_the_shaders_layout() {
        let bytes = view([1.0; 2]).squeeze([0.5, 0.25], true).bytes();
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
            let s = view.squeeze(FLAT, false);
            assert_eq!(
                (s.flat_window, s.curve_window),
                ([[0.0, 0.0, 1.0, 1.0]; 2], [[0.0, 0.0, 1.0, 1.0]; 2])
            );
            let (shape, _) = Shapes::default().of(view, 7, [[9000.0; 2]; 2], Instant::now());
            assert_eq!(shape, FLAT, "{bad:?}");
        }
    }
}
