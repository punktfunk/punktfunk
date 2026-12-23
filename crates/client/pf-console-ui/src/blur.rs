//! Progressive backdrop treatment behind pinned text: what lies under a chrome band
//! softens with depth into the band — σ grows linearly from nothing at the content edge
//! toward full strength 60 % into the band plus its overhang past the glass. σ is never more
//! than a third of its distance into the band (`Band::peak`).
//!
//! Explicit surfaces, not an image-filter graph: the band is copied out once, halved
//! twice (a true box filter down to quarter size), blurred there by two separable
//! variable-σ Gaussian passes, and drawn back scaled up. Each shader samples an image
//! whose pixels are its own coordinates, so every backend places the band identically —
//! a filter graph resolved its spaces differently on GL than on raster and smeared the
//! band. Pinned by `a_band_blurs_more_toward_its_edge`.

use skia_safe::{
    runtime_effect::ChildPtr, Canvas, Color4f, Data, FilterMode, IRect, Image, Matrix, Paint, Rect,
    RuntimeEffect, SamplingOptions, Shader, Surface, TileMode,
};
use std::cell::OnceCell;

/// Downsample factor: two halvings.
const DOWN: f32 = 4.0;
/// σ under this, in quarter-size px, adds nothing over the upscale's own softness:
/// the copy fades out there and the sharp backdrop shows through.
const FADE: f32 = 0.8;
/// Full-strength block of the pixel styles, design units.
const PIXEL_BLOCK: f32 = 12.0;

/// One separable pass. `p` is a pixel of the quarter-size copy; the child's pixels are
/// the same coordinates, so a tap is exactly `p + dir·i`, clamped by the child's tiling.
const BLUR_SKSL: &str = r#"
uniform shader src;
uniform float dirx;
uniform float diry;
uniform float edge;
uniform float clear;
uniform float sigma;
uniform float fade;
uniform float full;

half4 main(float2 p) {
    float t = clamp((clear - p.y) / (clear - edge), 0.0, 1.0);
    float s = sigma * min(t / full, 1.0);
    half4 acc = src.eval(p);
    if (s >= 0.35) {
        float reach = min(ceil(3.0 * s), 15.0);
        acc = half4(0.0);
        float wsum = 0.0;
        for (int i = -15; i <= 15; i++) {
            float fi = float(i);
            if (abs(fi) <= reach) {
                float w = exp(-fi * fi / (2.0 * s * s));
                acc += src.eval(p + float2(dirx, diry) * fi) * half(w);
                wsum += w;
            }
        }
        acc /= half(wsum);
    }
    return acc * half(fade > 0.0 ? smoothstep(0.1, fade, s) : 1.0);
}
"#;

/// The pixel styles: the band snaps to blocks instead of blurring — one read a pixel,
/// straight onto the canvas. Stepped, blocks grow in power-of-two tiers toward the edge;
/// flat, one block size covers the band.
const PIXEL_SKSL: &str = r#"
uniform shader src;
uniform float edge;
uniform float clear;
uniform float block;
uniform float stepped;
uniform float full;

half4 main(float2 p) {
    float t = clamp((clear - p.y) / (clear - edge), 0.0, 1.0);
    float b = stepped > 0.5 ? min(t / full, 1.0) * block : (t <= 0.0 ? 0.0 : block);
    if (b <= 1.0) {
        return src.eval(p);
    }
    if (stepped > 0.5) {
        b = exp2(ceil(log2(b)));
    }
    return src.eval((floor(p / b) + 0.5) * b);
}
"#;

thread_local! {
    static BLUR: OnceCell<Option<RuntimeEffect>> = const { OnceCell::new() };
    static PIXEL: OnceCell<Option<RuntimeEffect>> = const { OnceCell::new() };
    static OVERRIDE: std::cell::Cell<Option<Style>> = const { std::cell::Cell::new(None) };
}

fn blur_effect() -> Option<RuntimeEffect> {
    BLUR.with(|e| {
        e.get_or_init(|| RuntimeEffect::make_for_shader(BLUR_SKSL, None).ok())
            .clone()
    })
}

fn pixel_effect() -> Option<RuntimeEffect> {
    PIXEL.with(|e| {
        e.get_or_init(|| RuntimeEffect::make_for_shader(PIXEL_SKSL, None).ok())
            .clone()
    })
}

/// How a backdrop softens what lies under it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Blur,
    /// Blocks growing toward the edge in power-of-two tiers.
    Pixel,
    /// One block size across the band.
    PixelFlat,
    Off,
}

/// A style for every backdrop this thread draws; `None` restores the blur. The pixel styles
/// are reachable only through it.
pub fn set_style_override(style: Option<Style>) {
    OVERRIDE.with(|o| o.set(style));
}

/// Where the band is and how hard it blurs, device px.
#[derive(Clone, Copy, Debug)]
pub struct Band {
    /// The screen-side edge: full strength here.
    pub edge: f32,
    /// The content-side edge: untouched here.
    pub clear: f32,
    /// Full-strength σ asked for; `Band::peak` holds it to what the band's depth carries.
    pub sigma: f32,
    /// How far past `edge` the band notionally runs on. The ramp reaches full strength
    /// 60 % into that longer span, a gentler rise than a ramp cut at the glass.
    pub over: f32,
}

impl Band {
    /// The depth, as a fraction of the visible band, where σ peaks.
    fn full(self) -> f32 {
        let depth = (self.clear - self.edge).abs().max(1.0);
        0.6 * (depth + self.over) / depth
    }

    /// The σ the band reaches at full strength: `sigma`, held to a third of the depth where
    /// full strength starts. σ is then never more than a third of its distance into the band,
    /// so the blur's 3σ taps stay inside the band's copy, and a band too shallow for `sigma`
    /// blurs less instead of starting with a step.
    fn peak(self) -> f32 {
        let depth = (self.clear - self.edge).abs().max(1.0);
        self.sigma.min(self.full() * depth / 3.0)
    }

    /// The share of full σ at row `y`, as the shaders ramp it.
    #[cfg(test)]
    pub(crate) fn strength(self, y: f32) -> f32 {
        let t = ((self.clear - y) / (self.clear - self.edge)).clamp(0.0, 1.0);
        (t / self.full()).min(1.0)
    }
}

/// The style this frame draws: the override, else the blur.
fn style() -> Style {
    OVERRIDE.with(std::cell::Cell::get).unwrap_or(Style::Blur)
}

/// Whether a backdrop draws anything this frame: content may run on under the chrome
/// only when a band will treat it.
pub fn active() -> bool {
    style() != Style::Off
}

/// Soften what `canvas` already holds under `rect` by `band`. Inside a transition layer
/// the surface holds none of the screen, so the band is left off for those frames.
pub fn backdrop(canvas: &Canvas, ui: &crate::theme::Frame, rect: Rect, band: Band) {
    if ui.in_layer.get() {
        return;
    }
    #[cfg(test)]
    if crate::textprobe::bare() {
        return;
    }
    match style() {
        Style::Off => {}
        Style::Blur => blur(canvas, ui.part, rect, band),
        Style::Pixel => pixel(canvas, ui.part, rect, band, true),
        Style::PixelFlat => pixel(canvas, ui.part, rect, band, false),
    }
}

/// The band copied out of the canvas's surface, inside the console's `part` of it: the image
/// (device px), the device rect it covers, the local rect to draw the treated copy back over,
/// and the device scale.
fn snap(canvas: &Canvas, part: Option<IRect>, rect: Rect) -> Option<(Image, IRect, Rect, f32)> {
    let m = canvas.local_to_device_as_3x3();
    // The UI never rotates a tray; a transition only scales about the centre.
    if !m.is_scale_translate() {
        return None;
    }
    let (dev, _) = m.map_rect(rect);
    let dims = canvas.base_layer_size();
    let outer: IRect = skia_safe::RoundOut::round_out(&dev);
    let dev = IRect::intersect(&outer, &IRect::from_size((dims.width, dims.height)))?;
    let dev = part.map_or(Some(dev), |part| IRect::intersect(&dev, &part))?;
    // SAFETY: the surface handle is used within this frame only, while the canvas —
    // owned by that surface — is borrowed by every caller up the stack.
    let mut surface = unsafe { canvas.surface() }?;
    let image = surface.image_snapshot_with_bounds(dev)?;
    let inv = m.invert()?;
    let (dst, _) = inv.map_rect(Rect::from_irect(dev));
    Some((image, dev, dst, m.scale_y()))
}

/// An offscreen on `canvas`'s own backend and colour depth, so a 10-bit canvas keeps its
/// gradients through the pass. 10/10/10/2 becomes F16: the band's alpha ramp needs more
/// than two bits. A GPU target under a GPU canvas, raster under a raster one.
pub(crate) fn offscreen(canvas: &Canvas, w: i32, h: i32) -> Option<Surface> {
    use skia_safe::ColorType::{BGRA1010102, RGBA1010102, RGBAF16};
    let color_type = match canvas.image_info().color_type() {
        RGBA1010102 | BGRA1010102 => RGBAF16,
        other => other,
    };
    let info = skia_safe::ImageInfo::new(
        (w.max(1), h.max(1)),
        color_type,
        skia_safe::AlphaType::Premul,
        None,
    );
    canvas
        .new_surface(&info, None)
        .or_else(|| skia_safe::surfaces::raster(&info, None, None))
}

/// `image` drawn into a fresh `w`×`h` offscreen with linear sampling.
fn scaled(canvas: &Canvas, image: &Image, w: i32, h: i32) -> Option<Image> {
    let mut s = offscreen(canvas, w, h)?;
    s.canvas().draw_image_rect_with_sampling_options(
        image,
        None,
        Rect::from_wh(w as f32, h as f32),
        SamplingOptions::from(FilterMode::Linear),
        &carrier(),
    );
    Some(s.image_snapshot())
}

/// The one paint every draw here uses: an opaque carrier for an image or a shader.
fn carrier() -> Paint {
    crate::theme::fill(Color4f::new(1.0, 1.0, 1.0, 1.0))
}

fn image_shader(image: &Image, filter: FilterMode) -> Option<Shader> {
    image.to_shader(
        (TileMode::Clamp, TileMode::Clamp),
        SamplingOptions::from(filter),
        None,
    )
}

fn uniforms(values: &[f32]) -> Data {
    let words: Vec<[u8; 4]> = values.iter().map(|v| v.to_ne_bytes()).collect();
    Data::new_copy(words.as_flattened())
}

/// One blur pass over a quarter-size copy, back as a fresh image of the same size.
#[allow(clippy::too_many_arguments)]
fn blur_pass(
    canvas: &Canvas,
    src: &Image,
    (w, h): (i32, i32),
    dir: (f32, f32),
    (edge, clear): (f32, f32),
    sigma: f32,
    fade: f32,
    full: f32,
) -> Option<Image> {
    let effect = blur_effect()?;
    let child = ChildPtr::Shader(image_shader(src, FilterMode::Nearest)?);
    let data = uniforms(&[dir.0, dir.1, edge, clear, sigma, fade, full]);
    let shader = effect.make_shader(data, &[child], None)?;
    let mut s = offscreen(canvas, w, h)?;
    let mut paint = carrier();
    paint.set_shader(shader);
    s.canvas()
        .draw_rect(Rect::from_wh(w as f32, h as f32), &paint);
    Some(s.image_snapshot())
}

/// Both passes over a quarter-size copy, across and then down.
fn blur_in_shaders(
    canvas: &Canvas,
    src: &Image,
    lines: (f32, f32),
    sigma: f32,
    full: f32,
) -> Option<Image> {
    let q = (src.width(), src.height());
    let across = blur_pass(canvas, src, q, (1.0, 0.0), lines, sigma, 0.0, full)?;
    blur_pass(canvas, &across, q, (0.0, 1.0), lines, sigma, FADE, full)
}

/// The most pixels a tap reaches, as [`BLUR_SKSL`] bounds its loop.
const REACH: usize = 15;

/// What [`blur_in_shaders`] gives, for a copy in memory with 8-bit colour: Skia interprets a
/// shader there, at twenty times the cost. `None` for any other copy.
fn blur_on_cpu(src: &Image, (edge, clear): (f32, f32), sigma: f32, full: f32) -> Option<Image> {
    use skia_safe::ColorType::{BGRA8888, RGBA8888};
    let pixels = src.peek_pixels()?;
    if !matches!(pixels.color_type(), BGRA8888 | RGBA8888) {
        return None;
    }
    let (w, h) = (pixels.width() as usize, pixels.height() as usize);
    let (bytes, stride, line) = (pixels.bytes()?, pixels.row_bytes(), w * 4);
    // σ depends on the row alone, so a row shares its weights: the centre's, then each step's.
    let row_sigma = |y: usize| {
        let t = ((clear - (y as f32 + 0.5)) / (clear - edge)).clamp(0.0, 1.0);
        sigma * (t / full).min(1.0)
    };
    let weights = |s: f32| {
        let reach = if s < 0.35 {
            0
        } else {
            ((3.0 * s).ceil() as usize).min(REACH)
        };
        let mut w: Vec<f32> = (0..=reach)
            .map(|i| (-((i * i) as f32) / (2.0 * s * s).max(f32::MIN_POSITIVE)).exp())
            .collect();
        let sum = w[0] + 2.0 * w[1..].iter().sum::<f32>();
        w.iter_mut().for_each(|w| *w /= sum);
        w
    };
    let add = |to: &mut [f32], from: &[f32], weight: f32| {
        for (to, from) in to.iter_mut().zip(from) {
            *to += from * weight;
        }
    };

    let mut across = vec![0.0f32; line * h];
    let mut wide = vec![0.0f32; line + 8 * REACH];
    for (y, out) in across.chunks_exact_mut(line).enumerate() {
        let row = &bytes[y * stride..][..line];
        for (x, px) in wide.chunks_exact_mut(4).enumerate() {
            let at = x.saturating_sub(REACH).min(w - 1) * 4;
            for (to, from) in px.iter_mut().zip(&row[at..at + 4]) {
                *to = f32::from(*from);
            }
        }
        for (i, weight) in weights(row_sigma(y)).into_iter().enumerate() {
            add(out, &wide[(REACH - i) * 4..], weight);
            if i > 0 {
                add(out, &wide[(REACH + i) * 4..], weight);
            }
        }
    }

    let mut soft = vec![0u8; line * h];
    let mut sum = vec![0.0f32; line];
    for (y, out) in soft.chunks_exact_mut(line).enumerate() {
        let s = row_sigma(y);
        let t = ((s - 0.1) / (FADE - 0.1)).clamp(0.0, 1.0);
        let fade = t * t * (3.0 - 2.0 * t);
        sum.fill(0.0);
        for (i, weight) in weights(s).into_iter().enumerate() {
            add(
                &mut sum,
                &across[y.saturating_sub(i) * line..],
                weight * fade,
            );
            if i > 0 {
                add(
                    &mut sum,
                    &across[(y + i).min(h - 1) * line..],
                    weight * fade,
                );
            }
        }
        for (to, from) in out.iter_mut().zip(&sum) {
            *to = (from + 0.5) as u8;
        }
    }
    skia_safe::images::raster_from_data(pixels.info(), Data::new_copy(&soft), line)
}

fn blur(canvas: &Canvas, part: Option<IRect>, rect: Rect, band: Band) {
    let Some((image, dev, dst, scale)) = snap(canvas, part, rect) else {
        return;
    };
    let (w, h) = (image.width(), image.height());
    let q = (
        (w as f32 / DOWN).ceil() as i32,
        (h as f32 / DOWN).ceil() as i32,
    );
    let Some(half) = scaled(canvas, &image, (w + 1) / 2, (h + 1) / 2) else {
        return;
    };
    let Some(small) = scaled(canvas, &half, q.0, q.1) else {
        return;
    };
    // The band's lines in the copy's own pixels.
    let m = canvas.local_to_device_as_3x3();
    let to_q = |y: f32| (m.map_point((0.0, y)).y - dev.top as f32) / DOWN;
    let lines = (to_q(band.edge), to_q(band.clear));
    let sigma = band.peak() * scale / DOWN;
    let full = band.full();
    let Some(soft) = blur_on_cpu(&small, lines, sigma, full)
        .or_else(|| blur_in_shaders(canvas, &small, lines, sigma, full))
    else {
        return;
    };
    canvas.draw_image_rect_with_sampling_options(
        &soft,
        None,
        dst,
        SamplingOptions::from(FilterMode::Linear),
        &carrier(),
    );
}

/// A pixel style straight onto the canvas: local coordinates map 1:1 onto the copy's
/// pixels through the shader's matrix, so nothing depends on the backend's spaces.
fn pixel(canvas: &Canvas, part: Option<IRect>, rect: Rect, band: Band, stepped: bool) {
    let Some((image, dev, dst, scale)) = snap(canvas, part, rect) else {
        return;
    };
    let Some(effect) = pixel_effect() else {
        return;
    };
    let Some(src) = image_shader(&image, FilterMode::Nearest) else {
        return;
    };
    let m = canvas.local_to_device_as_3x3();
    let to_img = |y: f32| m.map_point((0.0, y)).y - dev.top as f32;
    let block = PIXEL_BLOCK * (band.peak() / 14.0) * scale;
    let data = uniforms(&[
        to_img(band.edge),
        to_img(band.clear),
        block.max(2.0),
        f32::from(u8::from(stepped)),
        band.full(),
    ]);
    // Shader space is the copy's pixels; the matrix lays them over `dst`.
    let mut local = Matrix::translate((dst.left, dst.top));
    local.pre_scale((1.0 / scale, 1.0 / scale), None);
    let Some(shader) = effect.make_shader(data, &[ChildPtr::Shader(src)], Some(&local)) else {
        return;
    };
    let mut paint = carrier();
    paint.set_shader(shader);
    canvas.draw_rect(dst, &paint);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Frame;
    use skia_safe::Color;

    /// 8 px stripes under a top band: rows at the clear edge keep full contrast, rows at
    /// the screen edge lose nearly all of it, and contrast falls steadily in between.
    #[test]
    fn a_band_blurs_more_toward_its_edge() {
        let mut surface = skia_safe::surfaces::raster_n32_premul((64, 100)).unwrap();
        let canvas = surface.canvas();
        canvas.clear(Color::BLACK);
        let white = crate::theme::fill(skia_safe::Color4f::new(1.0, 1.0, 1.0, 1.0));
        for x in (0..64).step_by(16) {
            canvas.draw_rect(Rect::from_xywh(x as f32, 0.0, 8.0, 100.0), &white);
        }
        let band = Band {
            edge: 0.0,
            clear: 80.0,
            sigma: 8.0,
            over: 0.0,
        };
        backdrop(
            canvas,
            &Frame::default(),
            Rect::from_xywh(0.0, 0.0, 64.0, 100.0),
            band,
        );
        let px = surface.image_snapshot();
        let info = px.image_info();
        let mut bytes = vec![0u8; info.compute_min_byte_size()];
        assert!(px.read_pixels(
            info,
            &mut bytes,
            info.min_row_bytes(),
            (0, 0),
            skia_safe::image::CachingHint::Allow
        ));
        let contrast = |y: usize| {
            let row = &bytes[y * info.min_row_bytes()..];
            let lum = |x: usize| i32::from(row[x * 4 + 1]);
            (lum(20) - lum(28)).abs()
        };
        assert_eq!(contrast(90), 255, "below the band nothing moves");
        assert_eq!(contrast(79), 255, "the clear edge is untouched");
        assert!(
            contrast(5) < 10,
            "the screen edge is fully blurred: {}",
            contrast(5)
        );
        let ramp: Vec<i32> = [74, 68, 62, 56, 50].into_iter().map(contrast).collect();
        assert!(
            ramp.windows(2).all(|w| w[0] >= w[1]),
            "contrast falls into the band: {ramp:?}"
        );
        assert!(ramp[0] > ramp[4], "the fall is real, not flat: {ramp:?}");
    }

    /// A bright row on a band's first line, over a dark field, is not drawn down the band: a
    /// band asking for far more σ than its depth carries still leaves the row 12 px below it
    /// what a Gaussian gives one 4 px row that far off, at most 8 % at any σ. Repeating the
    /// band's first row for every tap that reaches past it gives near half.
    #[test]
    fn a_row_at_the_band_start_is_not_drawn_down_the_band() {
        let mut surface = skia_safe::surfaces::raster_n32_premul((64, 120)).unwrap();
        let canvas = surface.canvas();
        canvas.clear(Color::BLACK);
        let white = crate::theme::fill(skia_safe::Color4f::new(1.0, 1.0, 1.0, 1.0));
        canvas.draw_rect(Rect::from_xywh(0.0, 80.0, 64.0, 4.0), &white);
        let band = Band {
            edge: 96.0,
            clear: 80.0,
            sigma: 40.0,
            over: 0.0,
        };
        let rect = Rect::from_ltrb(0.0, 80.0, 64.0, 96.0);
        backdrop(canvas, &Frame::default(), rect, band);
        let info = skia_safe::ImageInfo::new_n32_premul((1, 1), None);
        let mut px = [0u8; 4];
        assert!(surface.read_pixels(&info, &mut px, 4, (32, 94)));
        let share = f32::from(px[1]) / 255.0;
        assert!(
            share < 0.1,
            "the band's first row reaches 12 px down at {share}"
        );
    }

    /// The CPU's passes and the shaders' give one picture, each channel within rounding.
    #[test]
    fn the_cpu_blurs_as_the_shaders_do() {
        let mut surface = skia_safe::surfaces::raster_n32_premul((90, 60)).unwrap();
        let canvas = surface.canvas();
        canvas.clear(Color::from_rgb(20, 60, 90));
        for i in 0..12 {
            let at = Rect::from_xywh(i as f32 * 7.0, i as f32 * 4.0, 5.0, 9.0);
            let ink = skia_safe::Color4f::new(1.0, i as f32 / 12.0, 0.3, 0.8);
            canvas.draw_rect(at, &crate::theme::fill(ink));
        }
        let src = surface.image_snapshot();
        let bytes = |image: Image| {
            let pixels = image.peek_pixels().unwrap();
            pixels.bytes().unwrap().to_vec()
        };
        for lines in [(0.0, 60.0), (60.0, 0.0)] {
            let shaders = blur_in_shaders(surface.canvas(), &src, lines, 4.5, 0.7).unwrap();
            let cpu = blur_on_cpu(&src, lines, 4.5, 0.7).unwrap();
            let far = (bytes(shaders).iter().zip(&bytes(cpu)))
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(far <= Some(2), "{lines:?}: {far:?} apart");
        }
    }

    /// The pixel styles snap the band to blocks without touching the clear edge, and
    /// the treatment stays inside the band.
    #[test]
    fn the_pixel_styles_stay_inside_the_band() {
        for style in [Style::Pixel, Style::PixelFlat] {
            let mut surface = skia_safe::surfaces::raster_n32_premul((64, 100)).unwrap();
            let canvas = surface.canvas();
            canvas.clear(Color::BLACK);
            let white = crate::theme::fill(skia_safe::Color4f::new(1.0, 1.0, 1.0, 1.0));
            for x in (0..64).step_by(4) {
                canvas.draw_rect(Rect::from_xywh(x as f32, 0.0, 2.0, 100.0), &white);
            }
            set_style_override(Some(style));
            let band = Band {
                edge: 0.0,
                clear: 80.0,
                sigma: 14.0,
                over: 0.0,
            };
            backdrop(
                canvas,
                &Frame::default(),
                Rect::from_xywh(0.0, 0.0, 64.0, 80.0),
                band,
            );
            set_style_override(None);
            let px = surface.image_snapshot();
            let info = px.image_info();
            let mut bytes = vec![0u8; info.compute_min_byte_size()];
            assert!(px.read_pixels(
                info,
                &mut bytes,
                info.min_row_bytes(),
                (0, 0),
                skia_safe::image::CachingHint::Allow
            ));
            let lum = |x: usize, y: usize| i32::from(bytes[y * info.min_row_bytes() + x * 4 + 1]);
            let period = |y: usize| (0..32).any(|x| (lum(x, y) - lum(x + 2, y)).abs() > 100);
            assert!(period(90), "below the band the stripes stand");
            // Flat covers its whole band by design; only stepped clears its content edge.
            if style == Style::Pixel {
                assert!(period(79), "the clear edge is untouched");
            }
            assert!(
                !period(5),
                "at the screen edge 2 px stripes vanish into blocks ({style:?})"
            );
        }
    }
}
