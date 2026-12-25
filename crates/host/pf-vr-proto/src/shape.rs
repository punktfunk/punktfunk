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
    let [first, last] = window;
    // Grows with k, from 1 at k = 0.
    let middle = |k| (last - first) / (squeezed(k, last) - squeezed(k, first));
    if middle(strongest) <= scale {
        return strongest;
    }
    let (mut low, mut high) = (0.0, strongest);
    for _ in 0..f32::MANTISSA_DIGITS {
        let k = (low + high) / 2.0;
        match middle(k) <= scale {
            true => low = k,
            false => high = k,
        }
    }
    low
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
}
