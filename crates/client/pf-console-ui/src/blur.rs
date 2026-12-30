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
    runtime_effect::ChildPtr, BlendMode, Canvas, Color4f, Contains, Data, FilterMode, IPoint,
    IRect, Image, Matrix, Paint, RRect, Rect, RuntimeEffect, SamplingOptions, Shader, Surface,
    TileMode,
};
use std::cell::OnceCell;
use std::ops::Range;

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

/// The copy of a card without what lies around it: a pixel past the card's shape takes the nearest
/// one inside. `p` is a pixel of the copy, and so is `card`: left, top, right, bottom.
const HOLD_SKSL: &str = r#"
uniform shader src;
uniform float4 card;
uniform float corner;

half4 main(float2 p) {
    float2 core = clamp(p, card.xy + corner, card.zw - corner);
    float2 out_by = p - core;
    float far = length(out_by);
    // The last pixel is the card's own edge, half of it what is around.
    float reach = max(corner - 1.0, 0.0);
    return src.eval(far > reach ? core + out_by * (reach / far) : p);
}
"#;

/// A card's band: the copy `src` and its blur `soft`, mixed by the ramp of [`BLUR_SKSL`] inside the
/// card's shape. It takes the place of what is there: laid over it, a card that lets a stream through
/// would let less through where it is blurred. `down` is the size of `soft` over the copy's.
const MIX_SKSL: &str = r#"
uniform shader src;
uniform shader soft;
uniform float4 card;
uniform float corner;
uniform float edge;
uniform float clear;
uniform float sigma;
uniform float fade;
uniform float full;
uniform float2 down;

half4 main(float2 p) {
    float2 q = p * down;
    float t = clamp((clear - q.y) / (clear - edge), 0.0, 1.0);
    float s = sigma * min(t / full, 1.0);
    float far = length(p - clamp(p, card.xy + corner, card.zw - corner));
    float inside = clamp(corner + 0.5 - far, 0.0, 1.0);
    return mix(src.eval(p), soft.eval(q), half(inside * smoothstep(0.1, fade, s)));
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

type Compiled = OnceCell<Option<RuntimeEffect>>;

thread_local! {
    static BLUR: Compiled = const { OnceCell::new() };
    static PIXEL: Compiled = const { OnceCell::new() };
    static HOLD: Compiled = const { OnceCell::new() };
    static MIX: Compiled = const { OnceCell::new() };
    static OVERRIDE: std::cell::Cell<Option<Style>> = const { std::cell::Cell::new(None) };
}

/// The effect of `sksl`, compiled once a thread.
fn effect(kept: &'static std::thread::LocalKey<Compiled>, sksl: &str) -> Option<RuntimeEffect> {
    kept.with(|e| {
        e.get_or_init(|| RuntimeEffect::make_for_shader(sksl, None).ok())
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

/// The share of a band, as long as it notionally is, that its ramp takes.
const RAMP: f32 = 0.6;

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
    /// 60 % into that longer span, a gentler rise than a ramp cut at the glass. Under 0 the
    /// span ends before `edge`, and the rest of the band is at full strength.
    pub over: f32,
}

impl Band {
    /// The band at full strength from the row `y` on, which is as far into it as the ramp takes.
    pub(crate) fn full_from(self, y: f32) -> Band {
        let (ramp, depth) = ((self.clear - y).abs(), (self.clear - self.edge).abs());
        Band {
            over: ramp / RAMP - depth,
            ..self
        }
    }

    /// The depth, as a fraction of the visible band, where σ peaks.
    fn full(self) -> f32 {
        let depth = (self.clear - self.edge).abs().max(1.0);
        RAMP * (depth + self.over) / depth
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
    backdrop_on(canvas, ui, rect, band, None);
}

/// [`backdrop`] on a `card`, whose shape it keeps to: nothing around the card gets into the blur, and
/// the card lets as much through there as beside it.
pub(crate) fn backdrop_on(
    canvas: &Canvas,
    ui: &crate::theme::Frame,
    rect: Rect,
    band: Band,
    card: Option<&RRect>,
) {
    let sigma = band.sigma * ui.blurs.get();
    if ui.in_layer.get() || sigma <= 0.0 {
        return;
    }
    let band = Band { sigma, ..band };
    #[cfg(test)]
    note(canvas, ui.part, rect, band, card);
    #[cfg(test)]
    if crate::textprobe::bare() {
        return;
    }
    match style() {
        Style::Off => {}
        Style::Blur => blur(canvas, ui.part, rect, band, card),
        Style::Pixel => pixel(canvas, ui.part, rect, band, true),
        Style::PixelFlat => pixel(canvas, ui.part, rect, band, false),
    }
}

#[cfg(test)]
thread_local! {
    /// Each blur of this thread's window frame, and where it lies, device px.
    static DREW: std::cell::RefCell<Vec<(IRect, Band)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn note(canvas: &Canvas, part: Option<IRect>, rect: Rect, band: Band, card: Option<&RRect>) {
    let mut on = rect;
    if card.is_some_and(|card| !on.intersect(card.rect())) {
        return;
    }
    let dev = place(canvas, part, on).map(|at| at.0);
    let dev = dev.and_then(|dev| IRect::intersect(&dev, &canvas.device_clip_bounds()?));
    if let Some(dev) = dev {
        DREW.with_borrow_mut(|all| all.push((dev, band)));
    }
}

/// A window frame begins: the blurs of the one before are forgotten.
#[cfg(test)]
pub(crate) fn frame_begins() {
    DREW.with_borrow_mut(Vec::clear);
}

/// The most blurs of this window frame that lie on one point.
#[cfg(test)]
pub(crate) fn stacked() -> usize {
    DREW.with_borrow(|all| {
        let corners = (all.iter()).flat_map(|a| all.iter().map(|b| (a.0.left, b.0.top)));
        let on = |at| all.iter().filter(|(r, _)| holds(r, at)).count();
        corners.map(on).max().unwrap_or(0)
    })
}

#[cfg(test)]
fn holds(r: &IRect, (x, y): (i32, i32)) -> bool {
    (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y)
}

/// The strongest blur of this window frame on the point `at`, its σ, px. The frame is drawn at its own
/// size.
#[cfg(test)]
pub(crate) fn sigma_at(at: (i32, i32)) -> f32 {
    DREW.with_borrow(|all| {
        let on = all.iter().filter(|(r, _)| holds(r, at));
        let sigma = |(_, band): &(IRect, Band)| band.strength(at.1 as f32) * band.peak();
        on.map(sigma).fold(0.0, f32::max)
    })
}

/// The device rect the band covers, inside the console's `part` of the surface, and the
/// device scale.
fn place(canvas: &Canvas, part: Option<IRect>, rect: Rect) -> Option<(IRect, f32)> {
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
    Some((dev, m.scale_y()))
}

/// The device rect `dev` copied out of the canvas's surface, and the local rect to draw the
/// treated copy back over.
fn snap(canvas: &Canvas, dev: IRect) -> Option<(Image, Rect)> {
    // SAFETY: the surface handle is used within this frame only, while the canvas —
    // owned by that surface — is borrowed by every caller up the stack.
    let mut surface = unsafe { canvas.surface() }?;
    let image = surface.image_snapshot_with_bounds(dev)?;
    let inv = canvas.local_to_device_as_3x3().invert()?;
    let (dst, _) = inv.map_rect(Rect::from_irect(dev));
    Some((image, dst))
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
    let effect = effect(&BLUR, BLUR_SKSL)?;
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

/// The most pixels a tap reaches, as [`BLUR_SKSL`] bounds its loop.
const REACH: usize = 15;
/// [`DOWN`], for counting pixels.
const Q: usize = DOWN as usize;

/// Softens `dev` in the canvas's own pixels as the shaders do, where the canvas is in memory
/// with 8-bit colour: Skia interprets a shader there, at twenty times the cost. False leaves
/// any other canvas, or a clip that is no rectangle, as it was.
fn soften(canvas: &Canvas, dev: IRect, lines: (f32, f32), sigma: f32, full: f32) -> bool {
    use skia_safe::ColorType::{BGRA8888, RGBA8888};
    if !canvas.is_clip_rect() {
        return false;
    }
    let Some(clip) = (canvas.device_clip_bounds()).and_then(|c| IRect::intersect(&c, &dev)) else {
        return true;
    };
    let Some(top) = canvas.access_top_layer_pixels() else {
        return false;
    };
    let whole = top.origin == IPoint::default() && top.info.bounds().contains(dev);
    if !whole || !matches!(top.info.color_type(), BGRA8888 | RGBA8888) {
        return false;
    }
    let from = dev.top as usize * top.row_bytes + dev.left as usize * 4;
    let size = (dev.width() as usize, dev.height() as usize);
    let clip = clip.with_offset((-dev.left, -dev.top));
    soften_pixels(
        &mut top.pixels[from..],
        top.row_bytes,
        size,
        clip,
        lines,
        sigma,
        full,
    );
    true
}

/// [`soften`] over the `w`×`h` pixels at the start of `bytes`, written inside `clip` alone.
fn soften_pixels(
    bytes: &mut [u8],
    stride: usize,
    (w, h): (usize, usize),
    clip: IRect,
    (edge, clear): (f32, f32),
    sigma: f32,
    full: f32,
) {
    let (qw, qh) = (w.div_ceil(Q), h.div_ceil(Q));
    // σ depends on the row alone, so a row shares its weights: the centre's, then each step's.
    let sigmas: Vec<f32> = (0..qh)
        .map(|y| {
            let t = ((clear - (y as f32 + 0.5)) / (clear - edge)).clamp(0.0, 1.0);
            sigma * (t / full).min(1.0)
        })
        .collect();
    let mut small = vec![0.0f32; qw * qh * 4];
    share(&mut small, qw * 4, |from, rows| {
        quarter(bytes, stride, (w, h), from, rows);
        blur_rows(rows, qw, &sigmas[from..]);
    });
    share(bytes, stride, |from, rows| {
        let clip = clip.with_offset((0, -(from as i32)));
        let last = rows.len().div_ceil(stride) as i32;
        if let Some(clip) = IRect::intersect(&clip, &IRect::from_ltrb(0, 0, w as i32, last)) {
            lay_over(&small, (qw, qh), &sigmas, from, rows, stride, clip);
        }
    });
}

/// Threads a step of the blur runs on, the drawing one included. A TV box has four fast cores,
/// and starting a thread costs the drawing one time.
const WORKERS: usize = 3;

/// Runs `work` over the rows of `all`, `line` values each, in one part a thread. `work` takes
/// its part's first row and the part.
fn share<T: Send>(all: &mut [T], line: usize, work: impl Fn(usize, &mut [T]) + Sync) {
    let rows = all.len().div_ceil(line).div_ceil(WORKERS).max(1);
    let work = &work;
    std::thread::scope(|threads| {
        let mut parts = all.chunks_mut(rows * line).enumerate();
        let own = parts.next();
        for (i, part) in parts {
            threads.spawn(move || work(i * rows, part));
        }
        if let Some((_, part)) = own {
            work(0, part);
        }
    });
}

/// Each `Q`×`Q` block's mean, the last ones filled up with the image's edge. `small` starts at
/// row `from`.
fn quarter(bytes: &[u8], stride: usize, (w, h): (usize, usize), from: usize, small: &mut [f32]) {
    let qw = w.div_ceil(Q);
    let mut sums = vec![0u16; qw * Q * 4];
    for (qy, out) in (from..).zip(small.chunks_exact_mut(qw * 4)) {
        sums.fill(0);
        for y in qy * Q..(qy + 1) * Q {
            let row = &bytes[y.min(h - 1) * stride..][..w * 4];
            for (sum, from) in sums.iter_mut().zip(row) {
                *sum += u16::from(*from);
            }
        }
        for x in w..qw * Q {
            sums.copy_within((w - 1) * 4..w * 4, x * 4);
        }
        for (px, block) in out.chunks_exact_mut(4).zip(sums.chunks_exact(Q * 4)) {
            for (c, to) in px.iter_mut().enumerate() {
                let sum = block[c] + block[4 + c] + block[8 + c] + block[12 + c];
                *to = f32::from(sum) / (Q * Q) as f32;
            }
        }
    }
}

/// The normalised weights of a tap's centre and of each step away from it.
fn weights(sigma: f32) -> Vec<f32> {
    if sigma < 0.35 {
        return vec![1.0];
    }
    let reach = ((3.0 * sigma).ceil() as usize).min(REACH);
    let mut weights: Vec<f32> = (0..=reach)
        .map(|i| (-((i * i) as f32) / (2.0 * sigma * sigma)).exp())
        .collect();
    let sum = weights[0] + 2.0 * weights[1..].iter().sum::<f32>();
    weights.iter_mut().for_each(|w| *w /= sum);
    weights
}

fn add(to: &mut [f32], from: &[f32], weight: f32) {
    for (to, from) in to.iter_mut().zip(from) {
        *to += from * weight;
    }
}

/// Blurs `rows` in place, each by its σ.
fn blur_rows(rows: &mut [f32], w: usize, sigmas: &[f32]) {
    let line = w * 4;
    let mut wide = vec![0.0f32; line + 8 * REACH];
    for (out, sigma) in rows.chunks_exact_mut(line).zip(sigmas) {
        wide[4 * REACH..][..line].copy_from_slice(out);
        for x in 0..REACH {
            wide.copy_within(4 * REACH..4 * REACH + 4, x * 4);
            wide[(REACH + w + x) * 4..][..4].copy_from_slice(&out[line - 4..]);
        }
        out.fill(0.0);
        for (i, weight) in weights(*sigma).into_iter().enumerate() {
            add(out, &wide[(REACH - i) * 4..], weight);
            if i > 0 {
                add(out, &wide[(REACH + i) * 4..], weight);
            }
        }
    }
}

/// Blurs `rows` of `src` down the columns, and fades them out toward the clear edge as the
/// shaders' second pass does.
fn blur_columns(src: &[f32], w: usize, sigmas: &[f32], rows: Range<usize>) -> Vec<u8> {
    let line = w * 4;
    let mut soft = vec![0u8; rows.len() * line];
    let mut sum = vec![0.0f32; line];
    for (y, out) in rows.zip(soft.chunks_exact_mut(line)) {
        let sigma = sigmas[y];
        let t = ((sigma - 0.1) / (FADE - 0.1)).clamp(0.0, 1.0);
        let fade = t * t * (3.0 - 2.0 * t);
        sum.fill(0.0);
        for (i, weight) in weights(sigma).into_iter().enumerate() {
            add(&mut sum, &src[y.saturating_sub(i) * line..], weight * fade);
            if i > 0 {
                let below = (y + i).min(sigmas.len() - 1);
                add(&mut sum, &src[below * line..], weight * fade);
            }
        }
        for (to, from) in out.iter_mut().zip(&sum) {
            *to = (from + 0.5) as u8;
        }
    }
    soft
}

/// Draws `small`, blurred down the columns, over the pixels of `bytes` inside `clip`, at `Q`
/// times its size with linear sampling. `bytes` starts at the band's row `from`. A pixel's
/// centre lies an odd number of eighths past a small one's, so eighths weigh it exactly.
fn lay_over(
    small: &[f32],
    (qw, qh): (usize, usize),
    sigmas: &[f32],
    from: usize,
    bytes: &mut [u8],
    stride: usize,
    clip: IRect,
) {
    let line = qw * 4;
    // The two small rows that row `y` lies between, and the second one's weight in eighths.
    let between = |y: usize| {
        let eighths = 2 * (from + y) + 5;
        let second = eighths / 8;
        let weight = (eighths % 8) as u16;
        (second.saturating_sub(1), second.min(qh - 1), weight)
    };
    let (top, bottom) = (clip.top as usize, clip.bottom as usize);
    let first = between(top).0;
    let soft = blur_columns(small, qw, sigmas, first..between(bottom - 1).1 + 1);
    // One small pixel more on each side; the first four pixels made of them start at -2.
    let mut mixed = vec![0u16; line + 8];
    let mut wide = vec![0u8; (qw + 1) * Q * 4];
    let columns = clip.left as usize * 4..clip.right as usize * 4;
    for y in top..bottom {
        let (a, b, part) = between(y);
        let row = |at: usize| &soft[(at - first) * line..][..line];
        let (a, b) = (row(a), row(b));
        for ((to, a), b) in mixed[4..].iter_mut().zip(a).zip(b) {
            *to = u16::from(*a) * (8 - part) + u16::from(*b) * part;
        }
        mixed.copy_within(4..8, 0);
        mixed.copy_within(line..line + 4, line + 4);
        let pairs = mixed.chunks_exact(4).zip(mixed[4..].chunks_exact(4));
        for (to, (a, b)) in wide.chunks_exact_mut(Q * 4).zip(pairs) {
            for (px, part) in to.chunks_exact_mut(4).zip([1u16, 3, 5, 7]) {
                for c in 0..4 {
                    px[c] = ((a[c] * (8 - part) + b[c] * part + 32) >> 6) as u8;
                }
            }
        }
        let out = &mut bytes[y * stride..][columns.clone()];
        let over = wide[8..][columns.clone()].chunks_exact(4);
        for (to, px) in out.chunks_exact_mut(4).zip(over) {
            let keep = 256 - u16::from(px[3]);
            for c in 0..4 {
                to[c] = px[c].saturating_add(((u16::from(to[c]) * keep) >> 8) as u8);
            }
        }
    }
}

fn blur(canvas: &Canvas, part: Option<IRect>, rect: Rect, band: Band, card: Option<&RRect>) {
    let Some((dev, scale)) = place(canvas, part, rect) else {
        return;
    };
    // The band's lines in the copy's own pixels.
    let m = canvas.local_to_device_as_3x3();
    let to_q = |y: f32| (m.map_point((0.0, y)).y - dev.top as f32) / DOWN;
    let lines = (to_q(band.edge), to_q(band.clear));
    let sigma = band.peak() * scale / DOWN;
    let full = band.full();
    if let Some(card) = card {
        blur_on(canvas, dev, card, lines, sigma, full);
        return;
    }
    if soften(canvas, dev, lines, sigma, full) {
        return;
    }
    let Some((image, dst)) = snap(canvas, dev) else {
        return;
    };
    if let Some(soft) = soften_in_shaders(canvas, &image, lines, sigma, full) {
        canvas.draw_image_rect_with_sampling_options(
            &soft,
            None,
            dst,
            SamplingOptions::from(FilterMode::Linear),
            &carrier(),
        );
    }
}

/// The band `dev` of a `card`, blurred within the card's shape. `None`, a shader did not compile.
fn blur_on(
    canvas: &Canvas,
    dev: IRect,
    card: &RRect,
    lines: (f32, f32),
    sigma: f32,
    full: f32,
) -> Option<()> {
    let (image, dst) = snap(canvas, dev)?;
    let (w, h) = (image.width(), image.height());
    // The card in the copy's own pixels.
    let mut to_copy = canvas.local_to_device_as_3x3();
    to_copy.post_translate((-dev.left as f32, -dev.top as f32));
    let (at, corner) = (to_copy.map_rect(card.rect()).0, card.simple_radii().x);
    let corner = corner * to_copy.scale_y();
    let shape = [at.left, at.top, at.right, at.bottom, corner];
    let copy = ChildPtr::Shader(image_shader(&image, FilterMode::Nearest)?);
    let mut paint = carrier();
    let hold = effect(&HOLD, HOLD_SKSL)?;
    paint.set_shader(hold.make_shader(uniforms(&shape), std::slice::from_ref(&copy), None)?);
    let mut held = offscreen(canvas, w, h)?;
    held.canvas().draw_paint(&paint);
    let soft = softened(canvas, &held.image_snapshot(), lines, sigma, 0.0, full)?;
    let down = (
        soft.width() as f32 / w as f32,
        soft.height() as f32 / h as f32,
    );
    let ramp = [lines.0, lines.1, sigma, FADE, full, down.0, down.1];
    let soft = ChildPtr::Shader(image_shader(&soft, FilterMode::Linear)?);
    let whole = Rect::from_iwh(w, h);
    let mut local = Matrix::translate((dst.left, dst.top));
    local.pre_scale(
        (dst.width() / whole.width(), dst.height() / whole.height()),
        None,
    );
    let mix = effect(&MIX, MIX_SKSL)?;
    let data = uniforms(&[&shape[..], &ramp].concat());
    paint.set_shader(mix.make_shader(data, &[copy, soft], Some(&local))?);
    paint.set_blend_mode(BlendMode::Src);
    paint.set_anti_alias(false);
    canvas.draw_rect(dst, &paint);
    Some(())
}

/// The band's copy at quarter size, blurred, with nothing left of it where it is hardly blurred.
fn soften_in_shaders(
    canvas: &Canvas,
    image: &Image,
    lines: (f32, f32),
    sigma: f32,
    full: f32,
) -> Option<Image> {
    softened(canvas, image, lines, sigma, FADE, full)
}

/// The band's copy at quarter size, blurred across and then down. It fades out under the σ `fade`,
/// and nowhere at 0.
fn softened(
    canvas: &Canvas,
    image: &Image,
    lines: (f32, f32),
    sigma: f32,
    fade: f32,
    full: f32,
) -> Option<Image> {
    let (w, h) = (image.width(), image.height());
    let q = (
        (w as f32 / DOWN).ceil() as i32,
        (h as f32 / DOWN).ceil() as i32,
    );
    let half = scaled(canvas, image, (w + 1) / 2, (h + 1) / 2)?;
    let small = scaled(canvas, &half, q.0, q.1)?;
    let across = blur_pass(canvas, &small, q, (1.0, 0.0), lines, sigma, 0.0, full)?;
    blur_pass(canvas, &across, q, (0.0, 1.0), lines, sigma, fade, full)
}

/// A pixel style straight onto the canvas: local coordinates map 1:1 onto the copy's
/// pixels through the shader's matrix, so nothing depends on the backend's spaces.
fn pixel(canvas: &Canvas, part: Option<IRect>, rect: Rect, band: Band, stepped: bool) {
    let Some((dev, scale)) = place(canvas, part, rect) else {
        return;
    };
    let Some((image, dst)) = snap(canvas, dev) else {
        return;
    };
    let Some(effect) = effect(&PIXEL, PIXEL_SKSL) else {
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

    /// The CPU and the shaders give one picture, each channel within rounding, at sizes that
    /// are whole quarters.
    #[test]
    fn the_cpu_softens_as_the_shaders_do() {
        let mut surface = skia_safe::surfaces::raster_n32_premul((96, 64)).unwrap();
        let canvas = surface.canvas();
        canvas.clear(Color::from_rgb(20, 60, 90));
        for i in 0..12 {
            let at = Rect::from_xywh(i as f32 * 7.0, i as f32 * 4.0, 5.0, 9.0);
            let ink = skia_safe::Color4f::new(1.0, i as f32 / 12.0, 0.3, 0.8);
            canvas.draw_rect(at, &crate::theme::fill(ink));
        }
        let src = surface.image_snapshot();
        let bytes = |s: &mut Surface| s.peek_pixels().unwrap().bytes().unwrap().to_vec();
        let copy = || {
            let mut to = skia_safe::surfaces::raster_n32_premul((96, 64)).unwrap();
            to.canvas().draw_image(&src, (0, 0), None);
            to
        };
        for lines in [(0.0, 16.0), (16.0, 0.0)] {
            let (mut shaders, mut cpu) = (copy(), copy());
            let soft = soften_in_shaders(shaders.canvas(), &src, lines, 2.5, 0.7).unwrap();
            let soft = scaled(shaders.canvas(), &soft, 96, 64).unwrap();
            shaders.canvas().draw_image(&soft, (0, 0), None);
            assert!(soften(cpu.canvas(), src.bounds(), lines, 2.5, 0.7));
            let far = (bytes(&mut shaders).iter().zip(&bytes(&mut cpu)))
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(far <= Some(3), "{lines:?}: {far:?} apart");
        }
    }

    /// A size that is no whole quarter keeps a plain colour plain up to its last pixel, and
    /// nothing outside the clip changes.
    #[test]
    fn the_cpu_keeps_a_plain_band_plain() {
        let mut surface = skia_safe::surfaces::raster_n32_premul((15, 9)).unwrap();
        let (paper, ink) = (Color::from_rgb(20, 60, 90), Color::WHITE);
        let dev = IRect::from_xywh(1, 1, 13, 7);
        surface.canvas().clear(paper);
        assert!(soften(surface.canvas(), dev, (2.0, -4.0), 3.0, 0.5));
        let at = |s: &mut Surface, x, y| s.peek_pixels().unwrap().get_color((x, y));
        assert_eq!(at(&mut surface, 1, 7), paper);
        assert_eq!(at(&mut surface, 13, 7), paper);
        // White at the band's right end, softened under a clip that ends before it.
        let canvas = surface.canvas();
        let end = Rect::from_xywh(9.0, 0.0, 6.0, 9.0);
        canvas.draw_rect(end, &crate::theme::fill(ink.into()));
        canvas.clip_irect(IRect::from_xywh(0, 0, 8, 9), None);
        assert!(soften(canvas, dev, (2.0, -4.0), 3.0, 0.5));
        assert_ne!(at(&mut surface, 7, 4), paper);
        assert_eq!(at(&mut surface, 8, 4), paper);
        assert_eq!(at(&mut surface, 9, 4), ink);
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
