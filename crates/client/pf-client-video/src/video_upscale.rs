//! Push constants for the FSR 1 passes (`shaders/easu.frag`, `shaders/rcas.frag`), as the
//! bytes each block takes. Pure arithmetic: every Vulkan presenter builds its own passes
//! and calls these for the numbers.
//!
//! The upscale pass reads a region of the source image and fills a destination rect. The
//! sharpen pass copies the upscaled image texel for texel into that rect.

/// Bytes of `easu.frag`'s push-constant block.
pub const EASU_PARAMS_LEN: usize = 72;
/// Bytes of `rcas.frag`'s push-constant block.
pub const RCAS_PARAMS_LEN: usize = 24;

/// Sharpening in stops below the maximum: 0 is the sharpest, each stop halves it.
/// 0.2 is the value AMD recommends for FSR 1.
pub const RCAS_SHARPNESS_STOPS: f32 = 0.2;

/// The upscaler a client runs where a picture grows on both axes: FSR 1's upscale pass, and
/// its sharpen pass when `sharpen`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Upscale {
    pub sharpen: bool,
}

/// Whether a picture drawn `scale` times larger per axis goes through the upscaler:
/// both axes grow. Anything else stays on the filter ladder.
pub fn upscales(scale: (f64, f64)) -> bool {
    scale.0 > 1.0 && scale.1 > 1.0
}

/// `easu.frag`'s constants (`FsrEasuConOffset` in `ffx_fsr1.h`). `image` is the source
/// image's size, `src` the region of it to show as `(x, y, width, height)` in its
/// pixels, `dst` the destination rect as `(x, y, width, height)` in framebuffer pixels.
pub fn easu_params(
    image: (u32, u32),
    src: (f64, f64, f64, f64),
    dst: (u32, u32, u32, u32),
) -> [u8; EASU_PARAMS_LEN] {
    let (image_w, image_h) = (f64::from(image.0), f64::from(image.1));
    let (step_x, step_y) = (src.2 / f64::from(dst.2), src.3 / f64::from(dst.3));
    let words = [
        // con0: destination pixel to source pixel.
        step_x,
        step_y,
        0.5 * step_x - 0.5 + src.0,
        0.5 * step_y - 0.5 + src.1,
        // con1 to con3: source pixel to texture coordinate, then the four gather centres.
        1.0 / image_w,
        1.0 / image_h,
        1.0 / image_w,
        -1.0 / image_h,
        -1.0 / image_w,
        2.0 / image_h,
        1.0 / image_w,
        2.0 / image_h,
        0.0,
        4.0 / image_h,
        0.0,
        0.0,
        f64::from(dst.0),
        f64::from(dst.1),
    ];
    let mut out = [0u8; EASU_PARAMS_LEN];
    for (bytes, word) in out.chunks_exact_mut(4).zip(words) {
        bytes.copy_from_slice(&(word as f32).to_ne_bytes());
    }
    out
}

/// `rcas.frag`'s constants (`FsrRcasCon` in `ffx_fsr1.h`) for a destination rect whose
/// origin is `dst` in framebuffer pixels.
pub fn rcas_params(dst: (u32, u32)) -> [u8; RCAS_PARAMS_LEN] {
    let sharpness = (-RCAS_SHARPNESS_STOPS).exp2();
    // The second word is the header's half-float pair, which the 32-bit path never reads.
    let words = [sharpness, 0.0, 0.0, 0.0, dst.0 as f32, dst.1 as f32];
    let mut out = [0u8; RCAS_PARAMS_LEN];
    for (bytes, word) in out.chunks_exact_mut(4).zip(words) {
        bytes.copy_from_slice(&word.to_ne_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floats(bytes: &[u8]) -> Vec<f32> {
        bytes
            .chunks_exact(4)
            .map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
            .collect()
    }

    #[test]
    fn only_growth_on_both_axes_upscales() {
        assert!(upscales((1.5, 1.5)));
        assert!(upscales((2.0, 2.0)));
        assert!(!upscales((1.0, 1.0)));
        assert!(!upscales((1.5, 1.0)));
        assert!(!upscales((1.5, 0.75)));
    }

    /// 1280×720 shown whole in a 1920×1080 rect at (0, 60): the header's own formulas.
    #[test]
    fn easu_constants_match_the_header() {
        let p = floats(&easu_params(
            (1280, 720),
            (0.0, 0.0, 1280.0, 720.0),
            (0, 60, 1920, 1080),
        ));
        let (rx, ry) = (1.0 / 1280.0, 1.0 / 720.0);
        let step = 1280.0 / 1920.0;
        let want = [
            step,
            step,
            0.5 * step - 0.5,
            0.5 * step - 0.5,
            rx,
            ry,
            rx,
            -ry,
            -rx,
            2.0 * ry,
            rx,
            2.0 * ry,
            0.0,
            4.0 * ry,
            0.0,
            0.0,
            0.0,
            60.0,
        ];
        assert_eq!(p.len(), want.len());
        for (i, (got, want)) in p.iter().zip(want).enumerate() {
            assert!((got - want).abs() < 1e-7, "word {i}: {got} != {want}");
        }
    }

    /// A cropped source moves the first tap by the crop's origin and scales by its size.
    #[test]
    fn easu_constants_follow_a_crop() {
        let p = floats(&easu_params(
            (1920, 1080),
            (240.0, 0.0, 1440.0, 1080.0),
            (0, 0, 2880, 2160),
        ));
        assert!((p[0] - 0.5).abs() < 1e-7);
        assert!((p[2] - (0.25 - 0.5 + 240.0)).abs() < 1e-4);
        assert!(
            (p[4] - 1.0 / 1920.0).abs() < 1e-9,
            "the image, not the crop"
        );
    }

    #[test]
    fn rcas_constants_carry_sharpness_and_origin() {
        let p = floats(&rcas_params((12, 34)));
        assert!((p[0] - 0.870_550_6).abs() < 1e-6, "2^-0.2");
        assert_eq!((p[4], p[5]), (12.0, 34.0));
    }
}
