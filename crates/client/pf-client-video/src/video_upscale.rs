//! Push constants for the FSR 1 passes (`shaders/easu.frag`, `shaders/rcas.frag`), as the
//! bytes each block takes. Pure arithmetic: every Vulkan presenter builds its own passes
//! and calls these for the numbers.
//!
//! The upscale pass reads a region of the source image and fills a destination rect. The
//! sharpen pass copies the upscaled image texel for texel into that rect.
//!
//! [`UpscaleLink`] and [`SettledSize`] serve a decoder whose hand-off can scale instead: the
//! presenter publishes the size it draws the picture at, and the hand-off follows it.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

/// What a presenter shares with a decoder whose hand-off can scale with the GPU driver's
/// video upscaler: whether the launch wants upscaling, whether the driver's upscaler was
/// found running, and the size the picture is drawn at.
#[derive(Clone, Debug, Default)]
pub struct UpscaleLink(Arc<Link>);

#[derive(Debug, Default)]
struct Link {
    drawn: AtomicU64,
    driver: AtomicU8,
}

/// [`Link::driver`]: the launch wants no upscaling, wants it and has not asked the driver
/// yet, or has asked and found its upscaler running or not.
const UNWANTED: u8 = 0;
const UNASKED: u8 = 1;
const RUNS: u8 = 2;
const ABSENT: u8 = 3;

impl UpscaleLink {
    /// The presenter, as a stream launches: whether the player wants upscaling. Every launch
    /// asks the driver again, because the driver's own switch can change between two.
    pub fn arm(&self, wanted: bool) {
        let state = if wanted { UNASKED } else { UNWANTED };
        self.0.driver.store(state, Ordering::Relaxed);
    }

    /// The decoder, as it builds: whether the driver's upscaler runs. `probe` asks the
    /// driver, once per launch that wants upscaling.
    pub fn driver_runs(&self, probe: impl FnOnce() -> bool) -> bool {
        let mut state = self.0.driver.load(Ordering::Relaxed);
        if state == UNASKED {
            state = if probe() { RUNS } else { ABSENT };
            self.0.driver.store(state, Ordering::Relaxed);
        }
        state == RUNS
    }

    /// The presenter, each frame: the size the picture is drawn at. `None` where it does
    /// not grow, or is not the only one on screen.
    pub fn set_drawn(&self, size: Option<(u32, u32)>) {
        let packed = size.map_or(0, |(w, h)| u64::from(w) << 32 | u64::from(h));
        self.0.drawn.store(packed, Ordering::Relaxed);
    }

    pub fn drawn(&self) -> Option<(u32, u32)> {
        let packed = self.0.drawn.load(Ordering::Relaxed);
        (packed != 0).then_some(((packed >> 32) as u32, packed as u32))
    }
}

/// A window being dragged changes the drawn size every frame, and a scaler that follows
/// each one rebuilds its output textures each frame. A size counts once it has held this long.
const SETTLE: Duration = Duration::from_millis(250);

/// The drawn size a scaler builds its output for: the latest one that held for [`SETTLE`].
#[derive(Debug)]
pub struct SettledSize {
    seen: Option<(u32, u32)>,
    since: Instant,
    settled: Option<(u32, u32)>,
}

impl SettledSize {
    pub fn new(now: Instant) -> Self {
        Self {
            seen: None,
            since: now,
            settled: None,
        }
    }

    /// Takes this frame's drawn size and returns the settled one.
    pub fn update(&mut self, drawn: Option<(u32, u32)>, now: Instant) -> Option<(u32, u32)> {
        if drawn != self.seen {
            self.seen = drawn;
            self.since = now;
        }
        if now.duration_since(self.since) >= SETTLE {
            self.settled = self.seen;
        }
        self.settled
    }
}

/// The most pixels a GPU driver's video upscaler is asked for: 4K, the size NVIDIA documents
/// its upscaler up to. Six hand-off slots of it take 200 MB.
const DRIVER_MAX_PIXELS: u64 = 3840 * 2160;

/// The size a GPU driver's video upscaler scales a `width`×`height` picture to: the settled
/// drawn size, where it is larger on both axes and within [`DRIVER_MAX_PIXELS`]. The
/// upscalers take 8-bit SDR pictures only.
pub fn driver_target(
    settled: Option<(u32, u32)>,
    (width, height): (u32, u32),
    eight_bit_sdr: bool,
) -> Option<(u32, u32)> {
    settled.filter(|&(w, h)| {
        let fits = u64::from(w) * u64::from(h) <= DRIVER_MAX_PIXELS;
        eight_bit_sdr && w > width && h > height && fits
    })
}

/// Frames in a row a scaler may run over its budget before it is dropped: half a second
/// at 120 frames a second, so one busy moment drops nothing.
const OVER_BUDGET_FRAMES: u32 = 60;

/// Whether a scaler keeps up with the stream. Its budget is half the time between two
/// frames; decode and the presenter's own pass need the rest.
#[derive(Debug, Default)]
pub struct ScalerBudget {
    over: u32,
}

impl ScalerBudget {
    /// Takes one frame's scaling time and the time since the frame before it. `true` once
    /// the scaler has run over its budget for [`OVER_BUDGET_FRAMES`] frames in a row.
    pub fn exhausted(&mut self, scaling: Duration, interval: Duration) -> bool {
        self.over = if scaling * 2 > interval {
            self.over + 1
        } else {
            0
        };
        self.over >= OVER_BUDGET_FRAMES
    }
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
    fn a_launch_asks_the_driver_once_and_only_when_it_wants_upscaling() {
        let link = UpscaleLink::default();
        let asked = std::cell::Cell::new(0);
        let probe = |answer| {
            asked.set(asked.get() + 1);
            answer
        };
        assert!(
            !link.driver_runs(|| probe(true)),
            "no launch wants upscaling yet"
        );
        link.arm(true);
        assert!(link.clone().driver_runs(|| probe(true)));
        assert!(
            link.driver_runs(|| probe(false)),
            "the answer holds for the launch"
        );
        assert_eq!(asked.get(), 1);
        link.arm(true);
        assert!(
            !link.driver_runs(|| probe(false)),
            "the next launch asks again"
        );
        link.arm(false);
        assert!(!link.driver_runs(|| probe(true)));
        assert_eq!(asked.get(), 2);
    }

    #[test]
    fn a_drawn_size_counts_once_it_holds_still() {
        let link = UpscaleLink::default();
        assert_eq!(link.drawn(), None);
        link.set_drawn(Some((2560, 1440)));
        assert_eq!(link.clone().drawn(), Some((2560, 1440)));
        link.set_drawn(None);
        assert_eq!(link.drawn(), None);

        let t = Instant::now();
        let ms = Duration::from_millis;
        let mut settled = SettledSize::new(t);
        let (a, b) = (Some((2560, 1440)), Some((2000, 1125)));
        assert_eq!(settled.update(a, t), None);
        assert_eq!(settled.update(a, t + ms(249)), None);
        assert_eq!(settled.update(a, t + ms(250)), a);
        // A drag: every frame a new size, so the settled one stays.
        assert_eq!(settled.update(b, t + ms(300)), a);
        assert_eq!(settled.update(Some((1900, 1069)), t + ms(500)), a);
        assert_eq!(settled.update(b, t + ms(600)), a);
        assert_eq!(settled.update(b, t + ms(850)), b);
        // The picture stops growing: that holds still too before it counts.
        assert_eq!(settled.update(None, t + ms(900)), b);
        assert_eq!(settled.update(None, t + ms(1150)), None);
    }

    #[test]
    fn a_driver_upscaler_takes_a_growing_8_bit_sdr_picture_up_to_4k() {
        let hd = (1280, 720);
        assert_eq!(
            driver_target(Some((1920, 1080)), hd, true),
            Some((1920, 1080))
        );
        assert_eq!(
            driver_target(Some((3840, 2160)), hd, true),
            Some((3840, 2160))
        );
        // An ultrawide 4K-class size counts by its pixels, not by either side.
        assert_eq!(
            driver_target(Some((5120, 1440)), hd, true),
            Some((5120, 1440))
        );
        assert_eq!(driver_target(Some((5120, 2160)), hd, true), None);
        assert_eq!(
            driver_target(Some((1920, 1080)), hd, false),
            None,
            "HDR or 10-bit"
        );
        assert_eq!(
            driver_target(Some((1920, 720)), hd, true),
            None,
            "one axis only"
        );
        assert_eq!(
            driver_target(Some((1280, 720)), hd, true),
            None,
            "same size"
        );
        assert_eq!(driver_target(None, hd, true), None, "no settled size");
    }

    #[test]
    fn a_scaler_is_dropped_after_half_a_second_over_budget() {
        let (us, frame) = (Duration::from_micros, Duration::from_micros(8333));
        let mut budget = ScalerBudget::default();
        // Under half the frame time: never exhausted.
        assert!((0..500).all(|_| !budget.exhausted(us(4000), frame)));
        // Over it, but a frame under budget in between starts the count again.
        assert!((0..59).all(|_| !budget.exhausted(us(5000), frame)));
        assert!(!budget.exhausted(us(1000), frame));
        assert!((0..59).all(|_| !budget.exhausted(us(5000), frame)));
        assert!(budget.exhausted(us(5000), frame));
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
