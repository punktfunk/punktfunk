//! A list's row as its screen describes it, and what the kit draws and measures a list with: the
//! row's painter, the soft edges of a scroll, the trays and the foot band.

use super::heading::Kind;
use crate::anim::EntranceAt;
use crate::theme::{corner, fill, space, stroke, Fonts, Frame, PanelStroke, Styled};
use crate::theme::{Tone, Type, ACCENT, HALF_CAP};
use skia_safe::{gradient, Canvas, Color4f, PathBuilder, RRect, Rect};

/// What sits at a row's trailing end. [`Value`](Self::Value) is the console's own row —
/// text, `‹ ›` when adjustable. The rest are the pointer shells' controls (a switch, a
/// track), drawn so a hover-to-focus pointer and a pad read the same row.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Control {
    #[default]
    Value,
    /// A switch, on or off. The value string is not drawn.
    Toggle(bool),
    /// A track filled to `frac` ∈ [0, 1], the value string beside it.
    Slider(f32),
}

/// One row, rebuilt by the screen each frame. `..RowSpec::default()` fills what a row
/// does not name.
#[derive(Clone, PartialEq)]
pub struct RowSpec {
    /// Header above this row; only the first row of a group carries it.
    pub header: Option<&'static str>,
    pub label: String,
    /// What finds the row's state again next frame as rows come, go and move: a setting's id,
    /// never its words. `None` keys the row by its place, for a list whose rows stay put.
    pub id: Option<String>,
    /// `None` = action row: the label alone, where every row's label starts.
    pub value: Option<String>,
    /// Dim the value as a placeholder when the field is empty.
    pub value_dim: bool,
    /// Live-edit caret; this is the row the keyboard types into.
    pub caret: bool,
    /// ‹ › while focused; left/right steps the value.
    pub adjustable: bool,
    /// Dimmed when not actionable (a setting that depends on another being on).
    pub enabled: bool,
    pub control: Control,
    /// Lucide mark before the label (`icons::by_name`).
    pub icon: Option<&'static str>,
    /// One line under the label, small: why a row is locked, what a value costs.
    pub note: Option<String>,
    /// A loss: label and value in the error tone.
    pub danger: bool,
    /// Accent dot at the value's trailing end — a value this scope overrides.
    pub dot: bool,
    /// A grip before the label: the row can be picked up and moved.
    pub handle: bool,
    /// The row is picked up — the grip lights and the row reads as in hand.
    pub held: bool,
}

impl Default for RowSpec {
    fn default() -> Self {
        RowSpec {
            header: None,
            label: String::new(),
            id: None,
            value: None,
            value_dim: false,
            caret: false,
            adjustable: false,
            enabled: true,
            control: Control::Value,
            icon: None,
            note: None,
            danger: false,
            dot: false,
            handle: false,
            held: false,
        }
    }
}

impl RowSpec {
    pub fn field(label: impl Into<String>, value: String, placeholder: &str) -> RowSpec {
        let empty = value.is_empty();
        RowSpec {
            label: label.into(),
            value: Some(if empty {
                placeholder.to_string()
            } else {
                value
            }),
            value_dim: empty,
            ..RowSpec::default()
        }
    }

    pub fn action(label: impl Into<String>, enabled: bool) -> RowSpec {
        RowSpec {
            label: label.into(),
            enabled,
            ..RowSpec::default()
        }
    }

    /// The row as a screen reader speaks it: "label, value", or the label alone on an action
    /// row.
    pub(crate) fn spoken(&self) -> String {
        match &self.value {
            Some(value) => format!("{}, {value}", self.label),
            None => self.label.clone(),
        }
    }

    /// A switch row. Activate flips it; the switch draws in place of the On/Off value string.
    pub fn toggle(label: impl Into<String>, on: bool) -> RowSpec {
        RowSpec {
            label: label.into(),
            value: Some(
                if on {
                    pf_l10n::common::common_on()
                } else {
                    pf_l10n::common::common_off()
                }
                .into(),
            ),
            control: Control::Toggle(on),
            ..RowSpec::default()
        }
    }

    /// A stepped pick: the value with `‹ ›`, Activate cycles it forward.
    pub fn choice(label: impl Into<String>, value: impl Into<String>) -> RowSpec {
        RowSpec {
            label: label.into(),
            value: Some(value.into()),
            adjustable: true,
            ..RowSpec::default()
        }
    }

    /// A track at `frac`, with `value` as its readout; left/right step it.
    pub fn slider(label: impl Into<String>, value: impl Into<String>, frac: f32) -> RowSpec {
        RowSpec {
            label: label.into(),
            value: Some(value.into()),
            adjustable: true,
            control: Control::Slider(frac.clamp(0.0, 1.0)),
            ..RowSpec::default()
        }
    }

    pub fn with_icon(mut self, icon: &'static str) -> RowSpec {
        self.icon = Some(icon);
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> RowSpec {
        self.note = Some(note.into());
        self
    }

    pub fn with_header(mut self, header: &'static str) -> RowSpec {
        self.header = Some(header);
        self
    }

    /// Greyed, with the reason under the label. Still focusable, so the reason can be read.
    pub fn locked(mut self, why: impl Into<String>) -> RowSpec {
        self.enabled = false;
        self.adjustable = false;
        self.note = Some(why.into());
        self
    }

    /// A drag grip before the label, `held` while the row is picked up.
    pub fn with_handle(mut self, held: bool) -> RowSpec {
        self.handle = true;
        self.held = held;
        self
    }
}

pub const ROW_H: f64 = 50.0;
/// Full blur under pinned text, design units: Glur's radius on the Apple gamepad trays.
const TRAY_SIGMA: f64 = 14.0;
/// How far a tray notionally runs past the glass, design units. At more than this, words under the
/// top bar lie on less than 40 % of the full blur.
const TRAY_OVERHANG: f64 = 66.0;
/// The field being typed into: its edge in the accent, and the accent's wash over its plate.
const CARET_EDGE: f32 = 0.7;
const CARET_WASH: f32 = 0.30;
/// A disabled action row's label: a shade over the off rank, with no value to carry the row.
const ACTION_OFF: f32 = 0.35;
/// How far a press past either end of a slider's track still grabs it, dp.
const TRACK_REACH: f64 = 8.0;
/// A slider's track, and its fill while the row is disabled.
const TRACK: f32 = 0.18;
const TRACK_OFF: f32 = 0.35;
/// The chevrons' strength on a focused row.
const CHEVRON: f32 = 0.6;

/// The screen edge a [`tray`] leans on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Toward {
    Top,
    Bottom,
}

/// The backdrop under pinned text: what already lies under `rect` blurs from nothing on
/// its content side to full on its `toward` side. It has no colour of its own on any
/// background: text reads on the blur. Draw it after what scrolls under, before the text;
/// trays stacked edge to edge ramp on from each other without a seam. `strength` is 1, and less
/// where a sheet comes, whose frost takes the place of this blur.
pub fn tray(canvas: &Canvas, ui: &Frame, rect: Rect, toward: Toward, k: f64, strength: f32) {
    tray_on(canvas, ui, None, rect, toward, k, strength);
}

/// [`tray`] on the whole screen, or within the shape of a `card`.
fn tray_on(
    canvas: &Canvas,
    ui: &Frame,
    card: Option<&RRect>,
    rect: Rect,
    toward: Toward,
    k: f64,
    strength: f32,
) {
    if rect.height() < 1.0 || strength <= 0.0 {
        return;
    }
    let band = tray_band(rect, toward, k);
    let sigma = band.sigma * strength;
    let band = crate::blur::Band { sigma, ..band };
    crate::blur::backdrop_on(canvas, ui, rect, band, card);
}

/// The trays of a list that runs on to both ends of its `card`, under what stands over and under its
/// own `rect`. Each comes with what is `scrolled` past that end, the offset and its reach, so a list
/// at rest on an end is sharp there. They start a run-up inside `rect`, at most `soft` px, which is
/// as deep as leaves the row in focus whole. `there` is how strong the card stands.
pub(crate) fn end_trays(
    canvas: &Canvas,
    ui: &Frame,
    card: &RRect,
    rect: Rect,
    scrolled: (f32, f32),
    (soft, there): (f32, f32),
    k: f64,
) {
    let lead = soft
        .min((TRAY_LEAD * k) as f32)
        .clamp(1.0, (rect.height() / 2.0).max(1.0));
    let strength = |past: f32| (past / lead).clamp(0.0, 1.0) * there;
    let (offset, max) = scrolled;
    let (all, on) = (card.rect(), Some(card));
    let top = Rect::from_ltrb(all.left, all.top, all.right, rect.top + lead);
    let foot = Rect::from_ltrb(all.left, rect.bottom - lead, all.right, all.bottom);
    tray_on(canvas, ui, on, top, Toward::Top, k, strength(offset));
    tray_on(
        canvas,
        ui,
        on,
        foot,
        Toward::Bottom,
        k,
        strength(max - offset),
    );
}

/// A tray's ramp over `rect`.
fn tray_band(rect: Rect, toward: Toward, k: f64) -> crate::blur::Band {
    let (edge, clear) = match toward {
        Toward::Top => (rect.top, rect.bottom),
        Toward::Bottom => (rect.bottom, rect.top),
    };
    crate::blur::Band {
        edge,
        clear,
        sigma: (TRAY_SIGMA * k) as f32,
        over: (TRAY_OVERHANG * k) as f32,
    }
}

/// The band at a screen's foot, on the shell's bottom tray: a focused title with its
/// provenance, or one detail line led by a mark. The shell's tray reaches in by the band's
/// height ([`crate::screens::Screen::foot`]), so one tray serves every screen.
#[derive(Default)]
pub struct Foot<'a> {
    /// Centred, bold: the focused game.
    pub title: Option<&'a str>,
    /// Under the title, as written: where it comes from.
    pub subtitle: Option<&'a str>,
    /// A short note on the leading margin, on the subtitle's line.
    pub note: Option<&'a str>,
    /// One explainer line at the band's top.
    pub detail: Option<&'a str>,
    /// Icon name leading `detail`.
    pub mark: Option<&'a str>,
    /// A scrim deepening toward the foot: posters are too bright for white on blur alone.
    pub deep: bool,
}

/// Band heights, design units: a title with its line, or one detail line.
pub const FOOT_TITLE_H: f64 = 66.0;
pub const FOOT_DETAIL_H: f64 = 34.0;
/// A tray's run-up into rows that bleed under pinned text, design units: the ramp starts
/// this far before the text, which then sits at 40 % of full blur or more.
pub const TRAY_LEAD: f64 = 30.0;
/// The detail line's top, in from its band's.
const FOOT_DETAIL_TOP: f64 = 6.0;
/// The detail's words start this far in when a mark leads them.
const FOOT_MARK_LEAD: f64 = 22.0;

impl Foot<'_> {
    /// Over `band`, the tray already under it; the detail runs from `left` to `right`. On a remote,
    /// which has no hint bar, it leaves for a toast as that does ([`Frame::foot`]).
    pub fn paint(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        band: Rect,
        across: (f64, f64),
        k: f64,
    ) {
        let leaves = ui.foot < 1.0 && ui.glyphs == crate::glyphs::GlyphStyle::Remote;
        if leaves {
            crate::theme::save_layer_alpha(canvas, None, ui.foot);
        }
        self.words(canvas, ui, fonts, band, across, k);
        if leaves {
            canvas.restore();
        }
    }

    fn words(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        band: Rect,
        (left, right): (f64, f64),
        k: f64,
    ) {
        if self.deep {
            let clip = canvas.local_clip_bounds().unwrap_or(band);
            let back = Rect::from_ltrb(
                clip.left.min(band.left),
                band.top,
                clip.right.max(band.right),
                clip.bottom.max(band.bottom),
            );
            let deep = band.top + (FOOT_TITLE_H * 0.45 * k) as f32;
            let colors = [ui.shade(0.0), ui.shade(0.42)];
            let mut scrim = crate::theme::shaded();
            scrim.set_shader(gradient::shaders::linear_gradient(
                (
                    skia_safe::Point::new(band.left, band.top),
                    skia_safe::Point::new(band.left, deep),
                ),
                &gradient::Gradient::new(
                    gradient::Colors::new_evenly_spaced(&colors, skia_safe::TileMode::Clamp, None),
                    gradient::Interpolation::default(),
                ),
                None,
            ));
            canvas.draw_rect(back, &scrim);
        }
        let cx = f64::from(band.center_x());
        let max_w = f64::from(band.width()) - 2.0 * ui.edge(k);
        let third = ui.ink(Tone::THIRD);
        if let Some(title) = self.title {
            let words = fonts.at(Type::SECTION, k);
            let tw = f64::from(words.measure(title)).min(max_w);
            let base = f64::from(band.top) + 32.0 * k;
            words.draw_clipped(
                canvas,
                title,
                cx - tw / 2.0,
                base,
                ui.ink(Tone::FULL),
                max_w,
            );
        }
        let base = f64::from(band.top) + 53.0 * k;
        if let Some(note) = self.note {
            let x = f64::from(band.left) + ui.edge(k);
            fonts
                .at(Type::FINE, k)
                .draw_clipped(canvas, note, x, base, third, max_w / 3.0);
        }
        if let Some(sub) = self.subtitle {
            let words = fonts.at(Type::BADGE, k);
            let tw = f64::from(words.measure(sub));
            words.draw(canvas, sub, cx - tw / 2.0, base, third);
        }
        if let Some(detail) = self.detail.filter(|d| !d.is_empty()) {
            let top = f64::from(band.top) + FOOT_DETAIL_TOP * k;
            let mark = self.mark.and_then(crate::icons::by_name);
            let lead = self.mark_lead(k);
            let ink = third;
            let (x, w) = (left + lead, right - left - lead);
            fonts
                .at(Type::CAPTION, k)
                .leading(canvas, detail, ink, x, top, w);
            if let Some(mark) = mark {
                let (cx, cy) = ((left + 7.0 * k) as f32, (top + 8.0 * k) as f32);
                crate::icons::draw_icon(canvas, mark, cx, cy, (14.0 * k) as f32, k as f32, ink);
            }
        }
    }

    /// The band [`paint`](Self::paint) takes for the detail across `left..right`, px: one
    /// line's band, and a line more for each line the detail wraps onto.
    pub fn detail_band(&self, ui: &Frame, fonts: &Fonts, (left, right): (f64, f64), k: f64) -> f64 {
        let band = FOOT_DETAIL_H * k;
        let Some(detail) = self.detail.filter(|d| !d.is_empty()) else {
            return band;
        };
        let (words, ink) = (fonts.at(Type::CAPTION, k), ui.ink(Tone::THIRD));
        let w = right - left - self.mark_lead(k);
        let first = detail.chars().next().map_or(0, char::len_utf8);
        let all = words.leading_height(detail, ink, w);
        let line = words.leading_height(&detail[..first], ink, w);
        band + (all - line).max(0.0)
    }

    /// Where the detail's words start after its mark, px.
    fn mark_lead(&self, k: f64) -> f64 {
        match self.mark.and_then(crate::icons::by_name) {
            Some(_) => FOOT_MARK_LEAD * k,
            None => 0.0,
        }
    }
}

/// A section header's band above its row, and its baseline's rise over the row: the text
/// stays clear of the plate, stretched in flight, on the row below.
pub(crate) const HEADER_H: f64 = 44.0;
pub(crate) const HEADER_RISE: f64 = 18.0;
pub const ROW_MAX_W: f64 = 620.0;
/// The least height a list keeps when a tray takes the screen's foot, dp: two rows and the
/// gap between them.
pub const LIST_FLOOR: f64 = 2.0 * ROW_H + space::ROW_GAP;
/// Air over a form's blurb, and between it and the first row, dp: the plate's outset and then some.
pub(crate) const BLURB_TOP: f64 = 2.0;
pub(crate) const BLURB_GAP: f64 = 20.0;

/// The gutter a status dot takes at the end of every row's value field, when any row has one.
pub(crate) fn dot_gutter(rows: &[RowSpec], k: f64) -> f64 {
    if rows.iter().any(|r| r.dot) {
        16.0 * k
    } else {
        0.0
    }
}

/// A slider row's track at `cell`, inside its value field; empty on any other row.
fn track_rect(cell: Rect, row: &RowSpec, k: f64, dot_gutter: f64) -> Rect {
    if row.value.is_none() || !matches!(row.control, Control::Slider(_)) {
        return Rect::new_empty();
    }
    let row_w = f64::from(cell.width()) - dot_gutter;
    let chevron_w = if row.adjustable { 18.0 * k } else { 0.0 };
    let (tw, th) = (120.0 * k, 6.0 * k);
    let right = f64::from(cell.left) + row_w - 16.0 * k - chevron_w;
    Rect::from_xywh(
        (right - tw) as f32,
        (f64::from(cell.center_y()) - th / 2.0) as f32,
        tw as f32,
        th as f32,
    )
}

/// How far along its slider's track, 0–1, `x` is on `row`, `w` wide. A press as far as
/// [`TRACK_REACH`] past an end is on that end. `None` beside it, and on any other row.
/// `dot_gutter` is that of the list. Design units.
pub(crate) fn track_at(row: &RowSpec, x: f64, w: f64, dot_gutter: f64) -> Option<f32> {
    let cell = Rect::from_wh(w as f32, ROW_H as f32);
    let track = track_rect(cell, row, 1.0, dot_gutter);
    let (x, reach) = (x as f32, TRACK_REACH as f32);
    let on = !track.is_empty() && x >= track.left - reach && x < track.right + reach;
    on.then(|| ((x - track.left) / track.width()).clamp(0.0, 1.0))
}

/// How far a stepped value slips, design units. The value it takes over from fades out as it does.
const SLIP_DP: f64 = 14.0;
/// Mount rise, design units: the same as the carousel's `crate::anim::ENTER_RISE`.
pub(crate) const ROW_RISE: f64 = 12.0;

/// Room above a list's first row and left of its column for the plate's outset, design units.
pub(crate) const PLATE_AIR: f64 = 12.0;
/// A scroller's soft edge, design units: where content hides past an edge, this much of
/// the scroller fades and blurs toward it.
pub(crate) const SOFT_EDGE: f64 = 40.0;

/// Paints a scroller through `paint` inside `view`, with soft edges where content hides
/// past `rect`: `scrolled` is its offset and reach. A scroller at rest on its top keeps a
/// crisp top; pinned text past it sits on the field, never on a row.
pub fn soft_scroll(
    canvas: &Canvas,
    ui: &Frame,
    view: Rect,
    rect: Rect,
    scrolled: (f32, f32),
    k: f64,
    paint: impl FnOnce(),
) {
    let soft = (SOFT_EDGE * k) as f32;
    soft_scroll_by(canvas, ui, view, rect, scrolled, (soft, 1.0), k, paint);
}

/// [`soft_scroll`] with edges `soft` px deep, whose blur has the strength `blurs`, 0–1.
#[allow(clippy::too_many_arguments)]
pub(crate) fn soft_scroll_by(
    canvas: &Canvas,
    ui: &Frame,
    view: Rect,
    rect: Rect,
    (offset, max): (f32, f32),
    (soft, blurs): (f32, f32),
    k: f64,
    paint: impl FnOnce(),
) {
    let soft = soft.max(1.0);
    let above = (offset / soft).clamp(0.0, 1.0);
    let below = ((max - offset) / soft).clamp(0.0, 1.0);
    let edged = above > 0.0 || below > 0.0;
    // The layer holds a focus plate's shadow past the viewport, as an unscrolled list shows it.
    let reach = crate::render::PLATE_SHADOW_REACH * k as f32;
    let layer = view.with_outset((reach, reach));
    if edged {
        canvas.save_layer(
            &skia_safe::canvas::SaveLayerRec::default()
                .bounds(&layer)
                .flags(crate::theme::layer_flags(canvas)),
        );
    }
    paint();
    if edged {
        let depth = (soft, blurs);
        soft_edges(canvas, ui, (layer, view), rect, depth, (above, below), k);
    }
}

/// [`soft_scroll`]'s fade for a scroller that shares its drawing with chrome beside it: only
/// what `paint` draws inside `rect` fades, over `depth` px at each end, and nothing blurs.
pub fn soft_inside(
    canvas: &Canvas,
    rect: Rect,
    scrolled: (f32, f32),
    depth: f32,
    paint: impl FnOnce(),
) {
    soft_inside_on(canvas, rect, scrolled, false, depth, paint);
}

/// Paints through `paint` in `view`, fading what lies above `top` to nothing over `depth` px.
pub fn fade_above(canvas: &Canvas, view: Rect, top: f32, depth: f32, paint: impl FnOnce()) {
    let rec = skia_safe::canvas::SaveLayerRec::default().bounds(&view);
    canvas.save_layer(&rec.flags(crate::theme::layer_flags(canvas)));
    paint();
    let from = top - depth;
    // The mask keeps what is under its last stop whole.
    let mask = fade_mask((from, from + 2.0 * depth), false, depth, (1.0, 0.0));
    canvas.draw_rect(view, &mask);
    canvas.restore();
}

/// [`soft_inside`] for a scroller that runs sideways: its left and right ends fade.
pub fn soft_across(
    canvas: &Canvas,
    rect: Rect,
    scrolled: (f32, f32),
    k: f64,
    paint: impl FnOnce(),
) {
    soft_inside_on(canvas, rect, scrolled, true, (SOFT_EDGE * k) as f32, paint);
}

fn soft_inside_on(
    canvas: &Canvas,
    rect: Rect,
    (offset, max): (f32, f32),
    across: bool,
    soft: f32,
    paint: impl FnOnce(),
) {
    let strength = (
        (offset / soft).clamp(0.0, 1.0),
        ((max - offset) / soft).clamp(0.0, 1.0),
    );
    if strength == (0.0, 0.0) {
        return paint();
    }
    let rec = skia_safe::canvas::SaveLayerRec::default().flags(crate::theme::layer_flags(canvas));
    canvas.save_layer(&rec);
    paint();
    let span = match across {
        true => (rect.left, rect.right),
        false => (rect.top, rect.bottom),
    };
    canvas.draw_rect(rect, &fade_mask(span, across, soft, strength));
    canvas.restore();
}

/// A DstIn paint that keeps the span `from`..`to`, down or `across`, whole but for `depth` at
/// each end, where it keeps `1 − strength` at the edge itself.
fn fade_mask(
    (from, to): (f32, f32),
    across: bool,
    depth: f32,
    strength: (f32, f32),
) -> skia_safe::Paint {
    use skia_safe::{colors::BLACK, BlendMode, Point, TileMode};
    let (start, end) = strength;
    let alpha = |a: f32| Color4f { a, ..BLACK };
    let edge = (depth / (to - from).max(1.0)).min(0.5);
    let colors = [alpha(1.0 - start), alpha(1.0), alpha(1.0), alpha(1.0 - end)];
    let pos = [0.0, edge, 1.0 - edge, 1.0];
    let at = |v: f32| match across {
        true => Point::new(v, 0.0),
        false => Point::new(0.0, v),
    };
    let mut p = crate::theme::fill(alpha(1.0));
    p.set_blend_mode(BlendMode::DstIn);
    p.set_shader(gradient::shaders::linear_gradient(
        (at(from), at(to)),
        &gradient::Gradient::new(
            gradient::Colors::new(&colors, Some(&pos), TileMode::Clamp, None),
            gradient::Interpolation::default(),
        ),
        None,
    ));
    p
}

/// Closes the `layer` a list painted into with its soft edges. `strength` is how much hides
/// past the top and the bottom, 0–1, so a list resting on its first row keeps a crisp top.
/// Rows fade toward an edge and what is left blurs on a tray's ramp, as a scroll view's edge
/// does on Apple's systems. A steeper ramp draws a row's words out toward the edge. Pinned
/// text past the list sits on the field, never on a row. What the layer holds past an end, a
/// plate's shadow, fades as that end does.
fn soft_edges(
    canvas: &Canvas,
    ui: &Frame,
    (layer, view): (Rect, Rect),
    rect: Rect,
    (depth, blurs): (f32, f32),
    strength: (f32, f32),
    k: f64,
) {
    let (top, bottom) = strength;
    let span = (rect.top, rect.bottom);
    canvas.draw_rect(layer, &fade_mask(span, false, depth, strength));
    canvas.restore();
    // The blur stays over the list's own rect: past its sides lies what the list does not own.
    let (l, r) = (view.left.max(rect.left), view.right.min(rect.right));
    let blur = |band: Rect, toward: Toward, strength: f32| {
        let edge = Rect::from_ltrb(l, band.top.max(rect.top), r, band.bottom.min(rect.bottom));
        let mut b = tray_band(edge, toward, k);
        b.sigma *= strength * blurs;
        crate::blur::backdrop(canvas, ui, band, b);
    };
    if blurs <= 0.0 {
        return;
    }
    if top > 0.0 {
        let band = Rect::from_ltrb(l, view.top, r, rect.top + depth);
        blur(band, Toward::Top, top);
    }
    if bottom > 0.0 {
        let band = Rect::from_ltrb(l, rect.bottom - depth, r, view.bottom);
        blur(band, Toward::Bottom, bottom);
    }
}

/// Where a list rests around row `cursor` of `len`, and how deep its soft edges are, px. `at`
/// is a row's rect before scrolling. The focused row is centred with a whole row on each side
/// where those three stand clear of the edges. Where they cannot, the focused row and the next
/// one are centred, and the edges shrink to what is left: each takes at most the row past the
/// pair, never a neighbour. A pair taller than `rect` rests with the focused row whole.
pub(crate) fn rest(
    at: impl Fn(usize) -> Option<Rect>,
    cursor: usize,
    len: usize,
    rect: Rect,
    k: f64,
) -> (Option<f32>, f32) {
    let soft = (SOFT_EDGE * k) as f32;
    let Some(c) = at(cursor) else {
        return (None, soft);
    };
    let above = cursor.checked_sub(1).and_then(&at).unwrap_or(c);
    let below = at(cursor + 1).unwrap_or(c);
    let left = |a: Rect, b: Rect| (rect.height() - (b.bottom - a.top)) / 2.0;
    if left(above, below) >= (space::ROW_GAP * k) as f32 {
        return (Some(c.center_y()), soft.min(left(above, below)));
    }
    let (a, b) = if cursor + 1 < len {
        (c, below)
    } else {
        (above, c)
    };
    let half = rect.height() / 2.0;
    let centre = ((a.top + b.bottom) / 2.0)
        .min(c.top + half)
        .max(c.bottom - half);
    (Some(centre), soft.min(left(a, b)).max(0.0))
}

/// A row across frames: its [`RowSpec::id`] and how many rows above it carry the same id, or
/// its place in the list where it has none. Never its label: one label can name two rows,
/// and a label changes with the row's state and with the language.
pub(crate) type RowKey = (Option<String>, usize);

pub(crate) fn row_key(rows: &[RowSpec], i: usize) -> RowKey {
    match &rows[i].id {
        Some(id) => {
            let twins = rows[..i]
                .iter()
                .filter(|r| r.id.as_ref() == Some(id))
                .count();
            (Some(id.clone()), twins)
        }
        None => (None, i),
    }
}

/// How much of the recoil a row takes, `steps` rows from the cursor. The rows nearest it move
/// most, the far end least, so the list compresses like a spring rather than shifting as a
/// block.
pub(crate) fn whip(steps: usize) -> f64 {
    1.0 / (1.0 + 0.12 * steps as f64)
}

/// A stepped value on its way to its place, and the one that makes way for it. Design units.
#[derive(Clone, Copy)]
pub(crate) struct Slip<'a> {
    was: &'a str,
    /// Where the former value stands from the new one.
    offset: f64,
    /// How far the new value is from its place, and how far it was when it set out.
    pos: f64,
    arm: f64,
}

impl Slip<'_> {
    /// From `was` by a step `way`, 1 or −1. The new value has `left` steps to go of `from`.
    pub(crate) fn of(was: &str, way: f64, left: f64, from: f64) -> Slip<'_> {
        Slip {
            was,
            offset: -SLIP_DP * way,
            pos: SLIP_DP * left,
            arm: SLIP_DP * from,
        }
    }
}

/// What moves in a row this frame, beside the cell it lies in.
#[derive(Clone, Copy)]
pub(crate) struct RowLook<'a> {
    /// How far the row's inks have gone to the focused ones, 0–1.
    pub(crate) focus: f64,
    /// Where the switch's knob stands, 0–1.
    pub(crate) knob: f64,
    pub(crate) arrived: EntranceAt,
    /// Down by this much: the recoil of a refused step, px.
    pub(crate) recoil: f64,
    pub(crate) slip: Option<Slip<'a>>,
    pub(crate) in_card: bool,
}

impl RowLook<'_> {
    /// `row` at `cell`, its laid-out rect. Recoil, entrance rise and focus move the drawing,
    /// never the rect a pointer hits.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        row: &RowSpec,
        cell: Rect,
        k: f64,
        dot_gutter: f64,
    ) {
        let (f, ent) = (self.focus, self.arrived);
        let (x0, row_w) = (f64::from(cell.left), f64::from(cell.width()));
        let top = f64::from(cell.top) + self.recoil + (1.0 - ent.travel) * ROW_RISE * k;
        if let Some(header) = row.header {
            let (x, base) = (x0 + 16.0 * k, top - HEADER_RISE * k);
            super::heading::draw(canvas, ui, fonts, Kind::Group, None, header, x, base, k);
        }
        let cy = top + ROW_H * k / 2.0;
        canvas.save();
        // Per-row layer only while arriving (panel + two text runs). Bounds
        // are the row rect so this is never a full-screen pass.
        let fading = ent.fade < 1.0;
        if fading {
            let bounds = Rect::from_xywh(x0 as f32, top as f32, row_w as f32, (ROW_H * k) as f32);
            crate::theme::save_layer_alpha(canvas, bounds, ent.fade as f32);
        }
        let r = Rect::from_xywh(x0 as f32, top as f32, row_w as f32, (ROW_H * k) as f32);
        // The field being typed into keeps its accent; focus is the plate behind the row.
        let (stroke, tint) = if row.caret {
            (PanelStroke::Brand(CARET_EDGE), Some(ui.accent(CARET_WASH)))
        } else {
            (PanelStroke::QUIET, None)
        };
        if !self.in_card || row.caret {
            let plate = corner::BLOCK as f32;
            crate::theme::panel(canvas, ui, r, plate, tint, stroke, k as f32);
        }

        // A note under the label lifts the label; the two share the row's height. The value
        // stays on the row's centre line with the switch and the chevrons: lifted with the
        // label it would sit above them.
        let label = fonts.at(Type::ROW, k);
        let centred = cy + label.size() * HALF_CAP;
        let baseline = if row.note.is_some() {
            cy - 2.0 * k
        } else {
            centred
        };
        let label_x = paint_leading(canvas, ui, row, x0 + 16.0 * k, cy, k);
        // The dot marks the row's value, so it reads as part of that group, outboard of
        // the value. The gutter is reserved on every row, or one marked row pulls its own value
        // in past its neighbours'.
        if row.dot {
            canvas.draw_circle(
                ((x0 + row_w - 12.0 * k) as f32, cy as f32),
                (4.0 * k) as f32,
                &fill(ui.accent(ACCENT)),
            );
        }
        let row_w = row_w - dot_gutter;
        if let Some(note) = &row.note {
            let (ink, base) = (ui.ink(Tone::THIRD), cy + 14.0 * k);
            let fine = fonts.at(Type::FINE, k);
            fine.draw_clipped(canvas, note, label_x, base, ink, row_w * 0.6);
        }
        let off = match row.value {
            None => ui.fg(ACTION_OFF),
            Some(_) => ui.ink(Tone::THIRD),
        };
        let ink = row_tone(row, ui.ink(Tone::FULL), off);
        // A state (a choice, a readout, a switch) stays whole: the label ends one control's gap
        // before it. A disabled row's value is its reason, which shortens to what the label leaves.
        let label_w = f64::from(label.measure(&row.label));
        let room = (self.state_left(fonts, row, x0, row_w, k)).map_or(f64::INFINITY, |left| {
            left - space::CONTROL_GAP * k - label_x
        });
        if label_w <= room {
            label.draw(canvas, &row.label, label_x, baseline, ink);
        } else {
            label.draw_clipped(canvas, &row.label, label_x, baseline, ink, room.max(0.0));
        }
        let label_end = label_x + label_w.min(room.max(0.0));
        let fr = RowFrame {
            r,
            x0,
            w: row_w,
            label_end,
            cy,
            centred,
            f,
            k,
            dot_gutter,
        };
        if row.value.is_some() {
            match row.control {
                Control::Toggle(_) => self.paint_switch(canvas, ui, row, &fr),
                _ => self.paint_value(canvas, ui, fonts, row, &fr),
            }
        }
        if fading {
            canvas.restore(); // entrance layer
        }
        canvas.restore();
    }

    /// Where a state's ink starts on a row of width `row_w` at `x0`, as [`Self::paint_value`]
    /// and [`Self::paint_switch`] place it settled. `None` when the row has no state.
    fn state_left(&self, fonts: &Fonts, row: &RowSpec, x0: f64, row_w: f64, k: f64) -> Option<f64> {
        let value = row.value.as_deref().filter(|_| !is_reason(row))?;
        if let Control::Toggle(_) = row.control {
            return Some(x0 + row_w - 16.0 * k - crate::theme::size::SWITCH_W * k);
        }
        let (val_right, cap) = value_field(row, x0, row_w, k);
        let words = fonts.at(Type::VALUE, k);
        Some(val_right - f64::from(words.measure(&truncate_head(&words, value, cap))))
    }

    /// The switch at the value field's right end, its knob where the row's glide has it.
    fn paint_switch(&self, canvas: &Canvas, ui: &Frame, row: &RowSpec, fr: &RowFrame) {
        let RowFrame {
            x0,
            w: row_w,
            cy,
            k,
            ..
        } = *fr;
        let right = x0 + row_w - 16.0 * k;
        super::switch(canvas, ui, (right, cy), self.knob, row.enabled, k);
    }

    /// The value field: slider track, the right-aligned readout with its slip crossfade,
    /// the caret and the chevrons. The caret row also draws [`Frame::preedit`] before its
    /// caret, underlined, and records itself in [`Frame::caret`].
    fn paint_value(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        row: &RowSpec,
        fr: &RowFrame,
    ) {
        let RowFrame {
            r,
            x0,
            w: row_w,
            label_end,
            cy,
            centred,
            f,
            k,
            dot_gutter,
        } = *fr;
        let preedit = if row.caret { ui.preedit.as_str() } else { "" };
        let typed: String;
        let mut value = row.value.as_deref().unwrap_or_default();
        if !preedit.is_empty() {
            // Composing text replaces a placeholder and follows a value.
            typed = format!("{}{preedit}", if row.value_dim { "" } else { value });
            value = &typed;
        }
        let vcolor = if row.danger {
            crate::theme::ERROR
        } else if !row.enabled {
            ui.ink(Tone::OFF)
        } else if row.value_dim && preedit.is_empty() {
            ui.ink(Tone::THIRD)
        } else if f > 0.5 {
            ui.ink(Tone::FULL)
        } else {
            let (rest, full) = (ui.ink(Tone::SECOND), ui.ink(Tone::FULL));
            Color4f {
                a: rest.a + (full.a - rest.a) * f as f32,
                ..full
            }
        };
        if let Control::Slider(frac) = row.control {
            let th = 6.0 * k;
            let track = track_rect(r, row, k, dot_gutter);
            canvas.draw_rrect(
                RRect::new_rect_xy(track, th as f32 / 2.0, th as f32 / 2.0),
                &fill(ui.fg(TRACK)),
            );
            let filled =
                Rect::from_xywh(track.left, track.top, track.width() * frac, track.height());
            canvas.draw_rrect(
                RRect::new_rect_xy(filled, th as f32 / 2.0, th as f32 / 2.0),
                &fill(if row.enabled {
                    ui.accent(ACCENT)
                } else {
                    ui.fg(TRACK_OFF)
                }),
            );
        }
        // Each string right-aligns on its own measured width against a
        // fixed right edge. Sharing the incoming string's anchor left-
        // aligns the outgoing one by the width delta and hangs it past
        // the field.
        let (val_right, cap) = value_field(row, x0, row_w, k);
        // A reason takes what the label leaves, one control's gap after it; a state keeps its cap.
        let vmax = if is_reason(row) {
            cap.min(val_right - label_end - space::CONTROL_GAP * k)
                .max(0.0)
        } else {
            cap
        };
        let words = fonts.at(Type::VALUE, k);
        let place = |s: &str| val_right - f64::from(words.measure(s));
        let dx = self.slip.map_or(0.0, |s| s.pos * k);
        // Signed, not `.abs()`, so overshoot through zero does not fade the ghost back in.
        let gone = (self.slip).map_or(0.0, |s| (s.pos / s.arm).clamp(0.0, 1.0) as f32);
        let alpha = |c: Color4f, a: f32| Color4f { a: c.a * a, ..c };
        // Truncate the head before placing: right-align the drawn string.
        // Measuring the untruncated one floats long values short of the edge.
        let shown = truncate_head(&words, value, vmax);
        // Clip the field only while slipping: the list clip is the full
        // window, and a settled value already fits.
        if self.slip.is_some() {
            canvas.save();
            canvas.clip_rect(
                Rect::from_ltrb((val_right - vmax) as f32, r.top, val_right as f32, r.bottom),
                None,
                true,
            );
        }
        if let Some(s) = self.slip {
            let was = truncate_head(&words, s.was, vmax);
            let x = place(&was) + dx + s.offset * k;
            words.draw(canvas, &was, x, centred, alpha(vcolor, gone));
        }
        let x = place(&shown) + dx;
        #[cfg(test)]
        if shown != value {
            crate::textprobe::cut_next();
        }
        words.draw(canvas, &shown, x, centred, alpha(vcolor, 1.0 - gone));
        if self.slip.is_some() {
            canvas.restore(); // value-field clip
        }
        if !preedit.is_empty() {
            let w = words.measure(preedit).min(words.measure(&shown));
            let line = Rect::from_xywh(
                (val_right + dx) as f32 - w,
                (centred + 3.0 * k) as f32,
                w,
                (1.5 * k) as f32,
            );
            canvas.draw_rect(line, &fill(vcolor));
        }
        if row.caret {
            // Ride `dx` so the caret stays on the text end mid-slip.
            let caret_x = (val_right + 3.0 * k + dx) as f32;
            canvas.draw_rect(
                Rect::from_xywh(
                    caret_x,
                    (cy - 9.0 * k) as f32,
                    (2.0 * k) as f32,
                    (18.0 * k) as f32,
                ),
                &fill(ui.accent(ACCENT)),
            );
            let to_device = canvas.local_to_device_as_3x3();
            let (field, _) = to_device.map_rect(r);
            let caret_x = to_device.map_point((caret_x, r.top)).x;
            ui.caret.set(Some((field, caret_x - field.left)));
        }
        if row.adjustable && f > 0.01 {
            let alpha = CHEVRON * f as f32;
            // After, outside the field clip: a moving value passes under the chevrons.
            chevron(
                canvas,
                ui,
                place(&shown) - 11.0 * k,
                cy,
                4.0 * k,
                true,
                alpha,
            );
            chevron(canvas, ui, x0 + row_w - 16.0 * k, cy, 4.0 * k, false, alpha);
        }
    }
}

/// A row's drawing frame: the plate `r`, the value field `x0 .. x0 + w` (inboard of the
/// dot gutter), the centre line `cy`, the value baseline `centred`, focus `f`, scale `k` and the
/// list's dot gutter.
#[derive(Clone, Copy)]
struct RowFrame {
    r: Rect,
    x0: f64,
    w: f64,
    /// Where the label's text ends: the value field starts one control's gap right of it.
    label_end: f64,
    cy: f64,
    centred: f64,
    f: f64,
    k: f64,
    dot_gutter: f64,
}

/// The value field's right edge on a row of width `row_w` at `x0`, and the most a value may
/// take: past the chevrons, the caret and a slider's track.
fn value_field(row: &RowSpec, x0: f64, row_w: f64, k: f64) -> (f64, f64) {
    let chevron_w = if row.adjustable { 18.0 * k } else { 0.0 };
    let caret_w = if row.caret { 8.0 * k } else { 0.0 };
    // A slider's track sits inside the value field, the readout to its left.
    let track_w = if let Control::Slider(_) = row.control {
        120.0 * k
    } else {
        0.0
    };
    let gap = if track_w > 0.0 { 12.0 * k } else { 0.0 };
    let right = x0 + row_w - 16.0 * k - chevron_w - caret_w - track_w - gap;
    (right, row_w * 0.55 - track_w)
}

/// A disabled row's value says why, not what it is set to: no slider, no switch.
fn is_reason(row: &RowSpec) -> bool {
    !row.enabled && matches!(row.control, Control::Value)
}

/// A row's tone: the error tone on a danger row, `on` while enabled, `off` otherwise.
fn row_tone(row: &RowSpec, on: Color4f, off: Color4f) -> Color4f {
    if row.danger {
        crate::theme::ERROR
    } else if row.enabled {
        on
    } else {
        off
    }
}

/// Leading marks, a Lucide icon then the drag grip, from `label_x`; returns where the label starts.
fn paint_leading(
    canvas: &Canvas,
    ui: &Frame,
    row: &RowSpec,
    mut label_x: f64,
    cy: f64,
    k: f64,
) -> f64 {
    if let Some(icon) = row.icon.and_then(crate::icons::by_name) {
        crate::icons::draw_icon(
            canvas,
            icon,
            (label_x + 10.0 * k) as f32,
            cy as f32,
            (20.0 * k) as f32,
            k as f32,
            row_tone(row, ui.ink(Tone::TEXT), ui.ink(Tone::THIRD)),
        );
        label_x += 32.0 * k;
    }
    if row.handle {
        if let Some(grip) = crate::icons::by_name("grip-vertical") {
            let grip_tone = if row.held {
                ui.accent(ACCENT)
            } else {
                row_tone(row, ui.ink(Tone::SECOND), ui.ink(Tone::OFF))
            };
            crate::icons::draw_icon(
                canvas,
                grip,
                (label_x + 8.0 * k) as f32,
                cy as f32,
                (20.0 * k) as f32,
                k as f32,
                grip_tone,
            );
        }
        label_x += 28.0 * k;
    }
    label_x
}

/// `text` in `words`, its head cut to an ellipsis until it fits `max_w`.
fn truncate_head(words: &Styled, text: &str, max_w: f64) -> String {
    if f64::from(words.measure(text)) <= max_w {
        return text.to_string();
    }
    let mut s: Vec<char> = text.chars().collect();
    while s.len() > 1 {
        s.remove(0);
        let candidate: String = std::iter::once('…').chain(s.iter().copied()).collect();
        if f64::from(words.measure(&candidate)) <= max_w {
            return candidate;
        }
    }
    "…".into()
}

fn chevron(canvas: &Canvas, ui: &Frame, x: f64, cy: f64, r: f64, left: bool, alpha: f32) {
    let dir = if left { -1.0 } else { 1.0 };
    let mut p = stroke(ui.fg(alpha), (1.8 * r / 4.0) as f32);
    p.set_stroke_cap(skia_safe::PaintCap::Round);
    let mut path = PathBuilder::new();
    path.move_to(((x - dir * r / 2.0) as f32, (cy - r) as f32));
    path.line_to(((x + dir * r / 2.0) as f32, cy as f32));
    path.line_to(((x - dir * r / 2.0) as f32, (cy + r) as f32));
    canvas.draw_path(&path.detach(), &p);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scrolled list's soft edges blur only over the list's own rect: what lies beside it,
    /// in the plate's air of its viewport, stays as sharp as it was.
    #[test]
    fn a_soft_edge_blurs_nothing_beside_the_list() {
        let ui = &Frame::default();
        let mut surface = skia_safe::surfaces::raster_n32_premul((200, 200)).unwrap();
        let canvas = surface.canvas();
        // Stripes one pixel wide: a blur greys them.
        for x in 0..200 {
            let ink = if x % 2 == 0 { 1.0 } else { 0.0 };
            let paint = crate::theme::fill(Color4f::new(ink, ink, ink, 1.0));
            canvas.draw_rect(Rect::from_xywh(x as f32, 0.0, 1.0, 200.0), &paint);
        }
        let before = surface.image_snapshot();
        let (view, rect) = (
            Rect::from_ltrb(80.0, 0.0, 200.0, 200.0),
            Rect::from_ltrb(100.0, 20.0, 200.0, 180.0),
        );
        soft_scroll(surface.canvas(), ui, view, rect, (50.0, 100.0), 1.0, || {});
        let after = surface.image_snapshot();
        let px = |img: &skia_safe::Image, x: i32, y: i32| {
            let info = skia_safe::ImageInfo::new_n32_premul((1, 1), None);
            let mut b = [0u8; 4];
            img.read_pixels(
                &info,
                &mut b,
                4,
                (x, y),
                skia_safe::image::CachingHint::Allow,
            );
            b
        };
        for x in 80..100 {
            for y in [5, 195] {
                assert_eq!(
                    px(&before, x, y),
                    px(&after, x, y),
                    "beside the list at {x},{y}"
                );
            }
        }
        assert_ne!(
            px(&before, 150, 5),
            px(&after, 150, 5),
            "over the list it blurs"
        );
    }

    /// A text row resting across a soft edge's start, at the full depth and in a sliver: the
    /// first rows past the start match the edge without blur, the blur then grows over the
    /// glyphs, and below them the blur adds no more than a glow, never the row drawn down.
    #[test]
    fn a_row_across_a_soft_edge_ramps_without_a_line_or_streaks() {
        use crate::blur::{set_style_override, Style};
        let fonts = crate::theme::build_fonts().unwrap();
        let (ui, w, h) = (&Frame::default(), 260, 140);
        let rect = Rect::from_ltrb(10.0, 10.0, 250.0, 120.0);
        let (words, text) = (fonts.at(Type::ROW, 1.0), "Test controller");
        let span = 20..20 + words.measure(text) as usize;
        for depth in [SOFT_EDGE as f32, 6.0] {
            let clear = rect.bottom - depth;
            let base = clear + 4.0;
            let shot = |style: Option<Style>| {
                set_style_override(style);
                let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
                let canvas = surface.canvas();
                canvas.clear(Color4f::new(0.13, 0.11, 0.42, 1.0));
                soft_scroll_by(
                    canvas,
                    ui,
                    rect,
                    rect,
                    (0.0, 100.0),
                    (depth, 1.0),
                    1.0,
                    || {
                        let ink = Color4f::new(1.0, 1.0, 1.0, 1.0);
                        words.draw(canvas, text, 20.0, f64::from(base), ink);
                    },
                );
                set_style_override(None);
                read_back(&mut surface, w, h)
            };
            let (sharp, soft) = (shot(Some(Style::Off)), shot(None));
            let lum = |px: &[u8], x: usize, y: usize| f32::from(px[(y * w as usize + x) * 4 + 1]);
            let per_x =
                |f: &dyn Fn(usize) -> f32| span.clone().map(f).sum::<f32>() / span.len() as f32;
            // The glyphs' own contrast just above the start: what each row is measured against.
            let c = clear as usize;
            let detail = per_x(&|x| (lum(&sharp, x + 1, c - 3) - lum(&sharp, x, c - 3)).abs());
            let change =
                |y: usize| per_x(&|x| (lum(&soft, x, y) - lum(&sharp, x, y)).abs()) / detail;
            assert!(
                change(c + 1) < 0.1,
                "a line at the start ({depth} px): {}",
                change(c + 1)
            );
            assert!(
                change(c + 3) > change(c),
                "no ramp over the glyphs ({depth} px)"
            );
            let below = (base as usize + 1..rect.bottom as usize).map(change);
            let most = below.fold(0.0, f32::max);
            assert!(
                most < 0.15,
                "the row is drawn down the band ({depth} px): {most}"
            );
        }
    }

    /// A detail line over bleeding rows starts well into its tray's blur, on a screen
    /// with no inset under it: the shallowest tray there is.
    #[test]
    fn a_detail_line_over_rows_sits_in_the_blur() {
        let depth = (TRAY_LEAD + FOOT_DETAIL_H) as f32;
        let tray = Rect::from_ltrb(0.0, 100.0, 400.0, 100.0 + depth);
        let line = tray.top + (TRAY_LEAD + FOOT_DETAIL_TOP) as f32;
        let strength = tray_band(tray, Toward::Bottom, 1.0).strength(line);
        assert!(strength >= 0.4, "{strength}");
    }

    /// A section tab over bleeding rows sits as deep in its tray's blur, under the shell's
    /// top band on a screen with no inset above it.
    #[test]
    fn a_section_tab_over_rows_sits_in_the_blur() {
        use super::super::tabs::{TAB_PILL_H, TAB_PILL_TOP, TAB_STRIP_H};
        let strip = (crate::shell::TOP_BAND + TAB_STRIP_H) as f32;
        let tray = Rect::from_ltrb(0.0, 0.0, 400.0, strip + TRAY_LEAD as f32);
        let label = (crate::shell::TOP_BAND + TAB_PILL_TOP + TAB_PILL_H / 2.0) as f32;
        let strength = tray_band(tray, Toward::Top, 1.0).strength(label);
        assert!(strength >= 0.4, "{strength}");
    }

    /// BGRA bytes whatever the platform's n32 is: Apple's Skia is RGBA.
    fn read_back(surface: &mut skia_safe::Surface, w: i32, h: i32) -> Vec<u8> {
        let mut px = vec![0u8; (w * h * 4) as usize];
        let info = skia_safe::ImageInfo::new(
            (w, h),
            skia_safe::ColorType::BGRA8888,
            skia_safe::AlphaType::Premul,
            None,
        );
        assert!(
            surface.read_pixels(&info, &mut px, (w * 4) as usize, (0, 0)),
            "raster surface read-back"
        );
        px
    }

    #[test]
    fn head_truncation_keeps_the_tail() {
        let fonts = crate::theme::build_fonts().unwrap();
        let t = truncate_head(&fonts.at(Type::VALUE, 1.0), "verylonghostname.local", 60.0);
        assert!(t.starts_with('…'));
        assert!(t.ends_with("local"));
    }
}
