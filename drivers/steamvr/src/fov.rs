//! Where the headset's field of view lies in a layer that was drawn with another one. Edges are
//! tangents: how far to the side an edge is at one metre ahead. A pixel shows at the angle it was
//! drawn for, so a wider picture is cut to the headset's window.

/// How far an edge may lie from the headset's and still count as the same: about a pixel of a
/// 4000-pixel eye, and more than a matrix loses to rounding.
const NEAR: f32 = 1e-3;
/// The same for a part that a game names in its bounds, which it may round to whole texels. On a
/// texture 400 pixels wide, one texel of a window 4.0 wide is this much; real ones are larger.
const TEXELS: f32 = 1e-2;

/// Whether each edge of `a` lies within `by` of the same edge of `b`.
fn near(a: [f32; 4], b: [f32; 4], by: f32) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= by)
}

/// The region of the texture (uMin, vMin, uMax, vMax) that fills the headset's window, for a layer
/// drawn with the matrix `m` into the region `b`. `headset` is left, right, top, bottom as
/// `SessionStart::projection` holds them, top negative. A layer whose `b` already fills the
/// headset's window gets it back, bit for bit. `None`: `m` is no projection the headset sees a
/// part of.
///
/// A picture narrower than the window gets a region past `b`; the sampler then repeats the edge
/// pixels around it, or shows the texture beside `b`.
pub fn place(m: &[[f32; 4]; 4], headset: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    let zero = |v: f32| v.abs() <= NEAR;
    let ahead = zero(m[3][0]) && zero(m[3][1]) && zero(m[3][2] + 1.0) && zero(m[3][3]);
    if !(ahead && zero(m[0][1]) && zero(m[1][0]) && m[0][0] > 0.0 && m[1][1] > 0.0) {
        return None;
    }
    // Each window as left, up, right, down, in the order of `b`.
    let game = [
        (m[0][2] - 1.0) / m[0][0],
        (m[1][2] + 1.0) / m[1][1],
        (m[0][2] + 1.0) / m[0][0],
        (m[1][2] - 1.0) / m[1][1],
    ];
    let window = [headset[0], -headset[2], headset[1], -headset[3]];
    let (width, height) = (game[2] - game[0], game[1] - game[3]);
    let sized = |v: f32| (0.1..=20.0).contains(&v);
    let overlap = game[0].max(window[0]) < game[2].min(window[2])
        && game[3].max(window[3]) < game[1].min(window[1]);
    let shown = sized(window[2] - window[0]) && sized(window[1] - window[3]);
    if !(sized(width) && sized(height) && shown && overlap) {
        return None;
    }
    // A game may draw wide and name the headset's part in `b`: then `m` spans the whole texture,
    // or the half of it that holds this eye.
    let named = |from: f32, size: f32| {
        let across = |v: f32, first: f32, last: f32| if first < last { v } else { 1.0 - v };
        let x = |v: f32| game[0] + across((v - from) / size, b[0], b[2]) * width;
        let y = |v: f32| game[1] - across(v, b[1], b[3]) * height;
        let part = [x(b[0]), y(b[1]), x(b[2]), y(b[3])];
        near(part, window, TEXELS) && !near(part, game, NEAR)
    };
    let half = [0.0, 0.5]
        .into_iter()
        .find(|h| (*h..=h + 0.5).contains(&b[0]) && (*h..=h + 0.5).contains(&b[2]));
    if near(game, window, NEAR) || named(0.0, 1.0) || half.is_some_and(|h| named(h, 0.5)) {
        return Some(b);
    }
    let u = |x: f32| b[0] + (x - game[0]) / width * (b[2] - b[0]);
    let v = |y: f32| b[1] + (game[1] - y) / height * (b[3] - b[1]);
    Some([u(window[0]), v(window[1]), u(window[2]), v(window[3])])
}

/// The regions both eyes show, and what the log says of the field of view. `own` is what
/// [`place`] gave each eye for its `bounds`; one eye without a region leaves both as they are, so
/// the two never disagree.
pub fn pair(own: [Option<[f32; 4]>; 2], bounds: [[f32; 4]; 2]) -> ([[f32; 4]; 2], &'static str) {
    match own {
        [Some(l), Some(r)] if [l, r] == bounds => (bounds, "fits the headset's"),
        [Some(l), Some(r)] => ([l, r], "is its own"),
        _ => (bounds, "makes no sense"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
    const FLIPPED: [f32; 4] = [0.0, 1.0, 1.0, 0.0];
    /// The PS VR2's eyes: 61.5° out, 43.5° in, 53° up and down.
    const LEFT: [f32; 4] = [-1.842, 0.949, -1.327, 1.327];
    const RIGHT: [f32; 4] = [-0.949, 1.842, -1.327, 1.327];
    /// Uneven on all four sides: 0.9 up, 1.4 down.
    const UNEVEN: [f32; 4] = [-1.5, 0.8, -0.9, 1.4];

    /// Valve's recipe on the `IVRSystem::GetProjectionRaw` page, near 0.1 and far 100, for an eye
    /// that sees `up` above and `down` below straight ahead.
    fn valve(left: f32, right: f32, up: f32, down: f32) -> [[f32; 4]; 4] {
        let (top, bottom) = (-down, up);
        let (idx, idy) = (1.0 / (right - left), 1.0 / (bottom - top));
        let (sx, sy, idz) = (right + left, bottom + top, 1.0 / (100.0 - 0.1));
        [
            [2.0 * idx, 0.0, sx * idx, 0.0],
            [0.0, 2.0 * idy, sy * idy, 0.0],
            [0.0, 0.0, -100.0 * idz, -100.0 * 0.1 * idz],
            [0.0, 0.0, -1.0, 0.0],
        ]
    }

    fn of(h: [f32; 4]) -> [[f32; 4]; 4] {
        valve(h[0], h[1], -h[2], h[3])
    }

    fn close(a: [f32; 4], b: [f32; 4]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
    }

    /// Over a grid of the headset's window, the texture's pixel that shows at an angle is the one
    /// the matrix draws at that angle.
    fn angles_hold(m: &[[f32; 4]; 4], h: [f32; 4], b: [f32; 4]) {
        let s = place(m, h, b).unwrap();
        for i in 0..=8 {
            for k in 0..=8 {
                let (x, y) = (i as f32 / 8.0, k as f32 / 8.0);
                let ray = [
                    h[0] + x * (h[1] - h[0]),
                    -h[2] - y * (h[3] - h[2]),
                    -1.0,
                    1.0,
                ];
                let row = |r: usize| (0..4).map(|c| m[r][c] * ray[c]).sum::<f32>();
                let drawn = [(1.0 + row(0) / row(3)) / 2.0, (1.0 - row(1) / row(3)) / 2.0];
                let want = [0, 1].map(|a| b[a] + drawn[a] * (b[a + 2] - b[a]));
                let shown = [s[0] + x * (s[2] - s[0]), s[1] + y * (s[3] - s[1])];
                let off = (want[0] - shown[0]).abs().max((want[1] - shown[1]).abs());
                assert!(off < 1e-4, "at {x} {y}: {want:?}, not {shown:?}");
            }
        }
    }

    #[test]
    fn the_headsets_own_window_keeps_its_bounds() {
        for h in [LEFT, RIGHT, UNEVEN] {
            for b in [WHOLE, FLIPPED, [0.0, 0.0, 0.5, 1.0], [0.5, 1.0, 1.0, 0.0]] {
                let mut m = of(h);
                assert_eq!(place(&m, h, b), Some(b));
                m[0][0] = m[0][0].next_up();
                m[1][2] = m[1][2].next_down();
                assert_eq!(place(&m, h, b), Some(b));
            }
        }
    }

    #[test]
    fn a_wider_and_a_narrower_picture_keep_straight_ahead_in_their_middle() {
        let (wide, narrow) = (valve(-2.0, 2.0, 1.5, 1.5), valve(-0.8, 0.8, 0.8, 0.8));
        let at = |m, h, b| place(m, h, b).unwrap();
        assert!(close(at(&wide, LEFT, WHOLE), [0.040, 0.058, 0.737, 0.942]));
        assert!(close(at(&wide, RIGHT, WHOLE), [0.263, 0.058, 0.960, 0.942]));
        assert!(close(
            at(&wide, LEFT, FLIPPED),
            [0.040, 0.942, 0.737, 0.058]
        ));
        assert!(close(
            at(&narrow, LEFT, WHOLE),
            [-0.651, -0.329, 1.093, 1.329]
        ));
        assert!(close(
            at(&narrow, RIGHT, WHOLE),
            [-0.093, -0.329, 1.651, 1.329]
        ));
        for (m, h) in [
            (&wide, LEFT),
            (&wide, RIGHT),
            (&narrow, LEFT),
            (&narrow, RIGHT),
        ] {
            let s = at(m, h, WHOLE);
            let ahead = s[0] - h[0] / (h[1] - h[0]) * (s[2] - s[0]);
            assert!((ahead - 0.5).abs() < 1e-5, "{ahead}");
        }
    }

    #[test]
    fn each_angle_shows_the_pixel_drawn_for_it() {
        for m in [valve(-1.1, 1.9, 1.3, 0.7), valve(-2.5, 1.2, 1.1, 2.0)] {
            for h in [LEFT, RIGHT, UNEVEN] {
                for b in [WHOLE, FLIPPED, [0.0, 0.0, 0.5, 1.0], [0.5, 0.1, 1.0, 0.9]] {
                    angles_hold(&m, h, b);
                }
            }
        }
    }

    #[test]
    fn no_projection_places_nothing() {
        let good = valve(-2.0, 1.5, 1.5, 1.2);
        assert!(place(&good, LEFT, WHOLE).is_some());
        let with = |r: usize, c: usize, v: f32| {
            let mut m = good;
            m[r][c] = v;
            m
        };
        let turned = std::array::from_fn(|r| std::array::from_fn(|c| good[c][r]));
        let one = std::array::from_fn(|r| std::array::from_fn(|c| f32::from(u8::from(r == c))));
        let mut bad = vec![[[0.0; 4]; 4], one, turned, valve(3.0, 4.0, 1.0, 1.0)];
        bad.extend([
            with(0, 0, -0.5),
            with(1, 1, -0.5),
            with(3, 2, 1.0),
            with(0, 1, 0.1),
        ]);
        for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX] {
            for (r, c) in [(0, 0), (0, 2), (1, 1), (1, 2), (3, 2), (3, 3)] {
                bad.push(with(r, c, v));
            }
        }
        for m in bad {
            assert_eq!(place(&m, LEFT, WHOLE), None, "{m:?}");
        }
        for h in [
            [0.0; 4],
            [f32::NAN; 4],
            [-1e38, 1e38, -1.0, 1.0],
            [1.0, -1.0, -1.0, 1.0],
        ] {
            assert_eq!(place(&good, h, WHOLE), None, "{h:?}");
        }
    }

    #[test]
    fn both_eyes_are_placed_or_neither() {
        let (l, r) = ([0.1, 0.0, 0.7, 1.0], [0.3, 0.0, 0.9, 1.0]);
        let bounds = [WHOLE, FLIPPED];
        assert_eq!(pair([Some(l), Some(r)], bounds), ([l, r], "is its own"));
        assert_eq!(
            pair([Some(WHOLE), Some(r)], bounds),
            ([WHOLE, r], "is its own")
        );
        assert_eq!(
            pair([Some(l), Some(FLIPPED)], bounds),
            ([l, FLIPPED], "is its own")
        );
        for own in [[None, Some(r)], [Some(l), None], [None, None]] {
            assert_eq!(pair(own, bounds), (bounds, "makes no sense"));
        }
        assert_eq!(
            pair(bounds.map(Some), bounds),
            (bounds, "fits the headset's")
        );
    }

    #[test]
    fn a_game_that_cuts_with_its_bounds_is_not_cut_twice() {
        let wide = valve(-2.0, 2.0, 1.5, 1.5);
        for h in [LEFT, RIGHT] {
            for whole in [WHOLE, FLIPPED] {
                let own = place(&wide, h, whole).unwrap();
                assert_eq!(place(&wide, h, own), Some(own));
            }
        }
        // Side by side in one texture, each eye is cut inside its own half, and once.
        let half = place(&wide, LEFT, [0.0, 0.0, 0.5, 1.0]).unwrap();
        assert!(close(half, [0.020, 0.058, 0.368, 0.942]), "{half:?}");
        assert_eq!(place(&wide, LEFT, half), Some(half));
        let half = place(&wide, RIGHT, [0.5, 0.0, 1.0, 1.0]).unwrap();
        assert!(close(half, [0.632, 0.058, 0.980, 0.942]), "{half:?}");
        assert_eq!(place(&wide, RIGHT, half), Some(half));
    }

    #[test]
    fn bounds_rounded_to_texels_still_name_the_headsets_part() {
        let wide = valve(-2.0, 2.0, 1.5, 1.5);
        for h in [LEFT, RIGHT] {
            for (from, eyes) in [(0.0, 1.0), (0.0, 2.0), (0.5, 2.0)] {
                let own = place(&wide, h, [from, 0.0, from + 1.0 / eyes, 1.0]).unwrap();
                for size in 1500..=4000 {
                    let (w, t) = (size as f32 * eyes, size as f32);
                    let nearest = [own[0] * w, own[1] * t, own[2] * w, own[3] * t].map(f32::round);
                    let outward = [
                        (own[0] * w).floor(),
                        (own[1] * t).floor(),
                        (own[2] * w).ceil(),
                        (own[3] * t).ceil(),
                    ];
                    for r in [nearest, outward] {
                        let b = [r[0] / w, r[1] / t, r[2] / w, r[3] / t];
                        assert_eq!(place(&wide, h, b), Some(b), "{size} {eyes}");
                        let b = [b[0], b[3], b[2], b[1]];
                        assert_eq!(place(&wide, h, b), Some(b), "{size} {eyes} flipped");
                    }
                }
            }
        }
        // A part 0.03 beside the headset's window is another one.
        let own = place(&wide, LEFT, WHOLE).unwrap();
        let beside = [own[0] + 0.03 / 4.0, own[1], own[2] + 0.03 / 4.0, own[3]];
        assert_ne!(place(&wide, LEFT, beside), Some(beside));
        // Bounds that name no part leave a small difference to the mapping.
        let off = valve(LEFT[0] - 0.005, LEFT[1], -LEFT[2], LEFT[3]);
        for b in [WHOLE, FLIPPED, [0.0, 0.0, 0.5, 1.0]] {
            assert_ne!(place(&off, LEFT, b).unwrap(), b);
        }
    }
}
