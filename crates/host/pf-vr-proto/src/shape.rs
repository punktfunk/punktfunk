//! The curve that squeezes a picture towards its rim, one axis at a time. A point of the game's
//! picture has a tangent: how far to the side it lies at one metre ahead, negative to the left and
//! to the top, as [`SessionStart::projection`](crate::msg::SessionStart::projection) has the edges.
//! `k` is the shape's number on that axis.
//!
//! ```text
//! S(x) = x / sqrt(1 + k²·x²)      k = 0: flat.  k = 1: the sine law of the headset's lens.
//! ```
//!
//! The stream's picture is even in `S`, from one edge of the window to the other. Straight ahead,
//! tangent 0, is the axis of the lens, and there the squeeze keeps the most of the game's pixels.
//!
//! The client undoes the squeeze with its own copy of this curve. Two ends that differ make the
//! picture swim as the head turns, so `clients/shared/vr-shape-vectors.json` holds both.

/// How strongly a picture is squeezed towards its rim, along x and along y, each from 0 to 1.
pub type Shape = [f32; 2];

/// The picture as the game drew it, even in tangents.
pub const FLAT: Shape = [0.0; 2];

/// Whether both numbers lie in 0..=1. One that is not finite does not.
pub fn is_shape(shape: &Shape) -> bool {
    shape.iter().all(|k| (0.0..=1.0).contains(k))
}

/// `S(x)`.
pub fn squeezed(k: f32, x: f32) -> f32 {
    x / (1.0 + k * k * x * x).sqrt()
}

/// The tangent whose [`squeezed`] is `p`.
pub fn unsqueezed(k: f32, p: f32) -> f32 {
    p / (1.0 - k * k * p * p).sqrt()
}

/// Where tangent `x` lies in the stream's picture, which shows `window`, its first and its last
/// tangent: 0 is the first edge, 1 the last.
pub fn place(k: f32, window: [f32; 2], x: f32) -> f32 {
    let [first, last] = window.map(|edge| squeezed(k, edge));
    (squeezed(k, x) - first) / (last - first)
}

/// The tangent at the place `u` of the stream's picture of `window`: the way back of [`place`].
pub fn tangent(k: f32, window: [f32; 2], u: f32) -> f32 {
    let [first, last] = window.map(|edge| squeezed(k, edge));
    unsqueezed(k, first + u * (last - first))
}

/// The shape for a game's picture of `game` pixels in a stream of `stream` pixels, both for the
/// eye that shows the window `eye` (left, right, top, bottom). On each axis one game pixel is then
/// one stream pixel straight ahead. A game's picture no larger than the stream's is flat, and no
/// number goes over the one in `strongest`.
pub fn shape_for(eye: [f32; 4], stream: [f32; 2], game: [f32; 2], strongest: Shape) -> Shape {
    let [left, right, top, bottom] = eye;
    [
        k_for([left, right], game[0] / stream[0], strongest[0]),
        k_for([top, bottom], game[1] / stream[1], strongest[1]),
    ]
}

/// The k from 0 to `strongest` that draws the middle of `window` `scale` times larger than the
/// flat picture has it.
fn k_for(window: [f32; 2], scale: f32, strongest: f32) -> f32 {
    if scale.is_nan() || scale <= 1.0 {
        return 0.0;
    }
    if middle(strongest, window) <= scale {
        return strongest;
    }
    last(strongest, |k| middle(k, window) <= scale)
}

/// How many times larger a picture squeezed with `k` draws the middle of `window` than the flat
/// one does. It grows with k, from 1 at k = 0.
fn middle(k: f32, [first, last]: [f32; 2]) -> f32 {
    (last - first) / (squeezed(k, last) - squeezed(k, first))
}

/// The last k from 0 to `strongest` for which `holds`, which holds at 0 and ends once.
fn last(strongest: f32, holds: impl Fn(f32) -> bool) -> f32 {
    let (mut low, mut high) = (0.0, strongest);
    for _ in 0..f32::MANTISSA_DIGITS {
        let k = (low + high) / 2.0;
        match holds(k) {
            true => low = k,
            false => high = k,
        }
    }
    low
}

/// The tangents an edge of an eye's window may have, to its own side of straight ahead. 4 is 76°,
/// past the edge of any headset.
const EDGES: std::ops::RangeInclusive<f32> = 0.1..=4.0;

/// Whether the curve can squeeze an eye's window (left, right, top, bottom): straight ahead lies
/// inside, and no edge is out of reach. A link takes any window whose numbers are finite.
pub fn is_window([left, right, top, bottom]: [f32; 4]) -> bool {
    [-left, right, -top, bottom]
        .iter()
        .all(|edge| EDGES.contains(edge))
}

/// SteamVR lets a game draw this much more than the size a driver names, in area.
const STEAMVR_ADDS: f32 = 1.5;

/// The size of an eye's picture to name to SteamVR, for eyes that show the windows `eyes` in a
/// stream of `stream` pixels an eye. With what SteamVR adds, a game then draws as many pixels as
/// `strongest` can keep straight ahead. Even, so that the rows of the game and of the stream can
/// lie on each other ([`frame_shape`]). Never under the stream's size, which a flat session gets.
pub fn named_size(eyes: [[f32; 4]; 2], stream: [u32; 2], strongest: Shape) -> [u32; 2] {
    [0, 1].map(|axis| {
        let needs = eyes.map(|eye| middle(strongest[axis], [eye[2 * axis], eye[2 * axis + 1]]));
        let full = stream[axis] as f32 * needs[0].max(needs[1]);
        let even = 2 * (full / STEAMVR_ADDS.sqrt() / 2.0).round() as u32;
        even.max(stream[axis])
    })
}

/// The one shape for a frame of two pictures, in a stream of `stream` pixels an eye. `eyes` has
/// each eye's window, `game` the pixels the game drew for it, and `starts` the texel of the game's
/// texture where these start, across: less than zero when they run from right to left.
///
/// A headset's two windows are mirror images, which one shape fits alike. Where they are not, the
/// eye that needs the weaker k picks, on each axis, so neither eye's middle is drawn larger than
/// one for one. [`on_the_grid`] then moves the k across a little, either way and never over
/// `strongest`. The pixels then line up for the eye that picked, and for its mirror image.
///
/// Up and down a window is even, so no k moves the grids. They lie on each other when the two
/// heights differ by an even number and the game's picture starts on a whole texel there too.
pub fn frame_shape(
    eyes: [[f32; 4]; 2],
    stream: [f32; 2],
    game: [[f32; 2]; 2],
    starts: [f32; 2],
    strongest: Shape,
) -> Shape {
    let own = [0, 1].map(|e| shape_for(eyes[e], stream, game[e], strongest));
    let e = usize::from(own[1][0] < own[0][0]);
    let across = [eyes[e][0], eyes[e][1]];
    [
        on_the_grid(
            across,
            stream[0],
            [starts[e], game[e][0]],
            own[e][0],
            strongest[0],
        ),
        own[0][1].min(own[1][1]),
    ]
}

/// How far the game's pixels may be from one for one straight ahead, as a part, for the grids to
/// matter. At a hundredth they part by a quarter pixel within 25 pixels, about one degree, however
/// well they meet; a game that draws that much more than the strongest shape keeps is averaged.
const NEAR_ONE_FOR_ONE: f32 = 0.01;

/// `k`, moved so that the pixels of the game and of the stream lie on each other straight ahead,
/// along the axis that shows `window`. Half a pixel apart, each pixel of the stream would mix two
/// game pixels in the whole middle, although one is as large as the other. `game` is the texel
/// where the game's picture starts, as in [`frame_shape`], and the picture's pixels.
///
/// They lie on each other when straight ahead is a whole number of pixels further along in the
/// game's texture than in the stream. The nearest whole number decides, or its neighbour when the
/// nearest needs more than `strongest`. So k moves up or down, by less than a hundredth where it is
/// over 0.1. It stays as it is where neither number can be had.
fn on_the_grid(
    window: [f32; 2],
    stream: f32,
    [start, game]: [f32; 2],
    k: f32,
    strongest: f32,
) -> f32 {
    if k == 0.0 {
        return k;
    }
    // Whole texels at the start change nothing, and small numbers keep their last digits.
    let ahead = start.fract() + game * place(0.0, window, 0.0);
    let apart = |k| ahead - stream * place(k, window, 0.0);
    let (flat, most) = (apart(0.0), apart(strongest));
    let near = apart(k).round();
    let other = near + (apart(k) - near).signum();
    let whole = [near, other]
        .into_iter()
        .find(|d| (flat.min(most)..=flat.max(most)).contains(d));
    // Rises with k where the window reaches further to its first side, else falls.
    let on = whole.map(|d| last(strongest, |k| (apart(k) <= d) == (flat < most)));
    on.filter(|&on| (game / (stream * middle(on, window)) - 1.0).abs() <= NEAR_ONE_FOR_ONE)
        .unwrap_or(k)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The left eye of a PS VR2: left, right, top, bottom.
    const LEFT: [f32; 4] = [-1.8418, 0.9490, -1.3270, 1.3270];
    const STREAM: [f32; 2] = [2000.0, 2040.0];

    /// The curve in 64 bits, which the vector file is written from: `S(x)` and the place of `x`.
    fn reference(k: f64, window: [f64; 2], x: f64) -> [f64; 2] {
        let s = |x: f64| x / (1.0 + k * k * x * x).sqrt();
        let [first, last] = window;
        [s(x), (s(x) - s(first)) / (s(last) - s(first))]
    }

    /// Every case of the vector file: `k`, the window, and its tangents.
    fn cases() -> Vec<(f64, [f64; 2], Vec<f64>)> {
        let windows = [[-1.8418, 0.949], [-0.949, 1.8418], [-1.327, 1.327]];
        let tangents = |[first, last]: [f64; 2]| {
            let even = (0..=8).map(|i| first + (last - first) * f64::from(i) / 8.0);
            even.chain([0.0]).collect()
        };
        windows
            .into_iter()
            .flat_map(|w| [0.0, 0.25, 0.487, 0.8, 1.0].map(|k| (k, w, tangents(w))))
            .collect()
    }

    /// `clients/shared/vr-shape-vectors.json`, a row per line.
    fn vectors() -> String {
        let cases: Vec<String> = cases()
            .into_iter()
            .map(|(k, window, tangents)| {
                let rows: Vec<String> = tangents
                    .into_iter()
                    .map(|x| {
                        let [squeezed, place] = reference(k, window, x);
                        format!("      [{x:?}, {squeezed:?}, {place:?}]")
                    })
                    .collect();
                let rows = rows.join(",\n");
                format!("    {{\"k\": {k:?}, \"window\": {window:?}, \"rows\": [\n{rows}\n    ]}}")
            })
            .collect();
        let comment = "Written by pf-vr-proto's shape::tests::write_shape_vectors, in 64 bits. \
            One axis of a VR picture squeezed with k, whose window has these two edges as \
            tangents. A row is [tangent, S(tangent), place in the stream's picture].";
        let cases = cases.join(",\n");
        format!("{{\n  \"$comment\": \"{comment}\",\n  \"cases\": [\n{cases}\n  ]\n}}\n")
    }

    /// The file is what the 64-bit curve gives, and this crate's 32-bit curve reproduces it there
    /// and back. After a change to `cases`, rewrite the file with
    /// `cargo test -p pf-vr-proto write_shape_vectors -- --ignored` and review the diff.
    #[test]
    fn the_curve_reproduces_the_shared_vectors() {
        let file = include_str!("../../../../clients/shared/vr-shape-vectors.json");
        assert!(
            file == vectors(),
            "clients/shared/vr-shape-vectors.json is stale"
        );
        for (k, window, tangents) in cases() {
            let (k32, w32) = (k as f32, window.map(|edge| edge as f32));
            for x in tangents {
                let [s, u] = reference(k, window, x);
                let near = |got: f32, want: f64, by: f64| {
                    let off = (f64::from(got) - want).abs();
                    assert!(
                        off <= by,
                        "k {k}, {window:?}, tangent {x}: {got} for {want}"
                    );
                };
                near(squeezed(k32, x as f32), s, 2e-7);
                near(unsqueezed(k32, s as f32), x, 2e-6);
                near(place(k32, w32, x as f32), u, 2e-7);
                near(tangent(k32, w32, u as f32), x, 2e-6);
            }
        }
    }

    #[test]
    #[ignore = "rewrites clients/shared/vr-shape-vectors.json"]
    fn write_shape_vectors() {
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../clients/shared/vr-shape-vectors.json"
        );
        std::fs::write(file, vectors()).expect("write the vector file");
    }

    /// Shape 0 leaves every place where the flat picture has it, to the last bit.
    #[test]
    fn a_flat_picture_is_even_in_tangents() {
        for x in [-1.8418, -0.3, 0.0, 0.7, 0.949] {
            assert_eq!(squeezed(0.0, x), x);
            assert_eq!(unsqueezed(0.0, x), x);
            assert_eq!(
                place(0.0, [-1.8418, 0.949], x),
                (x + 1.8418) / (0.949 + 1.8418)
            );
        }
    }

    /// The numbers `lens-numbers.md` in the planning repository has for a PS VR2, to a thousandth.
    /// Its right eye is the mirror of its left. The strongest shape holds however large the game
    /// draws.
    #[test]
    fn a_games_size_gives_its_shape() {
        let [left, right, top, bottom] = LEFT;
        for (game, want) in [
            ([2500.0, 2550.0], [0.487, 0.565]),
            ([3000.0, 3060.0], [0.744, 0.842]),
            ([3561.0, 3390.0], [1.0, 1.0]),
        ] {
            for eye in [LEFT, [-right, -left, top, bottom]] {
                let got = shape_for(eye, STREAM, game, [1.0; 2]);
                let near = got.iter().zip(want).all(|(a, b)| (a - b).abs() <= 1e-3);
                assert!(near, "{game:?}: {got:?}");
            }
        }
        let of = |game, strongest| shape_for(LEFT, STREAM, game, strongest);
        assert_eq!(of([4362.0, 4152.0], [1.0; 2]), [1.0; 2]);
        assert_eq!(of([3561.0, 3390.0], [0.8, 0.0]), [0.8, 0.0]);
        assert_eq!(of([3000.0, 3060.0], FLAT), FLAT);
    }

    /// Straight ahead a pixel of the game is a pixel of the stream, measured on the curve itself.
    #[test]
    fn the_middle_is_one_for_one() {
        for game in [2100.0, 2500.0, 3000.0, 3500.0] {
            let k = shape_for(LEFT, STREAM, [game, 2040.0], [1.0; 2])[0];
            let window = [LEFT[0], LEFT[1]];
            let step = 0.01;
            let stream = (place(k, window, step) - place(k, window, -step)) * STREAM[0];
            let drawn = 2.0 * step / (window[1] - window[0]) * game;
            assert!(
                (stream / drawn - 1.0).abs() < 1e-4,
                "{game}: {stream} {drawn}"
            );
        }
    }

    /// A game's picture no larger than the stream's is flat, each axis for itself, and so is one
    /// whose size or window says nothing.
    #[test]
    fn a_small_picture_stays_flat() {
        let of = |eye, stream, game| shape_for(eye, stream, game, [1.0; 2]);
        assert_eq!(of(LEFT, STREAM, STREAM), FLAT);
        assert_eq!(of(LEFT, STREAM, [1000.0, 0.0]), FLAT);
        assert_eq!(of(LEFT, STREAM, [f32::NAN, -5.0]), FLAT);
        assert_eq!(of([0.5, 0.5, 0.0, 0.0], STREAM, [3000.0; 2]), FLAT);
        assert_eq!(of(LEFT, [0.0; 2], [0.0; 2]), FLAT);
        let [x, y] = of(LEFT, STREAM, [2000.0, 2550.0]);
        assert_eq!(x, 0.0);
        assert!((y - 0.565).abs() <= 5e-4);
    }

    #[test]
    fn a_shape_is_two_numbers_from_0_to_1() {
        assert!(is_shape(&FLAT) && is_shape(&[1.0, 0.3]));
        for bad in [-0.01, 1.01, f32::NAN, f32::INFINITY] {
            assert!(!is_shape(&[bad, 0.0]) && !is_shape(&[0.0, bad]), "{bad}");
        }
    }

    const RIGHT: [f32; 4] = [-LEFT[1], -LEFT[0], LEFT[2], LEFT[3]];

    /// How far apart the two grids lie straight ahead, in pixels, from 0 to a half, for a picture
    /// of `game` pixels that starts at texel `start`.
    fn off_the_grid(eye: [f32; 4], [start, game]: [f32; 2], k: f32) -> f32 {
        let window = [eye[0], eye[1]];
        let apart = start + game * place(0.0, window, 0.0) - STREAM[0] * place(k, window, 0.0);
        (apart - apart.round()).abs()
    }

    /// The full size over the root of 1.5, even. A flat session names the stream's own size,
    /// whatever its window.
    #[test]
    fn a_driver_names_the_size_its_strongest_shape_needs() {
        let of = |strongest| named_size([LEFT, RIGHT], [2000, 2040], strongest);
        assert_eq!(of([0.8, 0.8]), [2546, 2430]);
        assert_eq!(of([1.0, 1.0]), [2908, 2768]);
        assert_eq!(of([0.8, 0.0]), [2546, 2040]);
        assert_eq!(of([0.2, 0.2]), [2000, 2040], "under what SteamVR adds");
        for eye in [
            LEFT,
            [0.0; 4],
            [1.0, -1.0, 2.0, 2.0],
            [-1e38, 1e38, -1.0, 1.0],
        ] {
            assert_eq!(
                named_size([eye; 2], [2001, 33], FLAT),
                [2001, 33],
                "{eye:?}"
            );
        }
        // The eye that needs more pixels decides.
        let narrow = [-1.0, 0.8, -1.0, 1.0];
        assert_eq!(
            named_size([narrow, RIGHT], [2000, 2040], [1.0; 2]),
            [2908, 2768]
        );
    }

    /// The design's numbers. One k serves both eyes, and a game a few pixels larger than the
    /// strongest shape keeps meets the stream's grid too.
    #[test]
    fn the_grids_meet_straight_ahead() {
        for (game, strongest, want) in [
            (2448.0, 1.0, 0.4556),
            (3118.0, 0.8, 0.7990),
            (3118.0, 1.0, 0.7990),
            (3561.0, 1.0, 0.9961),
            (3564.0, 1.0, 0.9963),
            (3570.0, 1.0, 0.9965),
        ] {
            let [k, _] = frame_shape(
                [LEFT, RIGHT],
                STREAM,
                [[game, 2040.0]; 2],
                [0.0; 2],
                [strongest; 2],
            );
            assert!((k - want).abs() < 1e-4 && k <= strongest, "{game}: {k}");
            for eye in [LEFT, RIGHT] {
                let off = off_the_grid(eye, [0.0, game], k);
                assert!(off < 0.01, "{game}: {off} of a pixel off");
            }
        }
        // The k that is one for one alone is half a pixel off there.
        let alone = shape_for(LEFT, STREAM, [3561.0, 2040.0], [1.0; 2])[0];
        assert!(off_the_grid(LEFT, [0.0, 3561.0], alone) > 0.4);
    }

    /// The part of a texture that fills the window may start inside a texel and end inside one, in
    /// a game with its own field of view. The right eye's part is the left one's, mirrored in a
    /// texture of 4000 texels, or the game draws both from right to left.
    #[test]
    fn the_grids_meet_in_a_part_of_a_texture() {
        for start in [0.5, 0.25, 203.87, 441.3] {
            for game in [2448.7, 3118.4, 3500.0] {
                let right = 4000.0 - start - game;
                for starts in [[start, right], [-start - game, -right - game]] {
                    let game = [[game, 2040.0]; 2];
                    let [k, _] = frame_shape([LEFT, RIGHT], STREAM, game, starts, [1.0; 2]);
                    for (eye, start) in [LEFT, RIGHT].into_iter().zip(starts) {
                        let off = off_the_grid(eye, [start, game[0][0]], k);
                        assert!(off < 0.01, "{game:?} from {starts:?}: {off} of a pixel off");
                    }
                }
            }
        }
    }

    /// At every width from the stream's up, k stays at or under the strongest and moves by under a
    /// hundredth. The weakest shapes move further, as their k does less.
    #[test]
    fn the_grid_moves_k_a_little() {
        for (strongest, eyes) in [
            (0.8, [LEFT, RIGHT]),
            (1.0, [LEFT, RIGHT]),
            (1.0, [RIGHT, LEFT]),
        ] {
            let full = STREAM[0] * middle(strongest, [LEFT[0], LEFT[1]]);
            for game in 2001..=4400 {
                let game = game as f32;
                let size = [[game, 2040.0]; 2];
                let [k, _] = frame_shape(eyes, STREAM, size, [0.0; 2], [strongest; 2]);
                let alone = shape_for(LEFT, STREAM, [game, 2040.0], [strongest; 2])[0];
                assert!((0.0..=strongest).contains(&k), "{game}: {k}");
                assert!(
                    (k - alone).abs() < 0.01 || k.max(alone) < 0.1,
                    "{game}: {k}"
                );
                for eye in eyes.iter().filter(|_| game < full * 1.005) {
                    assert!(off_the_grid(*eye, [0.0, game], k) < 0.01, "{game}: {k}");
                }
            }
        }
        // A much larger game is averaged anyway and keeps the strongest shape.
        let of = |game| frame_shape([LEFT, RIGHT], STREAM, [game; 2], [0.0; 2], [1.0; 2]);
        assert_eq!(of([4362.0, 4152.0]), [1.0; 2]);
        assert_eq!(of(STREAM), FLAT);
    }

    /// Two eyes that are no mirror images, by window or by size: the one that is one for one first
    /// picks, on each axis. A window as wide to both sides has no k that moves the grid.
    #[test]
    fn neither_eye_is_drawn_larger_than_one_for_one() {
        let other = [-1.0, 1.3, -1.0, 1.2];
        for (eyes, game) in [
            ([LEFT, other], [[2500.0, 2550.0]; 2]),
            ([other, LEFT], [[2500.0, 2550.0]; 2]),
            ([LEFT, RIGHT], [[3000.0, 2300.0], [2400.0, 3000.0]]),
        ] {
            let got = frame_shape(eyes, STREAM, game, [0.0; 2], [1.0; 2]);
            let own = [0, 1].map(|e| shape_for(eyes[e], STREAM, game[e], [1.0; 2]));
            let weaker = [0, 1].map(|axis| own[0][axis].min(own[1][axis]));
            assert!((got[0] - weaker[0]).abs() < 0.01, "{got:?}, {own:?}");
            assert_eq!(got[1], weaker[1]);
        }
        let even = [-1.327, 1.327, -1.327, 1.327];
        for game in [2500.0, 2501.0] {
            let got = frame_shape([even; 2], STREAM, [[game; 2]; 2], [0.0; 2], [1.0; 2]);
            let alone = shape_for(even, STREAM, [game; 2], [1.0; 2]);
            assert!((got[0] - alone[0]).abs() < 0.02, "{game}: {got:?}");
        }
    }

    /// A link lets every one of these through.
    #[test]
    fn a_window_without_straight_ahead_can_not_be_squeezed() {
        assert!(is_window(LEFT) && is_window(RIGHT));
        for axis in [0, 2] {
            for bad in [
                [0.0, 0.0],
                [0.5, 0.5],
                [0.2, 1.8],
                [1.0, -1.0],
                [-1.0, 0.0],
                [-1.0, 5000.0],
                [-1e38, 1e38],
                [f32::NAN, 1.0],
            ] {
                let mut eye = LEFT;
                eye[axis..axis + 2].copy_from_slice(&bad);
                assert!(!is_window(eye), "{eye:?}");
            }
        }
    }
}
