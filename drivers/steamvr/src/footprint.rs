//! What `shaders/blend.frag` does with one pixel of the stream, on the processor: the reference
//! that the test on a GPU (`present/on_gpu.rs`) compares the shader's pixels with.
//!
//! A pixel's footprint is the upright rectangle of a layer's texels that the curve puts under it.
//! The pixel gets the mean light of the footprint, each texel by the part of it inside. So a thin
//! line leaves the same light in the stream wherever it stands, and does not flicker as it moves.
//! The names are the shader's.

use crate::colour::{blend, srgb_decode};
use crate::squeeze::Squeeze;

/// The most texels of a footprint that are read along one axis.
const TEXELS: f32 = 16.0;
const INSET: f32 = 0.5 + 1.0 / 512.0;

/// A layer's texture for one eye, as the sampler gives it: light, or sRGB codes.
pub struct Picture {
    pub size: [usize; 2],
    pub texels: Vec<[f32; 4]>,
    pub codes: bool,
}

impl Picture {
    /// The texel at a place that may lie past the edge, which repeats.
    fn texel(&self, [x, y]: [f32; 2]) -> [f32; 4] {
        let [w, h] = self.size;
        let (x, y) = (
            (x.max(0.0) as usize).min(w - 1),
            (y.max(0.0) as usize).min(h - 1),
        );
        self.texels[y * w + x]
    }

    /// A bilinear read at `at`, in texels.
    fn read(&self, at: [f32; 2]) -> [f32; 4] {
        let corner = at.map(|v| (v - 0.5).floor());
        let part = [0, 1].map(|a| at[a] - 0.5 - corner[a]);
        let mix = |p: [f32; 4], q: [f32; 4], t: f32| [0, 1, 2, 3].map(|c| p[c] + (q[c] - p[c]) * t);
        let row = |y: f32| {
            let of = |x: f32| self.texel([corner[0] + x, corner[1] + y]);
            mix(of(0.0), of(1.0), part[0])
        };
        mix(row(0.0), row(1.0), part[1])
    }

    fn light(&self, t: [f32; 4]) -> [f32; 4] {
        match self.codes {
            true => [
                srgb_decode(t[0]),
                srgb_decode(t[1]),
                srgb_decode(t[2]),
                t[3],
            ],
            false => t,
        }
    }
}

/// The way back through the curve along axis `a`, in the eye's part of the block.
pub fn flat_place(s: &Squeeze, eye: usize, a: usize, u: f32) -> f32 {
    let (flat, curve) = (s.flat_window[eye], s.curve_window[eye]);
    let p = curve[a] + u * curve[a + 2];
    ((p / (1.0 - s.k_squared[a] * p * p).sqrt() - flat[a]) * flat[a + 2]).clamp(0.0, 1.0)
}

/// Read `i` of the footprint from `a` to `b`: where it stands and its part of the footprint.
fn take(a: f32, b: f32, i: f32, both: f32) -> [f32; 2] {
    if b - a <= 1.0 {
        return [0.5 * (a + b), if i == 0.0 { 1.0 } else { 0.0 }];
    }
    let stride = both.max((b - a.floor()) * both / TEXELS);
    let first = a.floor() + (i * stride).floor();
    let one = (b.min(first + 1.0) - a.max(first)).max(0.0);
    let two = match both < 2.0 {
        true => 0.0,
        false => (b.min(first + 2.0) - a.max(first + 1.0)).max(0.0),
    };
    [first + 0.5 + two / (one + two).max(1e-6), one + two]
}

/// Every read of the footprint, as the shader's loop takes them.
pub fn takes(a: f32, b: f32, both: f32) -> Vec<[f32; 2]> {
    let reads = (0..(TEXELS / both) as u32).map(|i| take(a, b, i as f32, both));
    reads.take_while(|r| r[1] > 0.0).collect()
}

/// The texels of one axis of a footprint: of the stream's pixel `pixel` in a layer whose `region`
/// (first, last) of `size` texels fills the eye's window.
pub fn footprint(s: &Squeeze, eye: usize, a: usize, region: [f32; 2], pixel: f32) -> [f32; 2] {
    let edge = |p: f32| {
        let u = flat_place(s, eye, a, p / s.stream[a]);
        region[0] * (1.0 - u) + region[1] * u
    };
    let (p, q) = (edge(pixel), edge(pixel + 1.0));
    [p.min(q), p.max(q)]
}

/// Texels with no pattern, for the tests: 256 steps from 0 to 1.
pub fn noise(x: usize, y: usize) -> [f32; 4] {
    let hash = |c: usize| (x * 7919 + y * 104_729 + c * 1299).wrapping_mul(2_654_435_761) >> 7;
    [0, 1, 2, 3].map(|c| (hash(c) % 256) as f32 / 255.0)
}

/// One layer of a draw for one eye: its picture and its region (uMin, vMin, uMax, vMax).
pub type Layer<'a> = (&'a Picture, [f32; 4]);

/// `wider`: see [`light`].
fn mean(
    s: &Squeeze,
    eye: usize,
    n: usize,
    (picture, bounds): Layer,
    pixel: [f32; 2],
    wider: [f32; 2],
) -> [f32; 4] {
    let size = picture.size.map(|v| v as f32);
    let both = if n > 0 || picture.codes { 1.0 } else { 2.0 };
    let axis = |a: usize| {
        let region = [bounds[a] * size[a], bounds[a + 2] * size[a]];
        let [from, to] = footprint(s, eye, a, region, pixel[a]);
        let low = region[0].min(region[1]).floor() + INSET;
        let high = region[0].max(region[1]).ceil() - INSET;
        let mut reads = takes(from, to + wider[a] * size[a], both);
        reads
            .iter_mut()
            .for_each(|r| r[0] = r[0].min(high).max(low));
        reads
    };
    let (across, down) = (axis(0), axis(1));
    let (mut light, mut alpha, mut whole) = ([0.0; 3], 0.0, 0.0);
    for y in &down {
        for x in &across {
            let t = picture.light(picture.read([x[0], y[0]]));
            let part = x[1] * y[1];
            let covers = if n == 0 {
                part
            } else {
                part * t[3].clamp(0.0, 1.0)
            };
            light = [0, 1, 2].map(|c| light[c] + covers * t[c]);
            alpha += covers;
            whole += part;
        }
    }
    let [r, g, b] = light.map(|v| v / f32::max(alpha, 1e-6));
    [r, g, b, alpha / f32::max(whole, 1e-6)]
}

/// The light of pixel `pixel` of `eye`, every layer over the ones before it. `wider` is what each
/// footprint gets on top, across and down, as a part of the layer's texture. A GPU rounds a
/// footprint of about one texel to either side of one, where codes are read in another way.
pub fn light(
    s: &Squeeze,
    eye: usize,
    layers: &[Layer],
    pixel: [u32; 2],
    wider: [f32; 2],
) -> [f32; 3] {
    let pixel = pixel.map(|v| v as f32);
    let own = layers.iter().enumerate().map(|(n, &(picture, bounds))| {
        if s.once == 0 {
            return mean(s, eye, n, (picture, bounds), pixel, wider);
        }
        let at = [0, 1].map(|a| {
            let u = (pixel[a] + 0.5) / s.stream[a];
            (bounds[a] * (1.0 - u) + bounds[a + 2] * u) * picture.size[a] as f32
        });
        picture.light(picture.read(at))
    });
    blend(&own.collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::squeeze::tests::{shape_of, view, whole};
    use crate::squeeze::{Scene, View};
    use pf_vr_proto::shape::{tangent, Shape, FLAT};

    const WHOLE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

    /// The shape of a game's picture of `game` pixels an eye, and the numbers that draw it.
    fn drawn(strongest: Shape, game: [f32; 2]) -> (View, Shape, Squeeze) {
        let v = view(strongest);
        let shape = shape_of(v, whole(game));
        (v, shape, v.squeeze(shape))
    }

    /// The shader's way back is the shared curve's, for each pixel's edge of both eyes.
    #[test]
    fn the_way_back_is_the_shared_curves() {
        for shape in [FLAT, [0.487, 0.565], [0.799, 0.8], [1.0, 1.0], [0.0, 1.0]] {
            let v = view([1.0; 2]);
            let s = v.squeeze(shape);
            for (eye, a) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let window = [v.eyes[eye][2 * a], v.eyes[eye][2 * a + 1]];
                for pixel in 0..=v.stream[a] as u32 {
                    let u = pixel as f32 / v.stream[a];
                    let want = (tangent(shape[a], window, u) - window[0]) / (window[1] - window[0]);
                    let got = flat_place(&s, eye, a, u);
                    // 2e-6 of the largest game is under a hundredth of its pixels.
                    assert!((got - want).abs() < 2e-6, "{shape:?} at {u}: {got}, {want}");
                }
            }
        }
    }

    /// How much of the light of each texel of an axis reaches the stream, for the footprints
    /// `prints`: 1 is all of it. A read spreads its part over the two texels it stands between.
    fn kept(prints: impl Iterator<Item = [f32; 2]>, texels: usize, both: f32) -> Vec<f32> {
        let mut kept = vec![0.0; texels];
        for [a, b] in prints {
            let reads = takes(a, b, both);
            let whole: f32 = reads.iter().map(|r| r[1]).sum();
            for [at, part] in reads {
                let first = (at - 0.5).floor();
                let two = at - 0.5 - first;
                for (texel, share) in [(first, 1.0 - two), (first + 1.0, two)] {
                    if let Some(k) = kept.get_mut(texel as usize).filter(|_| texel >= 0.0) {
                        *k += share * part / whole * (b - a);
                    }
                }
            }
        }
        kept
    }

    /// A line one texel wide keeps its light to a hundredth, through even footprints of every size
    /// a session has, moved in steps of a twentieth of a texel, and through the real ones of both
    /// eyes at the sizes games draw. One bilinear read a pixel would let it swing by a quarter.
    #[test]
    fn a_thin_line_keeps_its_light() {
        const LINE: usize = 60;
        for both in [1.0, 2.0] {
            for size in [
                1.0, 1.0023, 1.22, 1.25, 1.78, 2.0, 2.62, 4.0, 4.59, 9.2, 11.27, 14.9,
            ] {
                for step in 0..400 {
                    let from = step as f32 / 20.0;
                    let pixels = (0..120).map(|i| [0, 1].map(|e| from + (i + e) as f32 * size));
                    let light = kept(pixels, 200, both)[LINE];
                    assert!((light - 1.0).abs() < 0.01, "{size} from {from}: {light}");
                }
            }
            for (strongest, game) in [
                ([1.0; 2], [2448.0, 2496.0]),
                ([0.8; 2], [3118.0, 2976.0]),
                ([1.0; 2], [3561.0, 3390.0]),
                ([1.0; 2], [4362.0, 4152.0]),
                ([0.0, 1.0], [2546.0, 3000.0]),
            ] {
                let (v, _, s) = drawn(strongest, game);
                for (eye, a) in [(0, 0), (0, 1), (1, 0)] {
                    let prints = (0..v.stream[a] as u32)
                        .map(|pixel| footprint(&s, eye, a, [0.0, game[a]], pixel as f32));
                    for (texel, light) in kept(prints, game[a] as usize, both).iter().enumerate() {
                        assert!(
                            (light - 1.0).abs() < 0.01,
                            "{game:?} {eye} {a} {texel}: {light}"
                        );
                    }
                }
            }
        }
    }

    /// Numbers no session may have still give few reads, and each of them stands inside its
    /// footprint. Up to 15 texels wide a footprint is read whole.
    #[test]
    fn a_footprint_has_few_reads() {
        for (both, most) in [(1.0, 16), (2.0, 8)] {
            for (from, size) in [
                (0.3, 15.0),
                (7.9, 40.0),
                (0.0, 1e4),
                (-900.5, 1e9),
                (0.0, 1e38),
            ] {
                let reads = takes(from, from + size, both);
                assert!(
                    !reads.is_empty() && reads.len() <= most,
                    "{size}: {}",
                    reads.len()
                );
                let inside = |r: &[f32; 2]| (from - 1.0..=from + size + 1.0).contains(&r[0]);
                assert!(reads.iter().all(inside), "{size}");
                let whole: f32 = reads.iter().map(|r| r[1]).sum();
                assert_eq!((whole - size).abs() < 1e-3, size <= 15.0, "{size}: {whole}");
            }
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert!(takes(0.0, bad, both).len() <= most);
                assert!(takes(bad, 5.0, both).len() <= most);
            }
        }
    }

    /// The reads of a pixel at the sizes games draw, the product of both axes' reads: few in the
    /// mean, and no footprint reaches the cap. Texels read one by one take about three times the
    /// reads of pairs.
    #[test]
    fn a_pixel_takes_few_reads() {
        for (strongest, game, pairs, singles) in [
            ([0.8; 2], [3118.0, 2976.0], (2.0, 8), (6.3, 28)),
            ([1.0; 2], [3561.0, 3390.0], (2.4, 15), (7.5, 60)),
            ([1.0; 2], [4362.0, 4152.0], (3.2, 24), (9.7, 84)),
        ] {
            let (v, shape, s) = drawn(strongest, game);
            for (both, (mean, worst)) in [(2.0, pairs), (1.0, singles)] {
                let reads = [0, 1].map(|a| {
                    let count = |pixel| {
                        let [from, to] = footprint(&s, 0, a, [0.0, game[a]], pixel as f32);
                        assert!(to - from <= TEXELS - 1.0);
                        takes(from, to, both).len()
                    };
                    let all: Vec<usize> = (0..v.stream[a] as u32).map(count).collect();
                    let sum: usize = all.iter().sum();
                    (
                        sum as f32 / all.len() as f32,
                        all.into_iter().max().unwrap(),
                    )
                });
                let (got, most) = (reads[0].0 * reads[1].0, reads[0].1 * reads[1].1);
                println!(
                    "{game:?}, shape {shape:?}, {both} texels a read: {got:.2}, at most {most}"
                );
                assert!(got <= mean && most <= worst, "{game:?}: {got}, {most}");
            }
        }
    }

    /// Straight ahead a pixel of the stream shows one pixel of the game and nothing of the next,
    /// in both eyes. This is where the eye looks longest. The last game has its own field of view:
    /// the part of its texture that fills the window starts inside a texel.
    #[test]
    fn straight_ahead_each_pixel_shows_one_of_the_games() {
        const ALL: [f32; 2] = [0.0, 1.0];
        for (strongest, game, [first, last]) in [
            ([1.0; 2], [2448.0, 2496.0], ALL),
            ([0.8; 2], [3118.0, 2976.0], ALL),
            ([1.0; 2], [3561.0, 3390.0], ALL),
            ([1.0; 2], [3564.0, 3390.0], ALL),
            ([1.0; 2], [4000.0, 3390.0], [0.1001, 0.9702]),
        ] {
            let v = view(strongest);
            let regions = [[first, 0.0, last, 1.0], [1.0 - last, 0.0, 1.0 - first, 1.0]];
            let s = v.squeeze(shape_of(v, Scene::of(regions.map(|r| (game, r)))));
            for (eye, a) in [(0, 0), (0, 1), (1, 0)] {
                let region = [regions[eye][a] * game[a], regions[eye][a + 2] * game[a]];
                let window = [v.eyes[eye][2 * a], v.eyes[eye][2 * a + 1]];
                let shape = s.k_squared[a].sqrt();
                let ahead = pf_vr_proto::shape::place(shape, window, 0.0) * v.stream[a];
                for pixel in -20..20 {
                    let pixel = ahead.floor() + pixel as f32;
                    let [from, to] = footprint(&s, eye, a, region, pixel);
                    let off = (from - from.round()).abs().max((to - to.round()).abs());
                    assert!(off < 0.1, "{game:?} {eye} {a}: {from} to {to}");
                }
            }
        }
    }

    fn picture(size: [usize; 2], codes: bool, of: impl Fn(usize, usize) -> [f32; 4]) -> Picture {
        let texels = (0..size[0] * size[1]).map(|i| of(i % size[0], i / size[0]));
        let texels = texels.collect();
        Picture {
            size,
            texels,
            codes,
        }
    }

    /// `v` for a stream of a tenth of the size each way: the footprints stay the same.
    fn small(v: View) -> View {
        View {
            stream: [200.0, 204.0],
            ..v
        }
    }

    /// A flat session draws what `texture(layer, mix(uMin vMin, uMax vMax, uv))` reads, to the last
    /// bit, in any region of a layer of any size.
    #[test]
    fn a_flat_session_draws_one_plain_read() {
        let v = small(view(FLAT));
        for game in [[160, 163], [200, 204], [245, 250], [436, 415], [900, 700]] {
            for codes in [false, true] {
                let p = picture(game, codes, noise);
                for region in [WHOLE, [0.0, 1.0, 1.0, 0.0], [0.1, 0.05, 0.93, 0.8]] {
                    let s = v.squeeze(FLAT);
                    for pixel in (0..200).flat_map(|x| [[x, 3], [x, 101], [x, 203]]) {
                        let at = [0, 1].map(|a| {
                            let u = (pixel[a] as f32 + 0.5) / v.stream[a];
                            region[a] * (1.0 - u) + region[a + 2] * u
                        });
                        let t = p.read([0, 1].map(|a| at[a] * game[a] as f32));
                        let want = if codes { p.light(t) } else { t };
                        let got = light(&s, 1, &[(&p, region)], pixel, [0.0; 2]);
                        assert_eq!(got, want[..3], "{game:?}");
                    }
                }
            }
        }
    }

    /// Two eyes in one texture, one of them bright: none of it shows in the other, in no column.
    #[test]
    fn reads_stay_in_their_own_eye() {
        for (width, shape) in [(712, [1.0; 2]), (624, [0.8; 2]), (400, FLAT), (300, FLAT)] {
            for codes in [false, true] {
                let half = |x, _| if x < width / 2 { [0.0; 4] } else { [1.0; 4] };
                let bright = picture([width, 339], codes, half);
                let v = small(view([1.0; 2]));
                let s = v.squeeze(shape);
                for (eye, region) in [(0, [0.0, 0.0, 0.5, 1.0]), (1, [0.5, 0.0, 1.0, 1.0])] {
                    let layer = (&bright, region);
                    for x in 0..200 {
                        let [l, ..] = light(&s, eye, &[layer], [x, 100], [0.0; 2]);
                        assert!((l - eye as f32).abs() < 1e-5, "{width} {eye} {x}: {l}");
                    }
                }
            }
        }
    }

    /// Opaque white beside clear red covers the half of the pixel it stands on, in white: the clear
    /// texels' colour never shows, and codes are averaged as light.
    #[test]
    fn an_overlay_counts_by_its_alpha() {
        let scene = picture([400, 408], false, |_, _| [0.0, 0.0, 0.0, 1.0]);
        let stripes = |x: usize, _| [[1.0; 4], [1.0, 0.0, 0.0, 0.0]][x % 2];
        for codes in [false, true] {
            let over = picture([800, 816], codes, stripes);
            let s = small(view([1.0; 2])).squeeze(FLAT);
            let got = light(
                &s,
                0,
                &[(&scene, WHOLE), (&over, WHOLE)],
                [77, 50],
                [0.0; 2],
            );
            assert!(got.iter().all(|c| (c - 0.5).abs() < 1e-5), "{got:?}");
            // The scene's own alpha says nothing.
            let got = light(&s, 0, &[(&over, WHOLE)], [77, 50], [0.0; 2]);
            assert!(
                (got[0] - 1.0).abs() < 1e-5 && (got[1] - 0.5).abs() < 1e-5,
                "{got:?}"
            );
        }
    }
}
