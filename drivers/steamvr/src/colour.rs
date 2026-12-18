//! The colour maths of `shaders/blend.frag`, on the processor: the reference the GPU test
//! compares the shader's pixels with. A float layer holds scRGB: linear BT.709 with 1.0 at
//! 80 nits. An 8-bit layer holds sRGB codes. An `XB30` buffer gets BT.2020 PQ; an `XB24` buffer
//! gets sRGB, so a float layer's light above 1.0 is clipped there.

/// scRGB's 1.0 in nits.
pub const SCRGB_WHITE_NITS: f32 = 80.0;

const BT709_TO_BT2020: [[f32; 3]; 3] = [
    [0.627_403_9, 0.329_283_04, 0.043_313_05],
    [0.069_097_29, 0.919_540_4, 0.011_362_303],
    [0.016_391_44, 0.088_013_31, 0.895_595_25],
];

pub fn srgb_decode(c: f32) -> f32 {
    if c > 0.04045 {
        ((c + 0.055) / 1.055).powf(2.4)
    } else {
        c / 12.92
    }
}

pub fn srgb_encode(l: f32) -> f32 {
    let l = l.clamp(0.0, 1.0);
    if l > 0.003_130_8 {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    } else {
        l * 12.92
    }
}

/// SMPTE ST 2084 of `nits`.
pub fn pq(nits: f32) -> f32 {
    let (m1, m2) = (0.159_301_76, 78.843_75);
    let (c1, c2, c3) = (0.835_937_5, 18.851_563, 18.687_5);
    let y = (nits / 10_000.0).clamp(0.0, 1.0).powf(m1);
    ((c1 + c2 * y) / (1.0 + c3 * y)).powf(m2)
}

/// A linear scRGB colour as BT.2020 PQ.
pub fn scrgb_to_pq(rgb: [f32; 3]) -> [f32; 3] {
    BT709_TO_BT2020.map(|row| pq(SCRGB_WHITE_NITS * (0..3).map(|i| row[i] * rgb[i]).sum::<f32>()))
}

/// Layers over each other in linear light: each later one by its alpha.
pub fn blend(layers: &[[f32; 4]]) -> [f32; 3] {
    let mut c = [0.0; 3];
    for (n, l) in layers.iter().enumerate() {
        let a = if n == 0 { 1.0 } else { l[3].clamp(0.0, 1.0) };
        c = [0, 1, 2].map(|i| c[i] + (l[i] - c[i]) * a);
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn pq_hits_its_reference_points() {
        assert!(pq(0.0) < 1e-6);
        assert!(near(pq(100.0), 0.508_1, 2e-4));
        assert!(near(pq(1000.0), 0.751_8, 2e-4));
        assert!(near(pq(10_000.0), 1.0, 1e-6));
        assert!(near(pq(20_000.0), 1.0, 1e-6), "past 10000 nits clips");
    }

    #[test]
    fn scrgb_white_is_80_nits_white_in_bt2020() {
        let white = scrgb_to_pq([1.0; 3]);
        for c in white {
            assert!(near(c, pq(80.0), 1e-4), "{white:?}");
        }
        let red = scrgb_to_pq([1.0, 0.0, 0.0]);
        assert!(
            red[0] > red[1] && red[1] > red[2],
            "BT.709 red sits inside BT.2020: {red:?}"
        );
        assert_eq!(scrgb_to_pq([-1.0; 3]), [pq(0.0); 3]);
    }

    #[test]
    fn srgb_round_trips_and_clips() {
        assert!(near(srgb_encode(0.5), 0.735_4, 1e-4));
        for i in 0..=255 {
            let c = i as f32 / 255.0;
            assert!(near(srgb_encode(srgb_decode(c)), c, 1e-5));
        }
        assert!(
            near(srgb_encode(4.0), 1.0, 1e-6),
            "an XB24 buffer clips scRGB above 1.0"
        );
        assert_eq!(srgb_encode(-0.5), 0.0);
    }

    #[test]
    fn an_overlay_covers_by_its_alpha() {
        let scene = [1.0, 0.0, 0.0, 0.25];
        assert_eq!(
            blend(&[scene]),
            [1.0, 0.0, 0.0],
            "the scene's own alpha is ignored"
        );
        assert_eq!(blend(&[scene, [0.0, 0.0, 1.0, 0.5]]), [0.5, 0.0, 0.5]);
        assert_eq!(blend(&[scene, [0.0, 1.0, 0.0, 0.0]]), [1.0, 0.0, 0.0]);
    }
}
