//! Paint constructors and layer helpers: [`fill`], [`stroke`], [`shaded`], [`layer`] and the
//! gradient and blur paints built on them. Skia's `Paint::new` leaves anti-aliasing off, so
//! every paint in the crate comes from here. Holds no ink and no frame state.

use skia_safe::{gradient, BlendMode, Canvas, Color4f, MaskFilter, Paint, Point, Rect, TileMode};

/// Anti-aliased fill. Skia's `Paint::new` defaults `fAntiAlias` off, so a
/// bare constructor hard-steps every round-rect and glyph.
pub fn fill(color: Color4f) -> Paint {
    let mut p = Paint::new(color, None);
    p.set_anti_alias(true);
    p
}

/// Stroke of `width` device pixels. Callers that scale by `k` pass `width * k`.
pub fn stroke(color: Color4f, width: f32) -> Paint {
    let mut p = fill(color);
    p.set_style(skia_safe::PaintStyle::Stroke);
    p.set_stroke_width(width);
    p
}

/// Shader paint, opaque by construction. Skia multiplies shader output by
/// the paint's alpha, so an alpha-0 placeholder draws nothing.
pub fn shaded() -> Paint {
    fill(Color4f::new(0.0, 0.0, 0.0, 1.0))
}

/// [`shaded`] as a stroke. Opaque, or Skia scales the gradient's alpha away.
pub fn shaded_stroke(width: f32) -> Paint {
    let mut p = shaded();
    p.set_style(skia_safe::PaintStyle::Stroke);
    p.set_stroke_width(width);
    p
}

/// Radial shade under the in-stream ring so the discs lift off the picture.
/// `alpha` tracks the ring's opening.
pub fn ring_scrim(cx: f32, cy: f32, r: f32, alpha: f32) -> Paint {
    let mut p = shaded();
    let colors = [
        Color4f::new(0.0, 0.0, 0.0, 0.36 * alpha),
        Color4f::new(0.0, 0.0, 0.0, 0.14 * alpha),
    ];
    p.set_shader(gradient::shaders::radial_gradient(
        (Point::new(cx, cy), r),
        &gradient::Gradient::new(
            gradient::Colors::new_evenly_spaced(&colors, TileMode::Clamp, None),
            gradient::Interpolation::default(),
        ),
        None,
    ));
    p
}

/// Blurred black under a disc or card. Lifts translucent glass off a moving picture.
pub fn soft_shadow(alpha: f32, sigma: f32) -> Paint {
    let mut p = fill(Color4f::new(0.0, 0.0, 0.0, alpha));
    p.set_mask_filter(MaskFilter::blur(skia_safe::BlurStyle::Normal, sigma, None));
    p
}

/// Blurred white stroke. Drawn under the crisp ring so the glow bleeds past the edge.
pub fn glow_ring(alpha: f32, width: f32, sigma: f32) -> Paint {
    let mut p = stroke(Color4f::new(1.0, 1.0, 1.0, alpha), width);
    p.set_mask_filter(MaskFilter::blur(skia_safe::BlurStyle::Normal, sigma, None));
    p
}

/// Top-edge hairline. The stream cannot backdrop-blur, so this is the glass edge.
pub fn rim_light(top: f32, bottom: f32, alpha: f32, width: f32) -> Paint {
    let mut p = shaded_stroke(width);
    let colors = [
        Color4f::new(1.0, 1.0, 1.0, alpha),
        Color4f::new(1.0, 1.0, 1.0, 0.0),
    ];
    p.set_shader(gradient::shaders::linear_gradient(
        (Point::new(0.0, top), Point::new(0.0, bottom)),
        &gradient::Gradient::new(
            gradient::Colors::new_evenly_spaced(&colors, TileMode::Clamp, None),
            gradient::Interpolation::default(),
        ),
        None,
    ));
    p
}

/// `save_layer` paint: filters only, no geometry, so AA is a no-op. Own constructor
/// so the AA guard can tell a compositing paint from a drawing one.
pub fn layer() -> Paint {
    Paint::default()
}

/// A 10/10/10/2 canvas has two bits of alpha, so a fade or a mask layered on it steps in
/// quarters: the layer goes F16 there. Every `save_layer` in the crate carries this.
pub fn layer_flags(canvas: &Canvas) -> skia_safe::canvas::SaveLayerFlags {
    use skia_safe::ColorType::{BGRA1010102, RGBA1010102};
    if matches!(canvas.image_info().color_type(), RGBA1010102 | BGRA1010102) {
        skia_safe::canvas::SaveLayerFlags::F16_COLOR_TYPE
    } else {
        skia_safe::canvas::SaveLayerFlags::empty()
    }
}

#[cfg(test)]
thread_local! {
    /// How many [`save_layer_alpha`] has begun.
    pub(crate) static LAYERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `Canvas::save_layer_alpha_f` with [`layer_flags`].
pub fn save_layer_alpha(canvas: &Canvas, bounds: impl Into<Option<Rect>>, alpha: f32) -> usize {
    save_layer_as(canvas, bounds, alpha, BlendMode::SrcOver)
}

/// [`save_layer_alpha`] that goes onto what is there by `mode`.
pub fn save_layer_as(
    canvas: &Canvas,
    bounds: impl Into<Option<Rect>>,
    alpha: f32,
    mode: BlendMode,
) -> usize {
    #[cfg(test)]
    LAYERS.set(LAYERS.get() + 1);
    let mut paint = layer();
    paint.set_alpha_f(alpha).set_blend_mode(mode);
    let bounds = bounds.into();
    let mut rec = skia_safe::canvas::SaveLayerRec::default()
        .paint(&paint)
        .flags(layer_flags(canvas));
    if let Some(b) = bounds.as_ref() {
        rec = rec.bounds(b);
    }
    canvas.save_layer(&rec)
}

/// Linear + linear mipmap. `draw_image_rect` defaults to nearest with no mipmaps;
/// a poster shrunk into a cell then drops whole source rows.
pub fn art_sampling() -> skia_safe::SamplingOptions {
    skia_safe::SamplingOptions::new(skia_safe::FilterMode::Linear, skia_safe::MipmapMode::Linear)
}
