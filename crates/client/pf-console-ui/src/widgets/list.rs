//! The menu list: the row a screen describes each frame, the trays and foot band
//! around it, and the list that steps, scrolls and paints the rows.
//!
//! Pixel contracts live in the tests below: a stepped value stays in its field,
//! and a slip on one row does not blank the rest of the column.

use super::heading::Kind;
use crate::anim::{approach, entrances, springs, Entrance, EntranceAt, Spring};
use crate::anim::{BUMP_C, BUMP_K, BUMP_V};
use crate::el::{Axis, El, Id, Tree};
use crate::pointer::{Pointer, PointerKind};
use crate::theme::{corner, fade, fill, space, stroke, Fonts, Frame, PanelStroke, Styled};
use crate::theme::{Tone, Type, ACCENT, HALF_CAP};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use skia_safe::{Canvas, Color4f, PathBuilder, RRect, Rect};
use std::cell::{Cell, RefCell};

/// What a consumed menu event means for the owning screen.
#[derive(Debug, PartialEq, Eq)]
pub enum ListMsg {
    None,
    /// Left/right on the focused row.
    Adjust(i32),
    Activate,
}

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
    /// Round icon buttons after the value (rename, remove). The pointer shells' rows carry
    /// these; a pad steps onto them with left/right, which is the screen's to track.
    pub buttons: &'static [&'static str],
    /// Which of [`buttons`](Self::buttons) is lit on the focused row.
    pub button: Option<usize>,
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
            buttons: &[],
            button: None,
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

    /// Trailing icon buttons, `lit` the one the pad has stepped onto.
    pub fn with_buttons(mut self, buttons: &'static [&'static str], lit: Option<usize>) -> RowSpec {
        self.buttons = buttons;
        self.button = lit;
        self
    }

    /// A drag grip before the label, `held` while the row is picked up.
    pub fn with_handle(mut self, held: bool) -> RowSpec {
        self.handle = true;
        self.held = held;
        self
    }
}

/// Trailing button diameter and pitch, design units.
const BUTTON_D: f64 = 32.0;
const BUTTON_PITCH: f64 = 40.0;

pub const ROW_H: f64 = 50.0;
/// Full blur under pinned text, design units: Glur's radius on the Apple gamepad trays.
const TRAY_SIGMA: f64 = 14.0;
/// How far a tray notionally runs past the glass, design units: Glur's 80 pt bleed.
const TRAY_OVERHANG: f64 = 80.0;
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
/// A trailing button's face at rest, and what the row's focus adds to it.
const BUTTON_FACE: f32 = 0.04;
const BUTTON_LIFT: f32 = 0.06;
/// The chevrons' strength on a focused row.
const CHEVRON: f32 = 0.6;

/// The screen edge a [`tray`] leans on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Toward {
    Top,
    Bottom,
}

/// The backdrop under pinned text: what already lies under `rect` blurs from nothing on
/// its content side to full on its `toward` side. No tint, as Glur has none: text reads on
/// the blur. Draw it after what scrolls under, before the text; trays stacked edge to edge
/// ramp on from each other without a seam.
pub fn tray(canvas: &Canvas, ui: &Frame, rect: Rect, toward: Toward, k: f64) {
    if rect.height() < 1.0 {
        return;
    }
    crate::blur::backdrop(canvas, ui, rect, tray_band(rect, toward, k));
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
/// provenance, or one detail line led by a mark. A screen reaches the tray in by the
/// band's height (`Screen::pinned`) and paints this from `render_pinned`, so one tray
/// serves every screen and none draws its own.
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
    /// Over `band`, the tray already under it; the detail runs from `left` to `right`.
    pub fn paint(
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
            scrim.set_shader(skia_safe::gradient::shaders::linear_gradient(
                (
                    skia_safe::Point::new(band.left, band.top),
                    skia_safe::Point::new(band.left, deep),
                ),
                &skia_safe::gradient::Gradient::new(
                    skia_safe::gradient::Colors::new_evenly_spaced(
                        &colors,
                        skia_safe::TileMode::Clamp,
                        None,
                    ),
                    skia_safe::gradient::Interpolation::default(),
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
/// Air over a form's blurb, and between it and the first row: the plate's outset and then some.
pub(crate) const BLURB_TOP: f64 = 2.0;
pub(crate) const BLURB_GAP: f64 = 20.0;

/// The form column in `rect`: at most [`ROW_MAX_W`] wide, centred, never nearer the
/// screen's edge than the shared margin.
pub fn column(ui: &Frame, rect: Rect, k: f64) -> Rect {
    let w = (ROW_MAX_W * k).min(f64::from(rect.width()) - 2.0 * ui.edge(k)) as f32;
    Rect::from_xywh(rect.center_x() - w / 2.0, rect.top, w, rect.height())
}

/// A form's blurb at the top of `rect`, on the column. Returns what is left below it for
/// the rows, however many lines it took.
pub fn blurb(canvas: &Canvas, ui: &Frame, fonts: &Fonts, text: &str, rect: Rect, k: f64) -> Rect {
    blurb_in(Some(canvas), ui, fonts, text, rect, k)
}

/// [`blurb`] at `shown` of its strength, 0–1: a line giving way to a keyboard fades out.
pub fn blurb_shown(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    text: &str,
    rect: Rect,
    k: f64,
    shown: f64,
) {
    if shown >= 1.0 {
        blurb(canvas, ui, fonts, text, rect, k);
    } else if shown > 0.0 {
        crate::theme::save_layer_alpha(canvas, None, shown as f32);
        blurb(canvas, ui, fonts, text, rect, k);
        canvas.restore();
    }
}

/// What [`blurb`] leaves below it, without drawing it: a screen whose rows scroll under the
/// blurb draws it after them.
pub fn blurb_below(ui: &Frame, fonts: &Fonts, text: &str, rect: Rect, k: f64) -> Rect {
    blurb_in(None, ui, fonts, text, rect, k)
}

fn blurb_in(
    canvas: Option<&Canvas>,
    ui: &Frame,
    fonts: &Fonts,
    text: &str,
    rect: Rect,
    k: f64,
) -> Rect {
    let col = column(ui, rect, k);
    let (x, y, w) = (
        f64::from(col.left),
        f64::from(rect.top) + BLURB_TOP * k,
        f64::from(col.width()),
    );
    let (words, ink) = (fonts.at(Type::CAPTION, k), ui.ink(Tone::THIRD));
    let h = match canvas {
        Some(canvas) => words.leading(canvas, text, ink, x, y, w),
        None => words.leading_height(text, ink, w),
    };
    let top = y + h + BLURB_GAP * k;
    Rect::from_ltrb(
        rect.left,
        top as f32,
        rect.right,
        rect.bottom.max(top as f32),
    )
}

/// The gutter a status dot takes at the end of every row's value field, when any row has one.
pub(crate) fn dot_gutter(rows: &[RowSpec], k: f64) -> f64 {
    if rows.iter().any(|r| r.dot) {
        16.0 * k
    } else {
        0.0
    }
}

/// The list's scroll node, and row `i`'s cell in it.
const LIST: &str = "menu-list";
fn row_id(i: usize) -> Id {
    Id::new("menu-row", i)
}

/// A row's trailing button rects at `cell`, in order. Drawing and hit-testing share it.
fn button_rects(cell: Rect, row: &RowSpec, k: f64) -> impl Iterator<Item = Rect> + '_ {
    let (x0, row_w, cy) = (
        f64::from(cell.left),
        f64::from(cell.width()),
        f64::from(cell.center_y()),
    );
    let buttons_w = row.buttons.len() as f64 * BUTTON_PITCH * k;
    let d = BUTTON_D * k;
    (0..row.buttons.len()).map(move |j| {
        let cx = x0 + row_w - 16.0 * k - buttons_w + (j as f64 + 0.5) * BUTTON_PITCH * k;
        Rect::from_xywh(
            (cx - d / 2.0) as f32,
            (cy - d / 2.0) as f32,
            d as f32,
            d as f32,
        )
    })
}

/// A slider row's track at `cell`, inside its value field; empty on any other row.
fn track_rect(cell: Rect, row: &RowSpec, k: f64, dot_gutter: f64) -> Rect {
    if row.value.is_none() || !matches!(row.control, Control::Slider(_)) {
        return Rect::new_empty();
    }
    let buttons_w = row.buttons.len() as f64 * BUTTON_PITCH * k;
    let row_w = f64::from(cell.width()) - buttons_w - dot_gutter;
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

/// How far a stepped value slips before springing back, design units.
/// One sprung offset plus a crossfade: rows draw a single text run, not neighbouring values.
const SLIP_DP: f64 = 14.0;
/// Cap so a held repeat is one travel, not a value thrown off the row.
const SLIP_MAX: f64 = 22.0;
/// Mount rise, design units: the same as the carousel's `crate::anim::ENTER_RISE`.
pub(crate) const ROW_RISE: f64 = 12.0;

/// Room above a list's first row and left of its column for the plate's outset, design units.
pub(crate) const PLATE_AIR: f64 = 12.0;
/// A scroller's soft edge, design units: where content hides past an edge, this much of
/// the scroller fades and blurs toward it.
pub(crate) const SOFT_EDGE: f64 = 40.0;

/// The viewport a page scrolls in: out to the layer's top and bottom while the trays can
/// blur what runs past `rect`, so the page fades under the chrome as a list does, else
/// `rect` itself.
pub fn bleed_view(canvas: &Canvas, rect: Rect) -> Rect {
    if !crate::blur::active() {
        return rect;
    }
    let clip = canvas.local_clip_bounds().unwrap_or(rect);
    Rect::from_ltrb(
        rect.left,
        clip.top.min(rect.top),
        rect.right,
        clip.bottom.max(rect.bottom),
    )
}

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
    soft_scroll_by(canvas, ui, view, rect, scrolled, soft, k, paint);
}

/// [`soft_scroll`] with edges `soft` px deep.
#[allow(clippy::too_many_arguments)]
pub(crate) fn soft_scroll_by(
    canvas: &Canvas,
    ui: &Frame,
    view: Rect,
    rect: Rect,
    (offset, max): (f32, f32),
    soft: f32,
    k: f64,
    paint: impl FnOnce(),
) {
    let soft = soft.max(1.0);
    let above = (offset / soft).clamp(0.0, 1.0);
    let below = ((max - offset) / soft).clamp(0.0, 1.0);
    let edged = above > 0.0 || below > 0.0;
    // The layer holds a focus plate's shadow past the viewport, as an unscrolled list shows it.
    let reach = crate::el::PLATE_SHADOW_REACH * k as f32;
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
        soft_edges(canvas, ui, (layer, view), rect, soft, (above, below), k);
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
    use skia_safe::{colors::BLACK, gradient, BlendMode, Point, TileMode};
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
    depth: f32,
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
        b.sigma *= strength;
        crate::blur::backdrop(canvas, ui, band, b);
    };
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

struct SlipPrev {
    /// Index and [`RowSpec::id`] both: the screen rebuilds rows every frame, so an index
    /// alone would slide this text onto whichever row inherited it.
    row: usize,
    id: Option<String>,
    text: String,
    /// Offset from the incoming value (∓[`SLIP_DP`]). Relative so a reverse
    /// through zero on a held repeat still travels the right way.
    offset: f64,
    /// Slip position at arm time — the span the crossfade divides by. Not [`SLIP_DP`]:
    /// a held repeat reaches [`SLIP_MAX`], and dividing by the smaller constant leaves
    /// the incoming value at alpha 0 for the first third of travel.
    arm: f64,
}

/// What a row keeps from one frame to the next, found again by its [`RowKey`]: rows that
/// come or go around it leave it its own.
struct RowState {
    /// Colour channel of focus (alpha, chevrons), eased. Not sprung: overshoot would
    /// leave the palette. The plate behind the row is the focus mark itself.
    focus: f64,
    /// Last-drawn value: the "before" of the crossfade, and whether an adjust landed.
    /// `None` until the row has drawn.
    shown: Option<String>,
    /// Switch knob position, eased toward 0/1 so a flip slides rather than snaps.
    knob: f64,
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

/// Where a row's switch rests: on or off, and nowhere for a row without one.
fn knob_rest(row: &RowSpec) -> f64 {
    match row.control {
        Control::Toggle(on) => f64::from(u8::from(on)),
        _ => 0.0,
    }
}

pub struct MenuList {
    pub cursor: usize,
    bump: Spring,
    /// Layout, scroll and hit rects. A cell: the row painters borrow the list while
    /// the tree lays them out, and a screen's shared borrow dips and pans it.
    tree: RefCell<Tree>,
    /// The scroll centres the focused row. A finger pan lets go until focus moves.
    follow: Cell<bool>,
    /// The scroll's furthest offset, as the last frame laid it out.
    reach: Cell<f32>,
    /// Each row's state as of the last frame, in that frame's row order.
    state: Vec<(RowKey, RowState)>,
    /// Stepped-value displacement, chasing 0 from ±[`SLIP_DP`]. Not reset on a
    /// new step: velocity is what lets held repeats accumulate into one travel.
    slip: Spring,
    /// Value sliding out. `None` = no mid-step, so every other row draws no crossfade.
    slip_prev: Option<SlipPrev>,
    /// Last emitted step direction, consumed next render. The list arms slip by
    /// noticing the value changed; a refused adjust produces none.
    step_dir: i32,
    /// Mount entrance. Not replayed on a tab switch: `jump_to` seats instantly,
    /// and chasing rows that no longer exist reads as a glitch.
    entrance: Option<Entrance>,
    entrance_armed: bool,
    age: f64,
    /// Next render seats scroll and focus instantly; see [`MenuList::jump_to`].
    snap: bool,
    /// Last-drawn row cells, device px, cut to the viewport. Empty for rows scrolled out of
    /// view, so an index here is an index into `rows`.
    geom: Vec<Rect>,
    /// Last-drawn trailing button rects per row, same indexing.
    buttons_geom: Vec<Vec<Rect>>,
    /// Last-drawn slider tracks by row; empty for rows without one.
    tracks_geom: Vec<Rect>,
    /// The scale the geometry was recorded at.
    geom_k: f64,
    /// True once nothing is still moving. `false` until the first render so a
    /// fresh list always asks for a frame.
    settled: bool,
    /// Rows run on past the list's rect to the layer's edges, under what the screen pins
    /// there; a [`tray`] treats them. The resting layout does not move.
    pub bleed: bool,
    /// Rows stand in a card the screen draws: they take the whole rect handed to
    /// [`Self::render`] and draw no outline of their own.
    pub in_card: bool,
    /// The caret row's slot over a keyboard tray, set each frame: its top, device px, and
    /// how far the row has come, 0–1. The row leaves its cell for it and paints past the
    /// soft edges, so no fade ever covers the field being typed.
    pub lift: Option<(f32, f64)>,
    /// The row [`Self::lift`] carries; held while the tray drops after the field closes.
    lifted: Option<usize>,
    /// The focused row as the last frame drew it, for a screen reader: its label, then its
    /// value. `None` while the list rests behind a tray or a strip and has no focus.
    spoken: Option<String>,
}

impl Default for MenuList {
    fn default() -> Self {
        Self::new()
    }
}

impl MenuList {
    pub fn new() -> MenuList {
        MenuList {
            cursor: 0,
            bump: Spring::rest(0.0),
            tree: RefCell::new(Tree::new()),
            follow: Cell::new(true),
            reach: Cell::new(0.0),
            state: Vec::new(),
            slip: Spring::rest(0.0),
            slip_prev: None,
            step_dir: 0,
            entrance: None,
            entrance_armed: false,
            age: 0.0,
            snap: true,
            geom: Vec::new(),
            buttons_geom: Vec::new(),
            tracks_geom: Vec::new(),
            geom_k: 1.0,
            settled: false,
            bleed: false,
            in_card: false,
            lift: None,
            lifted: None,
            spoken: None,
        }
    }

    /// The focused row as a screen reader speaks it: "label, value", or the label alone on
    /// an action row. Read from the last frame's rows.
    pub fn spoken(&self) -> Option<&str> {
        self.spoken.as_deref()
    }

    /// True while an entrance, ease, or spring is still moving. The damage-gated
    /// stream overlay redraws until this is false; the console paints every frame.
    // `Ring::damage` reads this on every target; nothing here is dead code.
    #[cfg_attr(
        any(target_os = "android", not(feature = "vulkan-overlay")),
        allow(dead_code)
    )]
    pub fn animating(&self) -> bool {
        !self.settled
    }

    /// Move the cursor without the scroll gliding. For a tab switch: chasing
    /// would sweep through rows that no longer exist.
    pub fn jump_to(&mut self, cursor: usize) {
        self.cursor = cursor;
        self.snap = true;
        self.follow_again();
    }

    /// Up/down move focus (Boundary = recoil). Left/right → [`ListMsg::Adjust`],
    /// A → [`ListMsg::Activate`]. B is the screen's.
    pub fn menu(&mut self, ev: MenuEvent, len: usize) -> (ListMsg, Option<MenuPulse>) {
        match ev {
            MenuEvent::Move(MenuDir::Up) => (ListMsg::None, self.step(-1, len)),
            MenuEvent::Move(MenuDir::Down) => (ListMsg::None, self.step(1, len)),
            MenuEvent::Move(MenuDir::Left) => (ListMsg::Adjust(-1), self.armed(-1)),
            MenuEvent::Move(MenuDir::Right) => (ListMsg::Adjust(1), self.armed(1)),
            // A cycles a value row forward (same slip as Right); an action row does not step.
            MenuEvent::Confirm => {
                self.armed(1);
                self.dip();
                (ListMsg::Activate, Some(MenuPulse::Confirm))
            }
            _ => (ListMsg::None, None),
        }
    }

    /// Record that a step went out in `dir`. Returns `None` so it fills the pulse
    /// slot without changing it; the next render sees whether the value moved.
    fn armed(&mut self, dir: i32) -> Option<MenuPulse> {
        self.step_dir = dir;
        None
    }

    /// Confirm dip; also OK going down on a remote. Separate from [`Self::armed`]: an
    /// action row still presses.
    pub fn dip(&self) {
        self.tree.borrow_mut().press();
    }

    /// The trailing button under the pointer, as `(row, button)`. The screen decides what
    /// a hover or a press on it does; [`Self::pointer`] only knows rows.
    pub fn button_at(&self, p: Pointer) -> Option<(usize, usize)> {
        self.buttons_geom
            .iter()
            .enumerate()
            .find_map(|(i, rects)| p.pick(rects).map(|j| (i, j)))
    }

    /// Where along row `i`'s slider track the pointer's `x` falls, 0..=1, if the row drew
    /// one. A press on the row that lands within the track's row band is a seek; the
    /// screen turns the fraction into a value and keeps dragging with it.
    pub fn track_frac(&self, i: usize, x: f64) -> Option<f32> {
        let track = self.tracks_geom.get(i).copied().filter(|r| !r.is_empty())?;
        Some(((x as f32 - track.left) / track.width().max(1.0)).clamp(0.0, 1.0))
    }

    /// Whether the pointer is on row `i`'s slider track, widened to the row's height and
    /// [`TRACK_REACH`] past each end so a 6 dp line is not the target.
    pub fn on_track(&self, i: usize, p: Pointer) -> bool {
        let Some(track) = self.tracks_geom.get(i).copied().filter(|r| !r.is_empty()) else {
            return false;
        };
        let Some(row) = self.geom.get(i) else {
            return false;
        };
        let reach = (TRACK_REACH * self.geom_k) as f32;
        p.hits(Rect::from_ltrb(
            track.left - reach,
            row.top,
            track.right + reach,
            row.bottom,
        ))
    }

    /// How far the rows are scrolled off the list's top, px, as the last frame drew them.
    pub(crate) fn scrolled(&self) -> f32 {
        self.tree.borrow().offset(Id::new(LIST, 0))
    }

    /// Row `i`'s cell as laid out last frame, shown or scrolled out of view.
    #[cfg(test)]
    pub fn row_rect(&self, i: usize) -> Option<Rect> {
        self.tree.borrow().rect(row_id(i))
    }

    /// Press focuses and activates the row under it (click = move + A). A press
    /// in empty margin is swallowed so it does not fall through to the screen.
    pub fn pointer(&mut self, p: Pointer, len: usize) -> (ListMsg, Option<MenuPulse>) {
        match p.kind {
            PointerKind::Scroll { up } => (ListMsg::None, self.step(if up { -1 } else { 1 }, len)),
            // Hover focuses. Only a real change pulses: a pointer resting on a row emits a
            // Move every frame, and a pulse per frame would be a stuck note.
            PointerKind::Move => match p.pick(&self.geom) {
                Some(i) if i < len && i != self.cursor => {
                    self.cursor = i;
                    (ListMsg::None, Some(MenuPulse::Move))
                }
                _ => (ListMsg::None, None),
            },
            PointerKind::Press => match p.pick(&self.geom) {
                Some(i) if i < len => {
                    self.cursor = i;
                    // Same forward cycle as A, so a click matches a pad press.
                    self.armed(1);
                    self.dip();
                    (ListMsg::Activate, Some(MenuPulse::Confirm))
                }
                _ => (ListMsg::None, None),
            },
            _ => (ListMsg::None, None),
        }
    }

    /// [`Self::pointer`] where it took the pointer; `None` where it neither moved, stepped
    /// nor activated anything, so the event falls through to the screen's backdrop.
    pub fn taken(&mut self, p: Pointer, len: usize) -> Option<(ListMsg, Option<MenuPulse>)> {
        let (msg, pulse) = self.pointer(p, len);
        (msg != ListMsg::None || pulse.is_some()).then_some((msg, pulse))
    }

    /// A finger drag: the rows follow it and a lift flings them. `false` when the drag
    /// did not start on the list, so it scrolls by ticks instead.
    pub fn pan(&self, p: Pointer) -> bool {
        let taken = self.tree.borrow_mut().drag(Id::new(LIST, 0), p);
        if taken && matches!(p.kind, PointerKind::PanStart { .. }) {
            self.follow.set(false);
        }
        taken
    }

    /// Focus moved: the scroll goes to it, wherever a finger left the rows.
    fn follow_again(&mut self) {
        self.follow.set(true);
        self.tree.get_mut().resume(Id::new(LIST, 0));
    }

    /// One row up or down. The scroll follows focus from here, and past an end the rows recoil.
    fn step(&mut self, delta: i32, len: usize) -> Option<MenuPulse> {
        self.follow_again();
        // Rows can shrink under the cursor (another writer forgot a host): step from the last.
        self.cursor = self.cursor.min(len.saturating_sub(1));
        let target = self.cursor as i32 + delta;
        if len == 0 || target < 0 || target >= len as i32 {
            self.bump = Spring {
                pos: self.bump.pos,
                vel: -BUMP_V * f64::from(delta.signum()),
            };
            return Some(MenuPulse::Boundary);
        }
        self.cursor = target as usize;
        Some(MenuPulse::Move)
    }

    /// Draw the rows in `rect` and keep the focused one's [`Self::spoken`] line. `active` is
    /// false when a keyboard tray parks focus: rows keep their look, the focus ring rests and
    /// nothing is spoken. The steps run in this order:
    /// [`Self::advance`] reads the pending snap and step before [`Self::paint_rows`]
    /// takes the snap for the layout.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        rect: Rect,
        rows: &[RowSpec],
        fonts: &Fonts,
        k: f64,
        dt: f64,
        active: bool,
    ) {
        self.advance(ui, rows, dt, active);
        self.spoken = (rows.get(self.cursor).filter(|_| active)).map(RowSpec::spoken);
        self.lifted = self
            .lift
            .and(rows.iter().position(|r| r.caret).or(self.lifted))
            .filter(|i| *i < rows.len());
        let scroll_settled = self.paint_rows(canvas, ui, rect, rows, fonts, k, dt, active);
        self.record_geometry(rows, k, dot_gutter(rows, k));
        self.settled = self.settled(rows, active, scroll_settled);
    }

    /// One frame of the entrance, focus, knob, bump and slip springs, then the values
    /// as drawn. A pending snap drops every row's history; a pending step arms the slip
    /// only when the focused row's value really changed.
    fn advance(&mut self, ui: &Frame, rows: &[RowSpec], dt: f64, active: bool) {
        let reduce = ui.reduce_motion;
        // Own clock: `render` gets `dt` but never the shell's `t`.
        self.age += dt;
        if !self.entrance_armed {
            self.entrance_armed = true;
            self.entrance = Some(Entrance::new(
                entrances::ROWS,
                self.cursor,
                self.age,
                reduce,
            ));
        }
        if self.entrance.is_some_and(|e| e.done(self.age)) {
            self.entrance = None;
        }
        if self.snap {
            // Replaced rows share no history: snap focus, drop slip. A value that
            // "changed" because the row set swapped is not a step.
            self.state.clear();
            self.slip = Spring::rest(0.0);
            self.slip_prev = None;
            self.step_dir = 0;
        }
        self.carry(rows);
        for ((_, st), row) in self.state.iter_mut().zip(rows) {
            if let Control::Toggle(on) = row.control {
                let target = f64::from(u8::from(on));
                st.knob = if reduce {
                    target
                } else {
                    approach(st.knob, target, dt, fade::STATE)
                };
                if (st.knob - target).abs() < 0.005 {
                    st.knob = target;
                }
            }
        }
        for (i, (_, st)) in self.state.iter_mut().enumerate() {
            let target = if active && i == self.cursor { 1.0 } else { 0.0 };
            st.focus = if self.snap {
                target
            } else {
                approach(st.focus, target, dt, fade::STATE)
            };
            // `approach` never arrives; land once the delta is imperceptible so we can settle.
            if (st.focus - target).abs() < 0.002 {
                st.focus = target;
            }
        }
        self.bump.step(0.0, BUMP_K, BUMP_C, dt);
        self.bump.settle(0.0, 0.3, 4.0);
        if reduce {
            // Reduced motion: keep the Boundary haptic, drop the recoil travel.
            self.bump = Spring::rest(0.0);
        }

        // Arm slip only if `step_dir` is set AND this row is `adjustable` AND the
        // drawn value actually changed. Take `step_dir` anyway so it cannot leak
        // into a later frame. A and pointer press arm regardless of row type, so
        // a re-read value (host count) would otherwise slide with no chevrons.
        let dir = std::mem::take(&mut self.step_dir);
        let stepped = if dir != 0 && !reduce {
            rows.get(self.cursor).filter(|r| r.adjustable)
        } else {
            None
        };
        if let Some(row) = stepped {
            let now = row.value.as_deref().unwrap_or_default();
            let shown = self
                .state
                .get(self.cursor)
                .and_then(|(_, st)| st.shown.as_ref());
            if let Some(prev) = shown.filter(|p| *p != now).cloned() {
                // Add, never reset `vel`: two fast presses become one accelerating travel.
                self.slip.pos =
                    (self.slip.pos + SLIP_DP * f64::from(dir)).clamp(-SLIP_MAX, SLIP_MAX);
                // Exact cancel of in-flight slip: no travel, no fade span — new value takes the row.
                self.slip_prev = if self.slip.pos == 0.0 {
                    None
                } else {
                    Some(SlipPrev {
                        row: self.cursor,
                        id: row.id.clone(),
                        text: prev,
                        offset: -SLIP_DP * f64::from(dir),
                        arm: self.slip.pos,
                    })
                };
            }
        }
        self.slip.step_spec(0.0, springs::FOCUS, dt);
        self.slip.settle(0.0, 0.02, 0.2);
        if self.slip.pos == 0.0 {
            self.slip_prev = None;
        }
        // Record every row's value, including culled ones: a stale off-screen
        // value would later fake a change.
        for ((_, st), row) in self.state.iter_mut().zip(rows) {
            let now = row.value.as_deref().unwrap_or_default();
            if st.shown.as_deref() != Some(now) {
                st.shown = Some(now.to_string());
            }
        }
    }

    /// Lines the kept state up with `rows`: each row takes its own from the last frame by
    /// [`RowKey`], and a new row starts unfocused with its switch at rest.
    fn carry(&mut self, rows: &[RowSpec]) {
        let same = self.state.len() == rows.len()
            && (self.state.iter().zip(rows)).all(|((key, _), row)| key.0 == row.id);
        if same {
            return;
        }
        let mut last: std::collections::HashMap<RowKey, RowState> =
            std::mem::take(&mut self.state).into_iter().collect();
        self.state = (rows.iter().enumerate())
            .map(|(i, row)| {
                let key = row_key(rows, i);
                let st = last.remove(&key).unwrap_or(RowState {
                    focus: 0.0,
                    shown: None,
                    knob: knob_rest(row),
                });
                (key, st)
            })
            .collect();
    }

    /// Lays the rows out as cells in a scroll column, follows focus with the scroll and
    /// paints. Takes the pending snap, which seats the scroll at once. Returns whether
    /// the scroll is at rest.
    #[allow(clippy::too_many_arguments)]
    fn paint_rows(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        rect: Rect,
        rows: &[RowSpec],
        fonts: &Fonts,
        k: f64,
        dt: f64,
        active: bool,
    ) -> bool {
        // Rows are cells in a scroll column, `space::ROW_GAP` apart, a header band above a
        // sectioned row. Each cell's painter draws one row.
        let list = Id::new(LIST, 0);
        let col = if self.in_card {
            rect
        } else {
            column(ui, rect, k)
        };
        let row_w = f64::from(col.width());
        let dot_gutter = dot_gutter(rows, k);
        let snap = std::mem::take(&mut self.snap);
        self.tree.get_mut().tick(dt as f32);
        // The viewport holds the plate's outset around the column; rows never reach the
        // chrome past it.
        let air = (PLATE_AIR * k) as f32;
        // Bleeding, the viewport reaches the layer's edges and pads back to `rect`: a tray
        // blurs what runs past. Else rows stay in `rect`, and the plate's outset reaches
        // past an end only while the list rests on that end.
        let bleed = self.bleed && crate::blur::active();
        let right = rect.right.max(col.right + air);
        let offset = self.tree.get_mut().offset(list);
        let top_air = if offset > 0.5 { 0.0 } else { air };
        let bottom_air = if self.reach.get() - offset > 0.5 {
            0.0
        } else {
            air
        };
        let (top, bottom) = match bleed {
            true => {
                let clip = canvas.local_clip_bounds().unwrap_or(rect);
                (
                    clip.top.min(rect.top - air),
                    clip.bottom.max(rect.bottom + air),
                )
            }
            false => (rect.top - top_air, rect.bottom + bottom_air),
        };
        let view = Rect::from_ltrb(rect.left - air, top, right, bottom);
        let (pad_top, pad_bottom) = (rect.top - view.top, view.bottom - rect.bottom);
        let this = &*self;
        let root = El::scroll(list, Axis::Vertical)
            .gap((space::ROW_GAP * k) as f32)
            .style(|s| {
                s.align_items = taffy::AlignItems::START;
                s.padding.left = taffy::LengthPercentage::length(air + col.left - rect.left);
                s.padding.top = taffy::LengthPercentage::length(pad_top);
                s.padding.bottom = taffy::LengthPercentage::length(pad_bottom);
            })
            .children(rows.iter().enumerate().map(|(i, row)| {
                let cell = El::paint(move |canvas, cell| {
                    if this.lifted != Some(i) {
                        this.paint_row(canvas, ui, fonts, i, row, cell, k, dot_gutter);
                    }
                })
                .id(row_id(i))
                .focusable((corner::BLOCK * k) as f32)
                .size(row_w as f32, (ROW_H * k) as f32);
                match row.header {
                    Some(_) => cell.style(|s| {
                        s.margin.top = taffy::LengthPercentageAuto::length((HEADER_H * k) as f32);
                    }),
                    None => cell,
                }
            }));
        let mut tree = this.tree.borrow_mut();
        let frame = tree.layout(root, view);
        // The tree glides to centre the focused row in `rect` while the list follows focus;
        // a finger parks it until a move asks again.
        let (_, max) = frame.scroll(list).expect("the list is a scroll");
        this.reach.set(max);
        let (centre, depth) = rest(|i| frame.rect(row_id(i)), this.cursor, rows.len(), rect, k);
        let target = centre.map_or(0.0, |y| (y - rect.center_y()).clamp(0.0, max));
        if this.follow.get() {
            tree.follow(list, target, snap || ui.reduce_motion);
        }
        let scroll_settled = !tree.moving(list) && !tree.following(list);
        tree.set_focus(active.then(|| row_id(this.cursor)));
        if bleed {
            tree.paint_focus(canvas, ui, frame, k as f32, dt);
        } else {
            let scrolled = (tree.offset(list), max);
            soft_scroll_by(canvas, ui, view, rect, scrolled, depth, k, || {
                tree.paint_focus(canvas, ui, frame, k as f32, dt);
            });
        }
        // The lifted row travels from its cell, or from the slot if scrolled out of view.
        if let (Some(i), Some((slot, t))) = (this.lifted, this.lift) {
            let from = tree.rect(row_id(i)).map_or(slot, |r| r.top);
            let top = from + (slot - from) * t as f32;
            let cell = Rect::from_xywh(col.left, top, row_w as f32, (ROW_H * k) as f32);
            this.paint_row(canvas, ui, fonts, i, &rows[i], cell, k, dot_gutter);
        }
        drop(tree);
        scroll_settled
    }

    /// What a pointer hits: each cell as laid out, not the drawing's ease, cut to the part the
    /// viewport shows, with its trailing buttons and slider track. A row scrolled out of view
    /// has none.
    fn record_geometry(&mut self, rows: &[RowSpec], k: f64, dot_gutter: f64) {
        self.geom_k = k;
        let tree = self.tree.get_mut();
        let cells: Vec<Option<(Rect, Rect)>> = (0..rows.len())
            .map(|i| Some((tree.rect(row_id(i))?, tree.visible(row_id(i))?)))
            .collect();
        self.geom = (cells.iter())
            .map(|c| c.map_or_else(Rect::new_empty, |(_, shown)| shown))
            .collect();
        let cut = |mut r: Rect, shown: Rect| {
            if r.intersect(shown) {
                r
            } else {
                Rect::new_empty()
            }
        };
        self.buttons_geom = (rows.iter().zip(&cells))
            .map(|(row, c)| match *c {
                Some((cell, shown)) => button_rects(cell, row, k).map(|b| cut(b, shown)).collect(),
                None => Vec::new(),
            })
            .collect();
        self.tracks_geom = (rows.iter().zip(&cells))
            .map(|(row, c)| match *c {
                Some((cell, _)) => track_rect(cell, row, k, dot_gutter),
                None => Rect::new_empty(),
            })
            .collect();
    }

    /// Nothing is still moving: entrance, focus, plate, bump, slip, scroll and knobs.
    fn settled(&self, rows: &[RowSpec], active: bool, scroll_settled: bool) -> bool {
        let cursor = if active { Some(self.cursor) } else { None };
        let focus_target = |i: usize| if Some(i) == cursor { 1.0 } else { 0.0 };
        self.entrance.is_none()
            && (self.state.iter().enumerate()).all(|(i, (_, st))| st.focus == focus_target(i))
            && !self.tree.borrow().plate_busy()
            && self.bump.pos == 0.0
            && self.bump.vel == 0.0
            && self.slip.pos == 0.0
            && scroll_settled
            && (self.state.iter().zip(rows)).all(
                |((_, st), r)| !matches!(r.control, Control::Toggle(_) if st.knob != knob_rest(r)),
            )
    }

    /// Row `i` at `cell`, as this frame's springs have it ([`RowLook::draw`]).
    #[allow(clippy::too_many_arguments)]
    fn paint_row(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        i: usize,
        row: &RowSpec,
        cell: Rect,
        k: f64,
        dot_gutter: f64,
    ) {
        // Gate on index AND id: an index is not identity across a rebuild.
        let slip = (self.slip_prev.as_ref()).filter(|p| p.row == i && p.id == row.id);
        let slip = slip.map(|p| Slip {
            was: &p.text,
            offset: p.offset,
            pos: self.slip.pos,
            arm: p.arm,
        });
        let (_, st) = &self.state[i];
        let look = RowLook {
            focus: st.focus,
            knob: st.knob,
            arrived: self
                .entrance
                .map_or(EntranceAt::SETTLED, |e| e.at(i, self.age)),
            recoil: self.bump.pos * k * whip(i.abs_diff(self.cursor)),
            slip,
            in_card: self.in_card,
        };
        look.draw(canvas, ui, fonts, row, cell, k, dot_gutter);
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
        // Trailing buttons take the row's right end; the value field ends before them.
        let row_w = row_w - paint_buttons(canvas, ui, row, r, cy, f, k);
        // The dot marks the row's value, so it reads as part of that group: outboard of
        // the value, inboard of the buttons. The gutter is reserved on every row, or one
        // marked row pulls its own value in past its neighbours'.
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
            return Some(x0 + row_w - 16.0 * k - super::switch::SWITCH_W * k);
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
        } else if (row.value_dim && preedit.is_empty()) || !row.enabled {
            ui.ink(Tone::OFF)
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
/// trailing buttons and the dot gutter), the centre line `cy`, the value baseline `centred`,
/// focus `f`, scale `k` and the list's dot gutter.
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

/// Round icon buttons at the row's right end; returns the width they take.
fn paint_buttons(
    canvas: &Canvas,
    ui: &Frame,
    row: &RowSpec,
    r: Rect,
    cy: f64,
    f: f64,
    k: f64,
) -> f64 {
    let buttons_w = row.buttons.len() as f64 * BUTTON_PITCH * k;
    for (j, (name, b)) in row.buttons.iter().zip(button_rects(r, row, k)).enumerate() {
        let (cx, d) = (f64::from(b.center_x()), BUTTON_D * k);
        let lit = row.button == Some(j) && f > 0.5;
        if lit {
            canvas.draw_circle(
                (cx as f32, cy as f32),
                (d / 2.0) as f32,
                &fill(ui.accent(ACCENT)),
            );
        } else {
            canvas.draw_circle(
                (cx as f32, cy as f32),
                (d / 2.0) as f32,
                &fill(ui.fg(BUTTON_FACE + BUTTON_LIFT * f as f32)),
            );
        }
        if let Some(icon) = crate::icons::by_name(name) {
            let icon_tone = if lit {
                ui.on_accent()
            } else {
                row_tone(row, ui.ink(Tone::TEXT), ui.ink(Tone::THIRD))
            };
            crate::icons::draw_icon(
                canvas,
                icon,
                cx as f32,
                cy as f32,
                (18.0 * k) as f32,
                k as f32,
                icon_tone,
            );
        }
    }
    buttons_w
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
                soft_scroll_by(canvas, ui, rect, rect, (0.0, 100.0), depth, 1.0, || {
                    let ink = Color4f::new(1.0, 1.0, 1.0, 1.0);
                    words.draw(canvas, text, 20.0, f64::from(base), ink);
                });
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

    /// The focus plate's blurred shadow falls below its row, and the reduced interface draws
    /// none, as it draws none under any other plate.
    #[test]
    fn the_reduced_interface_drops_the_plates_shadow() {
        let fonts = crate::theme::build_fonts().unwrap();
        let (w, h) = (900, 400);
        let rect = Rect::from_xywh(0.0, 0.0, w as f32, h as f32);
        let lit_under_row = |reduced_ui: bool| {
            let ui = &crate::theme::Frame {
                reduced_ui,
                ..Default::default()
            };
            let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
            let mut list = MenuList::new();
            let rows = value_row("HEVC");
            for _ in 0..60 {
                surface
                    .canvas()
                    .clear(skia_safe::Color4f::new(0.0, 0.0, 0.0, 0.0));
                list.render(
                    surface.canvas(),
                    ui,
                    rect,
                    &rows,
                    &fonts,
                    1.0,
                    1.0 / 60.0,
                    true,
                );
            }
            let r = list.row_rect(0).expect("the row is on screen");
            let px = read_back(&mut surface, w, h);
            // Past the plate's 7 px outset, where only its shadow reaches.
            let top = r.bottom as i32 + 9;
            (top..top + 16)
                .flat_map(|y| (r.left as i32..r.right as i32).map(move |x| (y * w + x) * 4 + 3))
                .filter(|&i| px[i as usize] > 0)
                .count()
        };
        assert!(lit_under_row(false) > 0, "the probe sees the shadow");
        assert_eq!(lit_under_row(true), 0);
    }

    /// A list's viewport ends [`PLATE_AIR`] past its last row. The focused last row's shadow
    /// falls on past that, in a list that fits its rect and in one scrolled to its end.
    #[test]
    fn the_last_rows_shadow_falls_past_the_viewport() {
        let fonts = crate::theme::build_fonts().unwrap();
        let ui = &Frame::default();
        let (w, h) = (900, 400);
        let rows: Vec<RowSpec> = (0..3)
            .map(|i| RowSpec::action(format!("Row {i}"), true))
            .collect();
        for shown in [3.0, 2.0] {
            let tall = shown * (ROW_H + space::ROW_GAP) - space::ROW_GAP;
            let rect = Rect::from_xywh(0.0, 20.0, w as f32, tall as f32);
            let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
            let mut list = MenuList::new();
            list.in_card = true;
            list.jump_to(2);
            for _ in 0..60 {
                let clear = skia_safe::Color4f::new(0.0, 0.0, 0.0, 0.0);
                surface.canvas().clear(clear);
                list.render(
                    surface.canvas(),
                    ui,
                    rect,
                    &rows,
                    &fonts,
                    1.0,
                    1.0 / 60.0,
                    true,
                );
            }
            let px = read_back(&mut surface, w, h);
            let past = rect.bottom as i32 + PLATE_AIR as i32 + 2;
            let lit = (past..past + 12)
                .flat_map(|y| (100..800).map(move |x| (y * w + x) * 4 + 3))
                .filter(|&i| px[i as usize] > 0)
                .count();
            assert!(lit > 0, "{shown} rows shown: the shadow is cut");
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

    #[test]
    fn menu_list_moves_and_recoils() {
        let mut l = MenuList::new();
        assert!(matches!(
            l.menu(MenuEvent::Move(MenuDir::Down), 3).1,
            Some(MenuPulse::Move)
        ));
        assert_eq!(l.cursor, 1);
        assert!(matches!(
            l.menu(MenuEvent::Move(MenuDir::Up), 3).1,
            Some(MenuPulse::Move)
        ));
        assert!(matches!(
            l.menu(MenuEvent::Move(MenuDir::Up), 3).1,
            Some(MenuPulse::Boundary)
        ));
        assert!(l.bump.vel.abs() > 1.0, "recoil engaged");
        assert_eq!(
            l.menu(MenuEvent::Move(MenuDir::Right), 3).0,
            ListMsg::Adjust(1)
        );
        assert_eq!(l.menu(MenuEvent::Confirm, 3).0, ListMsg::Activate);
    }

    fn value_row(value: &str) -> Vec<RowSpec> {
        vec![RowSpec {
            label: "Bitrate".into(),
            value: Some(value.into()),
            adjustable: true,
            ..RowSpec::default()
        }]
    }

    type Band = (usize, (i32, i32), (i32, i32));

    /// A column of steppable rows. A one-row list cannot catch a crossfade that
    /// leaks: the slipping row would be the only row.
    fn value_rows(values: &[&str]) -> Vec<RowSpec> {
        values
            .iter()
            .enumerate()
            .map(|(i, v)| RowSpec {
                label: format!("Option {i}"),
                value: Some((*v).to_string()),
                adjustable: true,
                ..RowSpec::default()
            })
            .collect()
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

    /// Differing bytes in one band. A count: `assert_eq!` on a megapixel prints a megapixel.
    fn band_diff(a: &[u8], b: &[u8], w: i32, x: (i32, i32), y: (i32, i32)) -> usize {
        let mut differing = 0;
        for row in y.0..y.1 {
            let base = (row * w * 4) as usize;
            let span = base + x.0 as usize * 4..base + x.1 as usize * 4;
            differing += a[span.clone()]
                .iter()
                .zip(&b[span])
                .filter(|(p, q)| p != q)
                .count();
        }
        differing
    }

    /// Rows shrink under a cursor when another writer forgets a host.
    #[test]
    fn a_cursor_past_a_shrunk_list_steps_back_onto_it() {
        let mut list = MenuList::new();
        list.jump_to(4);
        let (_, pulse) = list.menu(MenuEvent::Move(MenuDir::Up), 2);
        assert!(matches!(pulse, Some(MenuPulse::Move)));
        assert_eq!(list.cursor, 0);
    }

    /// A row keeps its own focus and switch when a row above it goes: the state follows the
    /// row's id, not its place.
    #[test]
    fn a_row_keeps_its_state_when_a_row_above_it_goes() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 600)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 900.0, 600.0);
        let rows = |of: &[(&str, bool)]| -> Vec<RowSpec> {
            (of.iter())
                .map(|(l, on)| RowSpec {
                    id: Some(l.to_string()),
                    ..RowSpec::toggle(*l, *on)
                })
                .collect()
        };
        let mut list = MenuList::new();
        list.jump_to(2);
        let three = rows(&[("A", false), ("B", false), ("C", true)]);
        for _ in 0..120 {
            list.render(
                surface.canvas(),
                ui,
                rect,
                &three,
                &fonts,
                1.0,
                1.0 / 60.0,
                true,
            );
        }
        assert_eq!(list.state[2].1.focus, 1.0);
        // A goes; the screen keeps its cursor on C, now second.
        list.cursor = 1;
        let two = rows(&[("B", false), ("C", true)]);
        list.render(
            surface.canvas(),
            ui,
            rect,
            &two,
            &fonts,
            1.0,
            1.0 / 60.0,
            true,
        );
        assert_eq!(list.state[1].1.focus, 1.0, "C stays focused");
        assert_eq!(list.state[1].1.knob, 1.0, "and on");
        assert_eq!(list.state[0].1.focus, 0.0, "B stays unfocused");
    }

    /// A row's label is not its identity. An action relabels itself while it runs, and every
    /// label changes with the language: the focused row stays lit through the change.
    #[test]
    fn a_row_keeps_its_state_when_its_label_changes() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 600)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 900.0, 600.0);
        let rows = |pin: &str, action: &str| {
            let pin = RowSpec::field(pin, String::new(), "1234");
            vec![pin, RowSpec::action(action, true)]
        };
        let mut list = MenuList::new();
        list.jump_to(1);
        let mut focus = |rows: &[RowSpec]| {
            list.render(surface.canvas(), ui, rect, rows, &fonts, 1.0, 0.0, true);
            list.state[1].1.focus
        };
        assert_eq!(focus(&rows("PIN", "Pair")), 1.0);
        assert_eq!(focus(&rows("PIN", "Pairing…")), 1.0, "Pair runs");
        assert_eq!(focus(&rows("PIN", "Koppeln")), 1.0, "German");
    }

    /// A pointer reaches a row only where the row is drawn. Scrolled down, the list keeps its
    /// first rows laid out above its viewport: a hover or a press there moves nothing, and a
    /// row cut by the viewport's edge takes the pointer on its drawn part alone.
    /// A list 178 dp high (Settings in a 444 dp side) holds the focused row and the next one
    /// whole, centred, and each soft edge takes only the row past them. At 300 dp the focused
    /// row rests centred between two whole rows.
    #[test]
    fn a_short_list_keeps_a_neighbour_whole() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 900)).unwrap();
        let rows = value_rows(&["x"; 20]);
        for h in [178.0, 300.0] {
            let rect = Rect::from_xywh(0.0, 200.0, 900.0, h);
            let mut list = MenuList::new();
            list.jump_to(10);
            for _ in 0..120 {
                list.render(
                    surface.canvas(),
                    ui,
                    rect,
                    &rows,
                    &fonts,
                    1.0,
                    1.0 / 60.0,
                    true,
                );
            }
            let at = |i| list.tree.borrow().rect(row_id(i)).expect("placed");
            let inside = |r: Rect| r.top >= rect.top && r.bottom <= rect.bottom;
            let (up, focus, down) = (at(9), at(10), at(11));
            assert!(
                inside(focus) && inside(down),
                "{h}: {focus:?} and {down:?} whole"
            );
            match h < 200.0 {
                true => {
                    let (above, below) = (focus.top - rect.top, rect.bottom - down.bottom);
                    assert!(
                        (above - below).abs() < 1.0,
                        "{h}: centred, {above} and {below}"
                    );
                    assert!(
                        above <= SOFT_EDGE as f32,
                        "{h}: an edge takes only the next row"
                    );
                    assert!(!inside(up) && !inside(at(12)), "{h}: one row in each edge");
                }
                false => assert!(inside(up), "{h}: {up:?} whole too"),
            }
        }
    }

    /// The first rows of a list share the scroll's start as their target, so a step between two
    /// of them asks for no new place.
    #[test]
    fn a_step_after_a_drag_brings_the_focused_row_back() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 400)).unwrap();
        let rect = Rect::from_wh(900.0, 400.0);
        let rows = value_rows(&["x"; 30]);
        let mut list = MenuList::new();
        let mut frames = |list: &mut MenuList| {
            for _ in 0..90 {
                list.render(
                    surface.canvas(),
                    ui,
                    rect,
                    &rows,
                    &fonts,
                    1.0,
                    1.0 / 60.0,
                    true,
                );
            }
        };
        frames(&mut list);
        for kind in [
            PointerKind::PanStart { horizontal: false },
            PointerKind::Pan {
                dx: 0.0,
                dy: -600.0,
            },
            PointerKind::Fling { vx: 0.0, vy: 0.0 },
        ] {
            let (x, y) = (450.0, 200.0);
            assert!(list.pan(Pointer { x, y, kind }), "{kind:?}");
        }
        frames(&mut list);
        let offset = |list: &MenuList| list.tree.borrow().offset(Id::new(LIST, 0));
        assert_eq!(offset(&list), 600.0, "parked");
        list.menu(MenuEvent::Move(MenuDir::Down), rows.len());
        frames(&mut list);
        assert_eq!((list.cursor, offset(&list)), (1, 0.0));
    }

    #[test]
    fn a_row_scrolled_out_of_view_takes_no_pointer() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 900)).unwrap();
        let rect = Rect::from_xywh(0.0, 400.0, 900.0, 300.0);
        let rows = value_rows(&["x"; 20]);
        let mut list = MenuList::new();
        list.jump_to(10);
        list.follow.set(false);
        // Row 3 straddles the viewport's top edge; rows 0 to 2 lie wholly above it.
        let pitch = ROW_H + space::ROW_GAP;
        let offset = 3.0 * pitch + PLATE_AIR + ROW_H / 2.0;
        for _ in 0..3 {
            list.tree
                .get_mut()
                .set_offset(Id::new(LIST, 0), offset as f32);
            list.render(surface.canvas(), ui, rect, &rows, &fonts, 1.0, 0.0, true);
        }
        // Scrolled off its top, the viewport ends at the list's own edge.
        let view_top = rect.top;
        let laid = |i| {
            list.tree
                .borrow()
                .rect(row_id(i))
                .expect("a target stays placed")
        };
        let (hidden, cut) = (laid(1), laid(3));
        assert!(hidden.bottom < view_top && cut.top < view_top && cut.bottom > view_top);
        let at = |x: f32, y: f32, kind| Pointer {
            x: f64::from(x),
            y: f64::from(y),
            kind,
        };
        let (x, len) = (hidden.center_x(), rows.len());
        for kind in [PointerKind::Move, PointerKind::Press] {
            let (msg, pulse) = list.pointer(at(x, hidden.center_y(), kind), len);
            assert!(msg == ListMsg::None && pulse.is_none(), "row 1, {kind:?}");
            let (msg, pulse) = list.pointer(at(x, view_top - 4.0, kind), len);
            assert!(
                msg == ListMsg::None && pulse.is_none(),
                "row 3 above the edge"
            );
        }
        assert_eq!(list.cursor, 10);
        list.pointer(at(x, view_top + 4.0, PointerKind::Move), len);
        assert_eq!(list.cursor, 3, "row 3 below the edge");
    }

    /// The field being typed leaves its cell for the slot over the keyboard, below the
    /// list's rect, where no soft edge reaches it.
    #[test]
    fn a_lifted_caret_row_leaves_its_cell_for_the_slot() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let (w, h) = (900, 600);
        let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, w as f32, 200.0);
        let clear = skia_safe::Color4f::new(0.0, 0.0, 0.0, 1.0);
        let mut rows = value_rows(&["Native", "Automatic", "20 Mbps", "Balanced", "On", "Off"]);
        rows[2].caret = true;
        let mut settle = |lift| {
            let mut list = MenuList::new();
            list.jump_to(2);
            list.lift = lift;
            for _ in 0..240 {
                surface.canvas().clear(clear);
                list.render(
                    surface.canvas(),
                    ui,
                    rect,
                    &rows,
                    &fonts,
                    1.0,
                    1.0 / 60.0,
                    false,
                );
            }
            let cell = list.row_rect(2).expect("the field's cell is in view");
            (read_back(&mut surface, w, h), cell)
        };
        let (still, cell) = settle(None);
        let (lifted, _) = settle(Some((480.0, 1.0)));
        let x = (cell.left as i32, cell.right as i32);
        let slot = (480, 480 + ROW_H as i32);
        assert!(
            band_diff(&lifted, &still, w, x, slot) > 0,
            "the row draws at its slot"
        );
        let cell_y = (cell.top as i32, cell.bottom as i32);
        assert!(
            band_diff(&lifted, &still, w, x, cell_y) > 0,
            "and leaves its cell"
        );
    }

    /// An input method's text in progress draws where the committed text would, after the
    /// value or in place of the placeholder, plus an underline below the centre line. The
    /// field records where its caret is.
    #[test]
    fn a_composing_field_draws_its_text_in_progress_underlined() {
        let fonts = crate::theme::build_fonts().unwrap();
        let (w, h) = (900, 200);
        let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, w as f32, h as f32);
        let clear = skia_safe::Color4f::new(0.0, 0.0, 0.0, 1.0);
        let mut draw = |value: &str, preedit: &str| {
            let ui = crate::theme::Frame {
                preedit: preedit.into(),
                ..Default::default()
            };
            let mut field = RowSpec::field("Name", value.into(), "Placeholder");
            field.caret = true;
            let rows = [field];
            let mut list = MenuList::new();
            for _ in 0..240 {
                surface.canvas().clear(clear);
                let canvas = surface.canvas();
                list.render(canvas, &ui, rect, &rows, &fonts, 1.0, 1.0 / 60.0, true);
            }
            let cell = list.row_rect(0).expect("the field is in view");
            (read_back(&mut surface, w, h), cell, ui.caret.get())
        };
        let (composing, cell, caret) = draw("ab", "cd");
        let (plain, ..) = draw("ab", "");
        let (committed, ..) = draw("abcd", "");
        let (over_placeholder, ..) = draw("", "cd");
        let (cd, ..) = draw("cd", "");
        let x = (cell.left as i32, cell.right as i32);
        let row = (cell.top as i32, cell.bottom as i32);
        let above = (cell.top as i32, (cell.top + cell.bottom) as i32 / 2);
        assert!(band_diff(&composing, &plain, w, x, row) > 0, "it draws");
        assert_eq!(band_diff(&composing, &committed, w, x, above), 0);
        assert!(
            band_diff(&composing, &committed, w, x, row) > 0,
            "underlined"
        );
        assert_eq!(band_diff(&over_placeholder, &cd, w, x, above), 0);
        let (field, offset) = caret.expect("the caret row records itself");
        assert!((field.top - cell.top).abs() < 1.0, "{field:?} vs {cell:?}");
        assert!(
            offset > field.width() / 2.0 && offset < field.width(),
            "{offset}"
        );
    }

    /// Stepping one row must leave every other row's pixels unchanged. One
    /// slip spring for the list: ungated alpha blanks the whole value column.
    #[test]
    fn stepping_one_value_leaves_the_other_rows_alone() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let (w, h) = (900, 600);
        let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, w as f32, h as f32);
        let clear = skia_safe::Color4f::new(0.0, 0.0, 0.0, 1.0);
        let dt = 1.0 / 60.0;
        let before = value_rows(&["Native", "Automatic", "20 Mbps", "Balanced", "On", "Off"]);
        let mut list = MenuList::new();
        // Settle first: entrance, scroll, and focus travel on their own; the claim is nothing else moves.
        for _ in 0..240 {
            surface.canvas().clear(clear);
            list.render(surface.canvas(), ui, rect, &before, &fonts, 1.0, dt, true);
        }
        let bands: Vec<Band> = (1..before.len())
            .map(|i| {
                let r = list.row_rect(i).expect("every row is on screen");
                (
                    i,
                    (r.left as i32, r.right as i32),
                    (r.top as i32, r.bottom as i32),
                )
            })
            .collect();
        let settled = read_back(&mut surface, w, h);

        // Probe: a different value in this band must actually differ, so the
        // equality below is not two identical patches of background.
        let mut probe = MenuList::new();
        let probed = value_rows(&["Native", "Automatic", "20 Mbps", "Native", "On", "Off"]);
        for _ in 0..240 {
            surface.canvas().clear(clear);
            probe.render(surface.canvas(), ui, rect, &probed, &fonts, 1.0, dt, true);
        }
        let probe_px = read_back(&mut surface, w, h);
        let (_, px_x, px_y) = bands[2];
        assert!(
            band_diff(&probe_px, &settled, w, px_x, px_y) > 0,
            "row 3's band must contain row 3's value"
        );

        assert_eq!(
            list.menu(MenuEvent::Move(MenuDir::Right), before.len()).0,
            ListMsg::Adjust(1)
        );
        let after = value_rows(&[
            "Match window",
            "Automatic",
            "20 Mbps",
            "Balanced",
            "On",
            "Off",
        ]);
        let mut armed = false;
        for frame in 0..12 {
            surface.canvas().clear(clear);
            list.render(surface.canvas(), ui, rect, &after, &fonts, 1.0, dt, true);
            armed |= list.slip_prev.is_some();
            let px = read_back(&mut surface, w, h);
            for (i, bx, by) in &bands {
                assert_eq!(
                    band_diff(&px, &settled, w, *bx, *by),
                    0,
                    "row {i} redrew on frame {frame} of a step made on row 0"
                );
            }
        }
        assert!(armed, "the step must have animated, or this proves nothing");
    }

    /// A stepped value stays inside its field, however wide the value it leaves.
    /// Asserted on the band outside the field (chevron, panel edge): that ink
    /// is fixed once settled, so any change there is escaped text.
    #[test]
    fn a_stepped_value_stays_inside_its_field() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let (w, h) = (900, 600);
        let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, w as f32, h as f32);
        let clear = skia_safe::Color4f::new(0.0, 0.0, 0.0, 1.0);
        let dt = 1.0 / 60.0;
        let mut list = MenuList::new();
        let wide = value_row("PyroWave (wired LAN)");
        for _ in 0..240 {
            surface.canvas().clear(clear);
            list.render(surface.canvas(), ui, rect, &wide, &fonts, 1.0, dt, true);
        }
        let r = list.row_rect(0).expect("the row is on screen");
        // Field right edge as `render` computes it (16 dp gutter + 18 dp chevrons, k = 1). Two px of clip slack.
        let field_right = (f64::from(r.right) - 16.0 - 18.0).ceil() as i32;
        let outside = (field_right + 2, w);
        let band_y = (r.top as i32, r.bottom.ceil() as i32);
        let settled = read_back(&mut surface, w, h);

        list.menu(MenuEvent::Move(MenuDir::Right), 1);
        let narrow = value_row("AV1");
        let mut armed = false;
        for frame in 0..16 {
            surface.canvas().clear(clear);
            list.render(surface.canvas(), ui, rect, &narrow, &fonts, 1.0, dt, true);
            armed |= list.slip_prev.is_some();
            let px = read_back(&mut surface, w, h);
            assert_eq!(
                band_diff(&px, &settled, w, outside, band_y),
                0,
                "value ink escaped the field on frame {frame}"
            );
        }
        assert!(armed, "the step must have animated, or this proves nothing");
    }

    /// A long label beside a long value, at a stream sheet's row width. A disabled row's reason
    /// shortens; a stepped choice stays whole and the label is cut instead. Either way the
    /// value's ink starts at least one control's gap right of the label's.
    #[test]
    fn a_long_value_never_runs_over_its_label() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let (w, h) = (504, 200);
        let rect = Rect::from_xywh(0.0, 0.0, w as f32, h as f32);
        let runs = |row: RowSpec| {
            let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
            let (rows, mut list) = (vec![row], MenuList::new());
            for _ in 0..120 {
                list.render(
                    surface.canvas(),
                    ui,
                    rect,
                    &rows,
                    &fonts,
                    1.0,
                    1.0 / 60.0,
                    true,
                );
            }
            crate::textprobe::begin();
            list.render(
                surface.canvas(),
                ui,
                rect,
                &rows,
                &fonts,
                1.0,
                1.0 / 60.0,
                true,
            );
            crate::textprobe::end()
        };
        let apart = |label: &crate::textprobe::Run, value: &crate::textprobe::Run| {
            value.x0 >= label.x1 + space::CONTROL_GAP as f32 - 1.0
        };

        let (label, reason) = (
            "Scrollrichtung umkehren",
            "Zeigereingaben sind nicht erlaubt",
        );
        let mut row = RowSpec::field(label, reason.into(), "");
        row.enabled = false;
        let drawn = runs(row);
        let l = drawn
            .iter()
            .find(|r| r.text == label)
            .expect("the label stands whole");
        let v = (drawn.iter())
            .find(|r| r.text.ends_with("erlaubt"))
            .expect("the reason is drawn");
        assert!(apart(l, v), "the reason {v:?} runs over the label {l:?}");
        assert!(v.text.starts_with('\u{2026}'), "the reason shortens: {v:?}");

        let label = "Transmission directe du Steam Controller 2 et de la manette";
        let choice = RowSpec {
            label: label.into(),
            value: Some("D\u{e9}sactiv\u{e9}".into()),
            adjustable: true,
            ..RowSpec::default()
        };
        let drawn = runs(choice);
        let v = (drawn.iter())
            .find(|r| r.text == "D\u{e9}sactiv\u{e9}")
            .expect("the choice stands whole");
        let l = (drawn.iter())
            .find(|r| r.text.starts_with("Transmission"))
            .expect("the label is drawn");
        assert!(l.text.ends_with('\u{2026}'), "the label gives way: {l:?}");
        assert!(apart(l, v), "the choice {v:?} runs over the label {l:?}");
    }

    /// Trailing buttons sit at the row's right end, in the order given, and the pointer
    /// picks them by index; the lit one is accent-filled. A handle shifts the label.
    #[test]
    fn trailing_buttons_are_hit_in_order_and_light_when_focused() {
        let ui = &crate::theme::Frame::new(
            crate::theme::Ink::of(crate::palette::palette("violet")),
            false,
            false,
            0.0,
        );
        let fonts = crate::theme::build_fonts().unwrap();
        let (w, h) = (900, 400);
        let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, w as f32, h as f32);
        let rows = vec![
            RowSpec::choice("Favourites", "3 games")
                .with_handle(true)
                .with_buttons(&["pencil", "trash-2"], Some(1)),
            RowSpec::action("Add collection", true),
        ];
        let mut list = MenuList::new();
        for _ in 0..90 {
            surface
                .canvas()
                .clear(skia_safe::Color4f::new(0.0, 0.0, 0.0, 1.0));
            list.render(
                surface.canvas(),
                ui,
                rect,
                &rows,
                &fonts,
                1.0,
                1.0 / 60.0,
                true,
            );
        }
        let r0 = list.row_rect(0).unwrap();
        let pencil = list.buttons_geom[0][0];
        let trash = list.buttons_geom[0][1];
        assert!(pencil.right < trash.left && trash.right <= r0.right);
        let at = |r: Rect| Pointer {
            x: f64::from(r.center_x()),
            y: f64::from(r.center_y()),
            kind: PointerKind::Move,
        };
        assert_eq!(list.button_at(at(pencil)), Some((0, 0)));
        assert_eq!(list.button_at(at(trash)), Some((0, 1)));
        assert_eq!(list.button_at(at(list.row_rect(1).unwrap())), None);
        assert!(list.track_frac(0, 0.0).is_none(), "no track on a value row");
        // The lit button is accent (blue-heavy in BGRA), the other is not.
        let buf = read_back(&mut surface, w, h);
        let px = |r: Rect| {
            let (x, y) = (r.center_x() as i32 - 10, r.center_y() as i32 - 10);
            let i = ((y * w + x) * 4) as usize;
            [buf[i], buf[i + 1], buf[i + 2]]
        };
        assert!(
            px(trash)[0] > 150 && px(trash)[1] < 150,
            "lit: {:?}",
            px(trash)
        );
        assert!(
            px(trash)[0] > px(pencil)[0] + 60,
            "unlit is dimmer: {:?} vs {:?}",
            px(pencil),
            px(trash)
        );
    }

    /// A slider row records its track: the pointer's x maps to 0..=1 along it and a point
    /// in the row band over the track counts as on it.
    #[test]
    fn slider_tracks_are_seekable_by_the_pointer() {
        let ui = &crate::theme::Frame::new(
            crate::theme::Ink::of(crate::palette::palette("violet")),
            false,
            false,
            0.0,
        );
        let fonts = crate::theme::build_fonts().unwrap();
        let (w, h) = (900, 300);
        let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, w as f32, h as f32);
        let rows = vec![RowSpec::slider("Bitrate", "40 Mb/s", 0.5)];
        let mut list = MenuList::new();
        for _ in 0..30 {
            list.render(
                surface.canvas(),
                ui,
                rect,
                &rows,
                &fonts,
                1.0,
                1.0 / 60.0,
                true,
            );
        }
        let track = list.tracks_geom[0];
        assert!(track.width() > 100.0);
        let at = |x: f32, y: f32| Pointer {
            x: f64::from(x),
            y: f64::from(y),
            kind: PointerKind::Press,
        };
        assert!(list.on_track(0, at(track.center_x(), track.top - 12.0)));
        assert!(!list.on_track(0, at(track.left - 40.0, track.center_y())));
        let f = list
            .track_frac(0, f64::from(track.left + track.width() * 0.25))
            .unwrap();
        assert!((f - 0.25).abs() < 0.02, "{f}");
        assert_eq!(list.track_frac(0, -10.0), Some(0.0));
    }

    /// The track's grab zone reaches 8 dp past each end, at any scale.
    #[test]
    fn a_slider_grab_zone_scales_with_the_screen() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1800, 600)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 1800.0, 600.0);
        let rows = vec![RowSpec::slider("Bitrate", "40 Mb/s", 0.5)];
        let mut list = MenuList::new();
        for _ in 0..30 {
            list.render(
                surface.canvas(),
                ui,
                rect,
                &rows,
                &fonts,
                2.0,
                1.0 / 60.0,
                true,
            );
        }
        let track = list.tracks_geom[0];
        let at = |x: f32| Pointer {
            x: f64::from(x),
            y: f64::from(track.center_y()),
            kind: PointerKind::Press,
        };
        assert!(list.on_track(0, at(track.left - 12.0)), "within 8 dp at 2x");
        assert!(list.on_track(0, at(track.right + 12.0)));
        assert!(!list.on_track(0, at(track.left - 20.0)));
    }

    /// The pointer shells' controls: a switch's knob crosses its track when the row flips
    /// and lands accent-lit; a slider's fill follows its fraction; an icon and a note draw
    /// beside the label without leaving the row.
    #[test]
    fn toggle_and_slider_rows_draw_their_controls() {
        let ui = &crate::theme::Frame::new(
            crate::theme::Ink::of(crate::palette::palette("violet")),
            false,
            false,
            0.0,
        );
        let fonts = crate::theme::build_fonts().unwrap();
        let (w, h) = (900, 600);
        let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, w as f32, h as f32);
        let clear = skia_safe::Color4f::new(0.0, 0.0, 0.0, 1.0);
        let dt = 1.0 / 60.0;
        let rows = |on: bool, frac: f32| {
            vec![
                RowSpec::toggle("HDR", on)
                    .with_icon("sun")
                    .with_note("10-bit, BT.2020 PQ"),
                RowSpec::slider("Bitrate", "40 Mb/s", frac),
                RowSpec::choice("Codec", "HEVC"),
            ]
        };
        let mut list = MenuList::new();
        for _ in 0..120 {
            surface.canvas().clear(clear);
            list.render(
                surface.canvas(),
                ui,
                rect,
                &rows(false, 0.25),
                &fonts,
                1.0,
                dt,
                true,
            );
        }
        let off = read_back(&mut surface, w, h);
        let r0 = list.row_rect(0).unwrap();
        let r1 = list.row_rect(1).unwrap();
        // The knob rests at the track's left while off: that end is lit, the right end is not.
        let knob_off = (
            f64::from(r0.right) - 16.0 - 36.0 + 10.0,
            f64::from(r0.center_y()),
        );
        let knob_on = (f64::from(r0.right) - 16.0 - 10.0, f64::from(r0.center_y()));
        let px = |buf: &[u8], (x, y): (f64, f64)| {
            let i = ((y as i32 * w + x as i32) * 4) as usize;
            [buf[i], buf[i + 1], buf[i + 2]]
        };
        assert!(
            px(&off, knob_off).iter().all(|c| *c > 200),
            "knob at left while off: {:?}",
            px(&off, knob_off)
        );
        assert!(
            !px(&off, knob_on).iter().all(|c| *c > 200),
            "no knob at the right while off: {:?}",
            px(&off, knob_on)
        );

        for _ in 0..120 {
            surface.canvas().clear(clear);
            list.render(
                surface.canvas(),
                ui,
                rect,
                &rows(true, 0.75),
                &fonts,
                1.0,
                dt,
                true,
            );
        }
        let on = read_back(&mut surface, w, h);
        assert!(
            px(&on, knob_on).iter().all(|c| *c > 200),
            "knob at right while on: {:?}",
            px(&on, knob_on)
        );
        // The track under the knob's old seat is now accent-coloured, not grey. `read_back`
        // is BGRA, so the accent's blue leads.
        let seat = px(&on, knob_off);
        assert!(seat[0] > seat[1] + 20, "accent track while on: {seat:?}");
        // Slider: the fill at a quarter is dark past the midpoint, lit at three quarters.
        let mid = (
            f64::from(r1.right) - 16.0 - 18.0 - 60.0,
            f64::from(r1.center_y()),
        );
        assert!(
            px(&off, mid)[0] < 110,
            "quarter fill leaves the midpoint dark: {:?}",
            px(&off, mid)
        );
        assert!(
            px(&on, mid)[0] > 150,
            "three-quarter fill lights the midpoint: {:?}",
            px(&on, mid)
        );
        // The icon sits in the gutter before the label, so its box holds ink. A box,
        // not one pixel: the sun's centre is hollow and would read the row's ground.
        let gutter = (f64::from(r0.left) + 26.0, f64::from(r0.center_y()));
        let inked = (-10..=10).any(|dy| {
            (-12..=12).any(|dx| {
                let at = (gutter.0 + f64::from(dx), gutter.1 + f64::from(dy));
                px(&on, at).iter().all(|c| *c > 120)
            })
        });
        assert!(inked, "icon in the gutter: {:?}", px(&on, gutter));
    }

    /// Slip arms only when the value actually changed, and settles back to
    /// identity. A slip that never returns leaves the value permanently offset.
    #[test]
    fn value_slip_arms_on_a_real_step_and_settles_to_identity() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 600)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 900.0, 600.0);
        let dt = 1.0 / 60.0;
        let mut list = MenuList::new();
        let mut frame = |list: &mut MenuList, rows: &[RowSpec]| {
            list.render(surface.canvas(), ui, rect, rows, &fonts, 1.0, dt, true);
        };

        frame(&mut list, &value_row("10 Mbps"));
        assert_eq!(list.slip.pos, 0.0, "nothing has stepped yet");

        // Honoured: the next frame's value differs.
        assert_eq!(
            list.menu(MenuEvent::Move(MenuDir::Right), 1).0,
            ListMsg::Adjust(1)
        );
        frame(&mut list, &value_row("20 Mbps"));
        assert!(list.slip.pos.abs() > 1.0, "armed: {}", list.slip.pos);
        assert!(
            list.slip_prev.is_some(),
            "the old value is held for the fade"
        );

        for _ in 0..240 {
            frame(&mut list, &value_row("20 Mbps"));
        }
        assert_eq!(list.slip.pos, 0.0, "settled back onto the row");
        assert!(list.slip_prev.is_none(), "and forgot the old value");

        // Refused (value unchanged) must not move. The list detects the change; it does not trust the event.
        list.menu(MenuEvent::Move(MenuDir::Right), 1);
        frame(&mut list, &value_row("20 Mbps"));
        assert_eq!(list.slip.pos, 0.0);
        assert!(list.slip_prev.is_none());
    }

    /// Reduced motion keeps state and drops travel: new value, focused row, no recoil.
    #[test]
    fn reduce_motion_drops_travel_but_not_state() {
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 600)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 900.0, 600.0);
        let dt = 1.0 / 60.0;
        let ui = &crate::theme::Frame {
            reduce_motion: true,
            ..Default::default()
        };
        let mut list = MenuList::new();
        list.render(
            surface.canvas(),
            ui,
            rect,
            &value_row("10 Mbps"),
            &fonts,
            1.0,
            dt,
            true,
        );
        list.menu(MenuEvent::Move(MenuDir::Right), 1);
        list.render(
            surface.canvas(),
            ui,
            rect,
            &value_row("20 Mbps"),
            &fonts,
            1.0,
            dt,
            true,
        );
        assert_eq!(list.slip.pos, 0.0, "no slip under reduced motion");
        assert!(list.slip_prev.is_none());
        // Refused move still pulses; no recoil travel.
        assert!(matches!(
            list.menu(MenuEvent::Move(MenuDir::Up), 1).1,
            Some(MenuPulse::Boundary)
        ));
        list.render(
            surface.canvas(),
            ui,
            rect,
            &value_row("20 Mbps"),
            &fonts,
            1.0,
            dt,
            true,
        );
        assert_eq!(list.bump.pos, 0.0, "recoil travel suppressed");
        // Focus still arrives: reduced motion is not unfocused.
        assert_eq!(list.state[0].1.focus, 1.0);
    }

    /// Mount entrance arms once, retires when done, and is not replayed by a
    /// tab switch (re-fanning on every L1/R1 would flicker a skim).
    #[test]
    fn menu_list_entrance_plays_once_and_retires() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 600)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 900.0, 600.0);
        let dt = 1.0 / 60.0;
        let rows: Vec<RowSpec> = (0..6)
            .map(|i| RowSpec::action(format!("Row {i}"), true))
            .collect();
        let mut list = MenuList::new();

        list.render(surface.canvas(), ui, rect, &rows, &fonts, 1.0, dt, true);
        assert!(list.entrance.is_some(), "armed on the first frame");

        for _ in 0..90 {
            list.render(surface.canvas(), ui, rect, &rows, &fonts, 1.0, dt, true);
        }
        assert!(list.entrance.is_none(), "retired once it played out");

        list.jump_to(3);
        list.render(surface.canvas(), ui, rect, &rows, &fonts, 1.0, dt, true);
        assert!(list.entrance.is_none(), "a tab switch must not replay it");
    }

    #[test]
    fn head_truncation_keeps_the_tail() {
        let fonts = crate::theme::build_fonts().unwrap();
        let t = truncate_head(&fonts.at(Type::VALUE, 1.0), "verylonghostname.local", 60.0);
        assert!(t.starts_with('…'));
        assert!(t.ends_with("local"));
    }
}
