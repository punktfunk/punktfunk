//! The stream's chrome over the video: the stats panel, the corner pills, the bottom pill and the
//! resize notice. Each HUD draw returns the pixels it can touch, so the presenter blends only
//! those (`OverlayFrame::rects`); the resize notice covers the window. Platform-free so the Mac
//! tests prove that reach on a raster and dump each piece.
//!
//! On a side of a split window the chrome draws inside that side's part, and
//! [`crate::roster::Roster`] says what it shows of the players on the side.

use crate::glyphs::pad_icon;
use crate::render::{self, reach, Painted, Painter};
use crate::theme::{fill, spinner, Fonts, Frame, ERROR, W};
use crate::view::prelude::*;
use crate::view::Host;
use crate::widgets::notice::{self, Notice};
use crate::widgets::{Lead, Look, Mark, Pill, Size, Tag, Trail};
use punktfunk_core::config::GamepadPref;
use punktfunk_core::hud::{HudCorner, HudLine, Role};
use skia_safe::{Canvas, Color4f, IRect, RRect, Rect};
use std::rc::Rc;

/// Chrome metrics in px at 100 % (96 dpi). Multiply by the display scale: the overlay
/// is 1:1 in physical pixels, so an unscaled 14 px OSD is half-size on a 200 % panel.
pub(crate) mod base {
    /// OSD/hint size; scale is a multiplier on this.
    pub const FONT_PX: f32 = 14.0;
    pub const OSD_MARGIN: f32 = 12.0;
    pub const OSD_PAD_X: f32 = 10.0;
    pub const OSD_PAD_Y: f32 = 8.0;
    pub const OSD_RADIUS: f32 = 8.0;
    /// Between two corner pills.
    pub const PILL_GAP: f32 = 8.0;
    pub const PILL_BOTTOM: f32 = 24.0;
}

/// The HUD of one render: everything the stream chrome draws but the resize scrim, the exit
/// banner and the ring.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Hud<'a> {
    pub stats: Option<&'a [HudLine]>,
    pub stats_corner: HudCorner,
    /// The stats panel's size on top of the display scale.
    pub stats_scale: f32,
    pub mic_notice: Option<bool>,
    /// The speakers' mute sentence; empty while none shows.
    pub audio_mute: &'a str,
    pub access: Option<&'a str>,
    /// The bottom pill: the access toast, else the capture hint.
    pub pill: Option<&'a str>,
    /// Each held number with the seconds its place still waits.
    pub held: &'a [(u8, u32)],
    /// The side's players, as tags on a chip beside `pad`'s silhouette, at `tags_alpha`;
    /// empty draws no chip.
    pub tags: &'a [u8],
    pub tags_alpha: f32,
    pub pad: GamepadPref,
    /// The side lost its last controller: a card over the dimmed part says so.
    pub lost: bool,
}

/// Draw `hud` on a `width`×`height` canvas at display `scale`, its pills at `ui`'s opacity, over
/// the loss card when there is one. Returns one rect per element drawn, each holding every
/// pixel that element touched; the rest of the canvas is untouched.
///
/// The pills stand in the two top corners, never under the stats panel. The players' chip and
/// their held places take the top left, the top right while the panel holds the top left. The
/// mute and access pills take the top right, the top left while the panel holds the top right;
/// in the chip's corner they stack under the held places. A corner whose column doesn't fit
/// beside a top panel, a gap clear of it, starts its column below the panel's foot.
pub(crate) fn draw_hud(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    hud: &Hud,
    (width, height): (u32, u32),
    scale: f32,
) -> Vec<IRect> {
    let mut drawn = Vec::new();
    if hud.lost {
        draw_lost(canvas, ui, fonts, (width, height), scale);
        drawn.push(IRect::from_wh(width as i32, height as i32));
    }
    let mut panel = None;
    if let Some(stats) = hud.stats {
        let osd_scale = scale * hud.stats_scale.clamp(0.5, 4.0);
        let size = (width, height);
        let corner = hud.stats_corner;
        let at = draw_osd_panel(canvas, fonts, stats, size, osd_scale, corner);
        drawn.push(reach(at));
        panel = (!corner.bottom()).then_some(at);
    }
    let chip_left = hud
        .stats
        .is_none_or(|_| hud.stats_corner != HudCorner::TopLeft);
    let left = hud.stats.is_some() && hud.stats_corner == HudCorner::TopRight;
    // Each pill with its opacity and whether it sits top-left, in drawing order.
    let mut column: Vec<(Pill<'_>, f32, bool)> = Vec::new();
    let tags: Vec<Tag> = hud.tags.iter().map(|&n| Tag::player(n)).collect();
    if !tags.is_empty() {
        let chip = Pill::new(Size::Chip, Look::Video, "")
            .lead(Lead::Mark(Mark::Pad(pad_icon(hud.pad))))
            .trail(Trail::Tags(&tags));
        column.push((chip, hud.tags_alpha, chip_left));
    }
    // Each held place: the player's tag, dimmed, and the time it still waits.
    let waits: Vec<String> = (hud.held.iter())
        .map(|&(_, waits)| pf_client_core::players::held_line(waits))
        .collect();
    for (&(number, _), line) in hud.held.iter().zip(&waits) {
        let tag = Tag {
            held: true,
            ..Tag::player(number)
        };
        let held = Pill::new(Size::Chip, Look::Video, line).lead(Lead::Tag(tag));
        column.push((held, 1.0, chip_left));
    }
    // A host mute stands; the player's own switches say so for a moment and go.
    fn said(text: &str, dot: bool) -> Pill<'_> {
        let p = Pill::new(Size::Chip, Look::Video, text);
        match dot {
            true => p.lead(Lead::Mark(Mark::Dot(ERROR))),
            false => p,
        }
    }
    if let Some(muted) = hud.mic_notice {
        let text = punktfunk_core::audio::mic_mute_label(muted);
        column.push((said(text, muted), 1.0, left));
    }
    if !hud.audio_mute.is_empty() {
        column.push((said(hud.audio_mute, true), 1.0, left));
    }
    // The access chip (preset label + countdown) stacks under them. A full-control
    // permanent session has none.
    if let Some(access) = hud.access {
        column.push((said(access, false), 1.0, left));
    }
    let (margin, gap) = (base::OSD_MARGIN * scale, base::PILL_GAP * scale);
    // Each corner's column, top right and top left, starts under a top panel once any of its
    // pills would come within a gap of it, so one gap runs through the column.
    let mut tops = [margin; 2];
    for (corner, top) in tops.iter_mut().enumerate() {
        let mut y = margin;
        let meets = (column.iter().filter(|c| usize::from(c.2) == corner)).any(|(p, _, left)| {
            let r = pill_rect(fonts, p, (width, y, *left), scale);
            y = r.bottom + gap;
            panel.is_some_and(|at| at.intersects(r.with_outset((gap, gap))))
        });
        if let Some(at) = panel.filter(|_| meets) {
            *top = at.bottom + gap;
        }
    }
    for (p, alpha, left) in &column {
        let top = &mut tops[usize::from(*left)];
        let r = pill_rect(fonts, p, (width, *top, *left), scale);
        p.paint(canvas, &ui.dim(*alpha), fonts, r, f64::from(scale));
        drawn.push(reach(r));
        *top = r.bottom + gap;
    }
    if let Some(text) = hud.pill {
        let at = draw_hint_pill(canvas, ui, fonts, text, (width, height), scale);
        drawn.push(at);
    }
    drawn
}

/// What one side's HUD shows, and the tree it stands in, kept from one frame to the next.
pub(crate) struct HudView {
    host: Host<ViewProps>,
    shown: Option<Rc<Shown>>,
    /// The part it draws in, from the canvas's corner, px.
    part: Rect,
}

#[cfg_attr(not(test), allow(dead_code))]
impl HudView {
    pub(crate) fn new() -> HudView {
        HudView {
            host: Host::new(View),
            shown: None,
            part: Rect::new_empty(),
        }
    }

    /// Brings the view to `hud` over a part of `width`×`height` px at display `scale`, and
    /// answers whether it draws something else there than it last did. While nothing changed
    /// this copies no text and runs no component.
    pub(crate) fn show(
        &mut self,
        ui: &Frame,
        fonts: &Fonts,
        hud: &Hud,
        (width, height): (u32, u32),
        scale: f32,
    ) -> bool {
        let room = Room {
            width,
            scale,
            faces: fonts.faces(),
            language: pf_l10n::language(),
        };
        self.part = Rect::from_wh(width as f32, height as f32);
        let kept = self.shown.take().filter(|s| s.is(hud, &room));
        let shown = kept.unwrap_or_else(|| {
            let hud = Rc::new(Shown::of(hud, fonts, room));
            self.host.show(ViewProps { hud: hud.clone() });
            hud
        });
        let k = f64::from(shown.room.scale);
        self.shown = Some(shown);
        self.host.tree().needs_frame(ui, fonts, self.part, k)
    }

    /// Draws what [`Self::show`] last brought, all of it, its pills at `ui`'s opacity.
    pub(crate) fn draw(&mut self, canvas: &Canvas, ui: &Frame, fonts: &Fonts) {
        let k = (self.shown.as_ref()).map_or(1.0, |s| f64::from(s.room.scale));
        let (tree, part) = (self.host.tree(), self.part);
        tree.frame(canvas, ui, fonts, part, k, 0.0, &mut |_, _| false);
    }

    /// What it last drew on, in the pixels of its surface: a rectangle each for the loss card,
    /// the stats panel and every pill, in that order.
    pub(crate) fn painted(&mut self) -> &[IRect] {
        self.host.tree().painted()
    }
}

/// What a size is measured for: the part's width in px, the display scale, how many faces the
/// fonts hold and the language, which picks the shapes of Han characters.
#[derive(Clone, Copy, PartialEq)]
struct Room {
    width: u32,
    scale: f32,
    faces: usize,
    language: &'static str,
}

/// A [`Hud`] that owns its texts, with what fits them to the part they stand in.
#[derive(PartialEq)]
struct Shown {
    panel: Option<Panel>,
    corner: HudCorner,
    stats_scale: f32,
    mic_notice: Option<bool>,
    audio_mute: String,
    access: Option<String>,
    pill: Option<String>,
    /// The bottom pill's size over the display scale.
    pill_size: f32,
    held: Vec<(u8, u32)>,
    tags: Vec<u8>,
    tags_alpha: f32,
    pad: GamepadPref,
    lost: bool,
    room: Room,
}

impl Shown {
    fn of(hud: &Hud, fonts: &Fonts, room: Room) -> Shown {
        let (width, scale) = (room.width as f32, room.scale);
        // The capture hint already fills most of a 1280 px window at 100 %; fit to the window
        // (4 % gutter) so 2× scale does not overrun both edges.
        let pill_size = hud.pill.map_or(1.0, |text| {
            let w = Pill::new(Size::Chip, Look::Video, text).measure(fonts, f64::from(scale));
            fit_scale(scale, w as f32, width * 0.96) / scale
        });
        Shown {
            panel: (hud.stats).map(|lines| Panel::fit(fonts, lines, hud.stats_scale, width, scale)),
            corner: hud.stats_corner,
            stats_scale: hud.stats_scale,
            mic_notice: hud.mic_notice,
            audio_mute: hud.audio_mute.to_owned(),
            access: hud.access.map(str::to_owned),
            pill: hud.pill.map(str::to_owned),
            pill_size,
            held: hud.held.to_vec(),
            tags: hud.tags.to_vec(),
            tags_alpha: hud.tags_alpha,
            pad: hud.pad,
            lost: hud.lost,
            room,
        }
    }

    fn hud(&self) -> Hud<'_> {
        Hud {
            stats: self.panel.as_ref().map(|p| &*p.lines),
            stats_corner: self.corner,
            stats_scale: self.stats_scale,
            mic_notice: self.mic_notice,
            audio_mute: &self.audio_mute,
            access: self.access.as_deref(),
            pill: self.pill.as_deref(),
            held: &self.held,
            tags: &self.tags,
            tags_alpha: self.tags_alpha,
            pad: self.pad,
            lost: self.lost,
        }
    }

    /// Whether `hud` in `room` looks as this does. A fade counts in 32 steps. A scale counts in
    /// percent: fine enough for every display's, and float noise on one display is no change.
    fn is(&self, hud: &Hud, room: &Room) -> bool {
        let steps = |alpha: f32| (alpha * 32.0).round();
        let percent = |scale: f32| (scale * 100.0).round();
        let mut hud = *hud;
        if steps(hud.tags_alpha) == steps(self.tags_alpha) {
            hud.tags_alpha = self.tags_alpha;
        }
        let mut room = *room;
        if percent(room.scale) == percent(self.room.scale) {
            room.scale = self.room.scale;
        }
        self.room == room && self.hud() == hud
    }

    /// The side's players, as tags on one chip, then each held place: the player's tag, dimmed,
    /// and the time it still waits.
    fn players(&self) -> Vec<Chip> {
        let tags: Vec<Tag> = self.tags.iter().map(|&n| Tag::player(n)).collect();
        let chip = (!tags.is_empty()).then(|| Chip {
            lead: Some(ChipLead::Pad(self.pad)),
            tags,
            alpha: self.tags_alpha,
            ..Chip::of("")
        });
        let held = self.held.iter().map(|&(number, waits)| Chip {
            lead: Some(ChipLead::Tag(Tag {
                held: true,
                ..Tag::player(number)
            })),
            ..Chip::of(&pf_client_core::players::held_line(waits))
        });
        chip.into_iter().chain(held).collect()
    }

    /// The microphone, the speakers, and the access chip (preset and countdown). A host's mute
    /// stands; the player's own switches say so for a moment and go. A full-control permanent
    /// session has no access chip. Words, not a mute glyph Geist lacks.
    fn said(&self) -> Vec<Chip> {
        let said = |text: &str, dot: bool| Chip {
            lead: dot.then_some(ChipLead::Dot),
            ..Chip::of(text)
        };
        let mic = self.mic_notice;
        let mic = mic.map(|muted| said(punktfunk_core::audio::mic_mute_label(muted), muted));
        let mute = (!self.audio_mute.is_empty()).then(|| said(&self.audio_mute, true));
        let access = self.access.as_deref().map(|text| said(text, false));
        [mic, mute, access].into_iter().flatten().collect()
    }
}

/// The HUD over one part: the loss card under all, the stats panel in its corner, the pills in
/// the two top corners, and the capture hint or a toast at the foot.
///
/// The players stand top left and what is said top right. A panel in a top corner has it to
/// itself: every pill goes to the other one, the players first, clear of the panel.
#[component]
fn View(hud: Rc<Shown>) -> Element {
    let (mut left, mut right) = (hud.players(), hud.said());
    let top = hud.panel.is_some() && !hud.corner.bottom();
    if top {
        left.append(&mut right);
        if !hud.corner.right() {
            std::mem::swap(&mut left, &mut right);
        }
    }
    let corner = |x| Pin {
        x,
        y: Align::Start,
        air: base::OSD_MARGIN,
    };
    let columns = [(Align::Start, left), (Align::End, right)];
    rsx! {
        if hud.lost {
            paint { grow: true, painter: Painted::new(Lost) }
        }
        if let Some(panel) = hud.panel.clone() {
            paint {
                pin: Pin {
                    x: if hud.corner.right() { Align::End } else { Align::Start },
                    y: if hud.corner.bottom() { Align::End } else { Align::Start },
                    air: base::OSD_MARGIN * panel.size,
                },
                width: panel.w,
                height: panel.h,
                painter: Painted::new(panel),
            }
        }
        for (x, pills) in columns.into_iter().filter(|(_, pills)| !pills.is_empty()) {
            column {
                key: "{x:?}",
                pin: corner(x),
                gap: base::PILL_GAP,
                clear: top.then_some(base::PILL_GAP),
                for (i, pill) in pills.into_iter().enumerate() {
                    paint { key: "{i}", painter: Painted::new(pill) }
                }
            }
        }
        if let Some(text) = &hud.pill {
            paint {
                pin: Pin {
                    x: Align::Middle,
                    y: Align::End,
                    air: base::PILL_BOTTOM * hud.pill_size,
                },
                painter: Painted::new(Chip { size: hud.pill_size, ..Chip::of(text) }),
            }
        }
    }
}

/// The stats: a translucent rounded panel, one line each, inked by role.
#[derive(Clone, PartialEq)]
struct Panel {
    lines: Rc<[HudLine]>,
    /// Its size over the display scale.
    size: f32,
    /// Design units.
    w: f32,
    h: f32,
}

impl Panel {
    /// The panel of `lines` at `size` over display `scale`, smaller where its widest line and
    /// the margins don't fit `width` px.
    fn fit(fonts: &Fonts, lines: &[HudLine], size: f32, width: f32, scale: f32) -> Panel {
        let widest = |s: f32| {
            let widths = lines.iter().map(|l| chrome_w(fonts, &l.text, s));
            widths.fold(0.0f32, f32::max)
        };
        let size = size.clamp(0.5, 4.0);
        // Width is linear in scale, so one measure finds the fit.
        let s = scale * size;
        let whole = widest(s) + 2.0 * (base::OSD_PAD_X + base::OSD_MARGIN) * s;
        let s = fit_scale(s, whole, width);
        let (_, line) = Panel::line(fonts, s);
        Panel {
            lines: lines.into(),
            size: s / scale,
            w: (widest(s) + 2.0 * base::OSD_PAD_X * s) / scale,
            h: (line * lines.len() as f32 + 2.0 * base::OSD_PAD_Y * s) / scale,
        }
    }

    /// How far a line's baseline is under its top, and how high a line is, px.
    fn line(fonts: &Fonts, scale: f32) -> (f32, f32) {
        let (_, m) = fonts.font(W::Medium, chrome_px(scale)).metrics();
        (-m.ascent, m.descent - m.ascent + m.leading)
    }
}

impl Painter for Panel {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (self.w, self.h)
    }

    fn paint(
        &self,
        canvas: &Canvas,
        _: &Frame,
        fonts: &Fonts,
        rect: Rect,
        k: f64,
        _: &render::Look,
    ) {
        let scale = k as f32 * self.size;
        let radius = base::OSD_RADIUS * scale;
        let ground = fill(Color4f::new(0.0, 0.0, 0.0, 0.62));
        canvas.draw_rrect(RRect::new_rect_xy(rect, radius, radius), &ground);
        let (rise, line) = Panel::line(fonts, scale);
        let x = f64::from(rect.left + base::OSD_PAD_X * scale);
        for (i, l) in self.lines.iter().enumerate() {
            let y = f64::from(rect.top + base::OSD_PAD_Y * scale + rise + line * i as f32);
            let (px, ink) = (chrome_px(scale), role_color(l.role));
            fonts.draw(canvas, &l.text, x, y, W::Medium, px, ink);
        }
    }
}

/// A pill over the stream: what a [`Pill`] borrows, owned.
#[derive(PartialEq)]
struct Chip {
    label: String,
    lead: Option<ChipLead>,
    /// The players' tags after the label.
    tags: Vec<Tag>,
    alpha: f32,
    /// Its size over the display scale.
    size: f32,
}

#[derive(PartialEq)]
enum ChipLead {
    Pad(GamepadPref),
    Tag(Tag),
    /// It is muted.
    Dot,
}

impl Chip {
    fn of(label: &str) -> Chip {
        Chip {
            label: label.to_owned(),
            lead: None,
            tags: Vec::new(),
            alpha: 1.0,
            size: 1.0,
        }
    }

    fn pill(&self) -> Pill<'_> {
        let lead = match &self.lead {
            None => Lead::None,
            Some(ChipLead::Pad(pad)) => Lead::Mark(Mark::Pad(pad_icon(*pad))),
            Some(ChipLead::Tag(tag)) => Lead::Tag(*tag),
            Some(ChipLead::Dot) => Lead::Mark(Mark::Dot(ERROR)),
        };
        Pill::new(Size::Chip, Look::Video, &self.label)
            .lead(lead)
            .trail(Trail::Tags(&self.tags))
    }

    fn k(&self, k: f64) -> f64 {
        f64::from(k as f32 * self.size)
    }
}

impl Painter for Chip {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let (pill, at) = (self.pill(), self.k(k));
        let (w, h) = (pill.measure(fonts, at), pill.height(at));
        ((w / k) as f32, (h / k) as f32)
    }

    fn paint(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        k: f64,
        _: &render::Look,
    ) {
        let ui = ui.dim(self.alpha);
        self.pill().paint(canvas, &ui, fonts, rect, self.k(k));
    }
}

/// A side's last controller left: the part dims under a card that says so, and how another
/// player comes.
#[derive(PartialEq)]
struct Lost;

impl Painter for Lost {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        k: f64,
        _: &render::Look,
    ) {
        let n = Notice {
            lead: notice::Lead::None,
            title: pf_l10n::console::console_side_no_controller_title(),
            line: pf_l10n::console::console_side_no_controller_body(),
            buttons: &[],
        };
        notice::draw_card(canvas, ui, fonts, &n, rect, k);
    }
}

/// Chrome text size at `scale`, px. Chrome draws in Medium; a line is laid out on Geist's
/// metrics, and a fallback run sits on Geist's baseline.
fn chrome_px(scale: f32) -> f64 {
    f64::from(base::FONT_PX * scale)
}

/// [`Fonts::measure`] for chrome text at `scale`.
fn chrome_w(fonts: &Fonts, text: &str, scale: f32) -> f32 {
    fonts.measure(text, W::Medium, chrome_px(scale))
}

/// Shrink `scale` until `width_at_scale` (linear in scale) fits `budget`. DPI-up
/// is only an improvement while the result still fits: the capture hint is ~150
/// chars and already fills a 1280 px window at 100 %.
fn fit_scale(scale: f32, width_at_scale: f32, budget: f32) -> f32 {
    if width_at_scale > budget && width_at_scale > 0.0 {
        (scale * budget / width_at_scale).max(0.1)
    } else {
        scale
    }
}

/// Stats OSD: translucent rounded panel in `corner`, one line each, painted by role. Returns
/// the panel's rectangle; the lines sit inside its padding.
fn draw_osd_panel(
    canvas: &Canvas,
    fonts: &Fonts,
    lines: &[HudLine],
    (width, height): (u32, u32),
    scale: f32,
    corner: HudCorner,
) -> Rect {
    // Width is linear in scale; measure once, then fit so Detailed-tier lines stay in-window.
    let widest_at = |s: f32| {
        (lines.iter())
            .map(|l| chrome_w(fonts, &l.text, s))
            .fold(0.0f32, f32::max)
    };
    let width_at = |s: f32| widest_at(s) + 2.0 * (base::OSD_PAD_X + base::OSD_MARGIN) * s;
    let scale = fit_scale(scale, width_at(scale), width as f32);

    let (_, metrics) = fonts.font(W::Medium, chrome_px(scale)).metrics();
    let line_h = metrics.descent - metrics.ascent + metrics.leading;
    let widest = widest_at(scale);
    let (pad_x, pad_y) = (base::OSD_PAD_X * scale, base::OSD_PAD_Y * scale);
    let (w, h) = (
        widest + 2.0 * pad_x,
        line_h * lines.len() as f32 + 2.0 * pad_y,
    );
    let margin = base::OSD_MARGIN * scale;
    let x = if corner.right() {
        width as f32 - w - margin
    } else {
        margin
    };
    let y = if corner.bottom() {
        height as f32 - h - margin
    } else {
        margin
    };
    let panel = Rect::from_xywh(x, y, w, h);
    let radius = base::OSD_RADIUS * scale;
    canvas.draw_rrect(
        RRect::new_rect_xy(panel, radius, radius),
        &fill(Color4f::new(0.0, 0.0, 0.0, 0.62)),
    );
    for (i, line) in lines.iter().enumerate() {
        fonts.draw(
            canvas,
            &line.text,
            f64::from(x + pad_x),
            f64::from(y + pad_y - metrics.ascent + line_h * i as f32),
            W::Medium,
            chrome_px(scale),
            role_color(line.role),
        );
    }
    panel
}

/// Headline bright, breakdowns softer, asides dimmer, warnings in status red.
fn role_color(role: Role) -> Color4f {
    match role {
        Role::Primary => Color4f::new(1.0, 1.0, 1.0, 0.92),
        Role::Detail => Color4f::new(1.0, 1.0, 1.0, 0.78),
        Role::Muted => Color4f::new(1.0, 1.0, 1.0, 0.6),
        Role::Warn => crate::theme::ERROR,
    }
}

/// Where a standing chip-sized `pill` stands in a top corner: `at` is the window width, the
/// pill's top and whether it sits top-left. Drawn from state, not from the stats text, so it
/// survives stats Off. Words, not a mute glyph Geist lacks.
fn pill_rect(fonts: &Fonts, pill: &Pill, (width, top, left): (u32, f32, bool), scale: f32) -> Rect {
    // Short; it fits any stream window, so take the display scale as-is.
    let k = f64::from(scale);
    let (w, h) = (pill.measure(fonts, k) as f32, pill.height(k) as f32);
    let margin = base::OSD_MARGIN * scale;
    let x = if left {
        margin
    } else {
        width as f32 - w - margin
    };
    Rect::from_xywh(x, top, w, h)
}

/// Capture hint, access toast or exit hint: a pill centred near the bottom, at `ui`'s
/// opacity. `scale` is the display UI scale. Returns the pill's [`reach`].
pub(crate) fn draw_hint_pill(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    text: &str,
    (width, height): (u32, u32),
    scale: f32,
) -> IRect {
    // Capture hint already fills most of a 1280 px window at 100 %; fit to the
    // window (4 % gutter) so 2× scale does not overrun both edges.
    let pill = Pill::new(Size::Chip, Look::Video, text);
    let pill_w = |s: f32| pill.measure(fonts, f64::from(s)) as f32;
    let scale = fit_scale(scale, pill_w(scale), width as f32 * 0.96);
    let k = f64::from(scale);
    let (w, h) = (pill_w(scale), pill.height(k) as f32);
    let x = (width as f32 - w) / 2.0;
    let y = height as f32 - h - base::PILL_BOTTOM * scale;
    let r = Rect::from_xywh(x, y, w, h);
    pill.paint(canvas, ui, fonts, r, k);
    reach(r)
}

/// A side's last controller left: the part dims under a card that says so, and how another
/// player comes.
fn draw_lost(canvas: &Canvas, ui: &Frame, fonts: &Fonts, (width, height): (u32, u32), scale: f32) {
    use pf_l10n::console as c;
    let n = Notice {
        lead: notice::Lead::None,
        title: c::console_side_no_controller_title(),
        line: c::console_side_no_controller_body(),
        buttons: &[],
    };
    let area = Rect::from_wh(width as f32, height as f32);
    notice::draw_card(canvas, ui, fonts, &n, area, f64::from(scale));
}

/// Mid-stream resize cover: full-screen scrim + spinner + "Resizing…". The overlay
/// cannot sample the video to blur it, so a dark scrim covers the stretched
/// in-between frame instead. Over the video its ink is white, whatever the console's palette.
pub(crate) fn draw_resize_scrim(
    canvas: &Canvas,
    fonts: &Fonts,
    width: u32,
    height: u32,
    phase: f64,
    scale: f32,
) {
    let (wf, hf) = (width as f32, height as f32);
    canvas.draw_rect(
        Rect::from_wh(wf, hf),
        &fill(Color4f::new(0.0, 0.0, 0.0, 0.55)),
    );
    let (cx, cy) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
    let r = (f64::from(width.min(height)) * 0.045).clamp(16.0, 44.0);
    spinner(canvas, &Frame::default(), cx, cy - r, r, phase);
    let (_, metrics) = fonts.font(W::Medium, chrome_px(scale)).metrics();
    let label = pf_l10n::client::notice_resizing();
    let tw = chrome_w(fonts, label, scale);
    fonts.draw(
        canvas,
        label,
        f64::from((wf - tw) / 2.0),
        cy + r * 0.9 - f64::from(metrics.ascent),
        W::Medium,
        chrome_px(scale),
        Color4f::new(1.0, 1.0, 1.0, 0.9),
    );
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::theme::{test_fonts, TEST_FALLBACK};
    use punktfunk_core::hud::{format, Extra, Hdr, StatsSnapshot, StatsVerbosity, Summary};
    use skia_safe::{AlphaType, ColorType, ImageInfo};

    /// A wide window, and a narrow one where the panel and the hint fit by shrinking.
    const SIZES: [(u32, u32); 2] = [(1280, 720), (480, 270)];
    /// Display scale and stats size: the smallest offered, plain, and a 200 % panel.
    const SCALES: [(f32, f32); 3] = [(0.5, 0.75), (1.0, 1.0), (2.0, 1.5)];

    fn sum(p50_us: u32, p95_us: u32) -> Summary {
        Summary {
            n: 120,
            mean_us: p50_us,
            min_us: p50_us,
            max_us: p95_us,
            p50_us,
            p95_us,
            p99_us: p95_us,
        }
    }

    /// A desktop window with loss, every stage measured, and an extra line of accents,
    /// descenders and a fallback face's glyph.
    fn snapshot() -> StatsSnapshot {
        StatsSnapshot {
            window_ms: 1000,
            width: 3840,
            height: 2160,
            refresh_hz: 120,
            codec: "HEVC".into(),
            bit_depth: 10,
            hdr: Hdr::ToneMapped,
            decoder: "native-vulkan".into(),
            received: 120,
            bytes: 9_037_500,
            decoded: Some(120),
            presented: Some(119),
            e2e: sum(6400, 9100),
            e2e_decoded: sum(4000, 6000),
            host_net: sum(2100, 3000),
            host: sum(1200, 1800),
            net: sum(900, 1200),
            decode: sum(1800, 2500),
            display: sum(1100, 1500),
            pace: sum(300, 900),
            latch: sum(700, 1400),
            host_queue: sum(300, 400),
            host_encode: sum(500, 700),
            host_xfer: sum(100, 200),
            host_pace: sum(300, 400),
            moonlight: punktfunk_core::hud::MoonlightStats {
                host: sum(900, 1400),
                decode: sum(600, 900),
                queue: sum(1200, 1500),
                render: sum(300, 500),
            },
            on_glass: true,
            lost: 3,
            rtt_us: Some(2400),
            extras: vec![Extra::detail("Ǻccéntéd ŶÿĴ ǅ gjpqy \u{e58a}")],
            ..StatsSnapshot::default()
        }
    }

    /// Draws `hud` on an F16 canvas, as over a 10-bit swapchain. Fails on a pixel with any
    /// alpha outside every returned rect, and on a rect whose on-canvas part is more than
    /// 3 px wider than the ink in it.
    fn assert_covered(fonts: &Fonts, hud: &Hud, (w, h): (u32, u32), scale: f32, what: &str) {
        let (wi, hi) = (w as i32, h as i32);
        let f16 = ImageInfo::new((wi, hi), ColorType::RGBAF16, AlphaType::Premul, None);
        let mut surface = skia_safe::surfaces::raster(&f16, None, None).unwrap();
        surface.canvas().clear(Color4f::new(0.0, 0.0, 0.0, 0.0));
        let rects = draw_hud(
            surface.canvas(),
            &Frame::default(),
            fonts,
            hud,
            (w, h),
            scale,
        );
        let f32_info = ImageInfo::new((wi, hi), ColorType::RGBAF32, AlphaType::Premul, None);
        let row = w as usize * 16;
        let mut px = vec![0u8; row * h as usize];
        assert!(surface.read_pixels(&f32_info, &mut px, row, (0, 0)));
        let inside =
            |r: &IRect, x: i32, y: i32| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        let mut ink: Vec<Option<IRect>> = vec![None; rects.len()];
        for (i, texel) in px.chunks_exact(16).enumerate() {
            let alpha = f32::from_ne_bytes(texel[12..16].try_into().unwrap());
            if alpha <= 0.0 {
                continue;
            }
            let (x, y) = ((i % w as usize) as i32, (i / w as usize) as i32);
            let at = IRect::new(x, y, x + 1, y + 1);
            let mut hit = false;
            for (r, ink) in rects.iter().zip(&mut ink) {
                if inside(r, x, y) {
                    hit = true;
                    *ink = Some(ink.map_or(at, |b| IRect::join(&b, &at)));
                }
            }
            assert!(hit, "{what}: ink at ({x}, {y}) outside {rects:?}");
        }
        for (r, ink) in rects.iter().zip(ink) {
            // A pill wider than a narrow window runs off it; the presenter clamps the same. A
            // pill cut by the window's foot shows only its rounded top, so only the top counts.
            let cut = r.bottom > hi;
            let r = IRect::intersect(r, &IRect::from_wh(wi, hi)).expect("on the canvas");
            let ink = ink.unwrap_or_else(|| panic!("{what}: {r:?} holds no ink"));
            let slack = ink.with_outset((3, 3));
            assert!(
                (cut || r.left >= slack.left && r.right <= slack.right)
                    && r.top >= slack.top
                    && r.bottom <= slack.bottom,
                "{what}: {r:?} is wider than its ink {ink:?}"
            );
        }
    }

    /// Every stats tier in every corner, at every size and scale, in the pseudo-language.
    #[test]
    fn the_stats_panel_reports_every_pixel_it_draws() {
        let fonts = test_fonts(&[TEST_FALLBACK]);
        pf_l10n::with_language("en-XA", || {
            let snap = snapshot();
            let tiers = [
                (StatsVerbosity::Compact, false),
                (StatsVerbosity::Normal, false),
                (StatsVerbosity::Detailed, true),
            ];
            for (tier, advanced) in tiers {
                let lines = format(&snap, tier, advanced);
                for corner in HudCorner::ALL {
                    for size in SIZES {
                        for (scale, stats_scale) in SCALES {
                            let hud = Hud {
                                stats: Some(&lines),
                                stats_corner: corner,
                                stats_scale,
                                mic_notice: None,
                                audio_mute: "",
                                access: None,
                                pill: None,
                                held: &[],
                                tags: &[],
                                tags_alpha: 1.0,
                                pad: GamepadPref::Auto,
                                lost: false,
                            };
                            let what = format!("{tier:?} {corner:?} {size:?} ×{scale}");
                            assert_covered(&fonts, &hud, size, scale, &what);
                        }
                    }
                }
            }
        });
    }

    /// The pills alone, with a dot and without, with held places, and beside a panel that
    /// pushes them left or shares the bottom edge with the hint.
    #[test]
    fn the_pills_report_every_pixel_they_draw() {
        let fonts = test_fonts(&[TEST_FALLBACK]);
        pf_l10n::with_language("en-XA", || {
            use pf_l10n::client as c;
            let lines = format(&snapshot(), StatsVerbosity::Normal, false);
            let leave = c::notice_exit_keys("Ctrl+Alt+Shift+Q");
            let hint = format!("{} · {leave}", c::notice_capture_click());
            let panels = [
                None,
                Some(HudCorner::TopRight),
                Some(HudCorner::BottomRight),
            ];
            for (muted, panel) in [(true, panels[0]), (false, panels[1]), (true, panels[2])] {
                for size in SIZES {
                    for (scale, _) in SCALES {
                        let hud = Hud {
                            stats: panel.map(|_| lines.as_slice()),
                            stats_corner: panel.unwrap_or(HudCorner::TopLeft),
                            stats_scale: 1.0,
                            mic_notice: Some(muted),
                            audio_mute: c::notice_audio_muted_host_and_device(),
                            access: Some(c::grant_ends_soon()),
                            pill: Some(&hint),
                            // Five rows at 200 % run past a 270 px window's foot.
                            held: if size == SIZES[0] {
                                &[(2, 272), (3, 9)]
                            } else {
                                &[]
                            },
                            tags: if size == SIZES[0] { &[1, 3] } else { &[] },
                            tags_alpha: 1.0,
                            pad: GamepadPref::Auto,
                            lost: false,
                        };
                        let what = format!("pills {muted} {panel:?} {size:?} ×{scale}");
                        assert_covered(&fonts, &hud, size, scale, &what);
                    }
                }
            }
        });
    }

    /// Both ways of drawing the HUD, over one sequence of frames.
    pub(crate) struct Both {
        pub(crate) view: HudView,
        pub(crate) frames: usize,
        pub(crate) rects: usize,
        /// Rectangles that differ, and the most a channel does, of 1.
        pub(crate) moved: Vec<String>,
        pub(crate) off: Vec<(f32, usize, String)>,
        /// The rasters that differ with every size a whole multiple of its design units: at
        /// 50, 100 or 200 % with nothing shrunk to fit.
        pub(crate) plain: usize,
    }

    impl Both {
        pub(crate) fn new() -> Both {
            Both {
                view: HudView::new(),
                frames: 0,
                rects: 0,
                moved: Vec::new(),
                off: Vec::new(),
                plain: 0,
            }
        }

        /// Draws `hud` over `part` of a `window`, on an F16 surface each.
        pub(crate) fn compare(
            &mut self,
            fonts: &Fonts,
            hud: &Hud,
            window: (u32, u32),
            part: IRect,
            scale: f32,
            what: &str,
        ) {
            let ui = Frame::default();
            let size = (part.width() as u32, part.height() as u32);
            let wh = (window.0 as i32, window.1 as i32);
            let info = |t| ImageInfo::new(wh, t, AlphaType::Premul, None);
            let row = window.0 as usize * 16;
            let draw = |paint: &mut dyn FnMut(&Canvas)| {
                let f16 = info(ColorType::RGBAF16);
                let mut surface = skia_safe::surfaces::raster(&f16, None, None).unwrap();
                let canvas = surface.canvas();
                canvas.clip_rect(Rect::from_irect(part), None, false);
                canvas.translate((part.left as f32, part.top as f32));
                paint(canvas);
                let mut px = vec![0u8; row * window.1 as usize];
                let f32s = info(ColorType::RGBAF32);
                assert!(surface.read_pixels(&f32s, &mut px, row, (0, 0)));
                px
            };
            let mut before = Vec::new();
            let old = draw(&mut |canvas| before = draw_hud(canvas, &ui, fonts, hud, size, scale));
            let new = draw(&mut |canvas| {
                self.view.show(&ui, fonts, hud, size, scale);
                self.view.draw(canvas, &ui, fonts);
            });
            for r in &mut before {
                r.offset((part.left, part.top));
            }
            // The loss card fills the part and is cut there. The tree names 2 px more, as for
            // every node.
            if hud.lost {
                before[0] = before[0].with_outset((2, 2));
            }
            self.frames += 1;
            self.rects += before.len();
            assert_eq!(before.len(), self.view.painted().len(), "{what}");
            for (a, b) in before.iter().zip(self.view.painted()) {
                if a != b {
                    let edges = [
                        (a.left, b.left),
                        (a.top, b.top),
                        (a.right, b.right),
                        (a.bottom, b.bottom),
                    ];
                    let near = edges.iter().all(|(a, b)| (a - b).abs() <= 1);
                    assert!(near, "{what}: {a:?} {b:?}");
                    self.moved.push(format!("{what}: {a:?} {b:?}"));
                }
            }
            let mut off = (0.0f32, 0);
            for (a, b) in old.chunks_exact(4).zip(new.chunks_exact(4)) {
                if a != b {
                    let [a, b] = [a, b].map(|v| f32::from_ne_bytes(v.try_into().unwrap()));
                    off = (off.0.max((a - b).abs()), off.1 + 1);
                }
            }
            // A glyph a subpixel step over changes a channel by up to 0.36, a whole pixel by 0.92.
            assert!(off.0 < 0.4, "{what}: off by {}", off.0);
            if off.1 > 0 {
                self.off.push((off.0, off.1, what.to_owned()));
                let shown = self.view.shown.as_ref().expect("shown");
                let fits = |p: &Panel| p.size == shown.stats_scale;
                let whole = shown.pill_size == 1.0 && shown.panel.as_ref().is_none_or(fits);
                self.plain += usize::from(whole && [0.5, 1.0, 2.0].contains(&scale));
            }
        }

        pub(crate) fn report(&self, name: &str) {
            println!(
                "{name}: {} frames, {} rectangles; {} rectangles moved, {} rasters differ, {} plain",
                self.frames,
                self.rects,
                self.moved.len(),
                self.off.len(),
                self.plain
            );
            for m in self.moved.iter().take(12) {
                println!("  moved {m}");
            }
            let mut off = self.off.clone();
            off.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (most, n, what) in off.iter().take(12) {
                println!("  off by {most:.6} in {n} channels: {what}");
            }
        }
    }

    /// Every stats tier, corner, size and scale, bare and with every pill.
    #[test]
    fn both_ways_draw_the_same_hud() {
        let fonts = test_fonts(&[TEST_FALLBACK]);
        let mut both = Both::new();
        for language in ["en", "en-XA"] {
            pf_l10n::with_language(language, || {
                use pf_l10n::client as c;
                let leave = c::notice_exit_keys("Ctrl+Alt+Shift+Q");
                let hint = format!("{} · {leave}", c::notice_capture_click());
                let tiers = [
                    (StatsVerbosity::Compact, false),
                    (StatsVerbosity::Normal, false),
                    (StatsVerbosity::Detailed, true),
                ];
                let panels =
                    tiers.map(|(tier, advanced)| Some(format(&snapshot(), tier, advanced)));
                let sizes = [SIZES[0], SIZES[1], (534, 450), (640, 400), (1920, 1080)];
                for lines in panels.iter().chain([&None]) {
                    for corner in HudCorner::ALL {
                        for (w, h) in sizes {
                            for (scale, stats_scale) in SCALES.into_iter().chain([(1.35, 0.8)]) {
                                for pills in [0, 1, 2] {
                                    let hud = Hud {
                                        stats: lines.as_deref(),
                                        stats_corner: corner,
                                        stats_scale,
                                        mic_notice: [None, Some(true), Some(false)][pills],
                                        audio_mute: [
                                            "",
                                            c::notice_audio_muted_host_and_device(),
                                            "",
                                        ][pills],
                                        access: [None, Some(c::grant_ends_soon()), None][pills],
                                        pill: [None, Some(hint.as_str()), Some("Toast")][pills],
                                        held: [&[][..], &[(2, 272), (3, 9)], &[(4, 61)]][pills],
                                        tags: [&[][..], &[1, 3], &[1]][pills],
                                        tags_alpha: [1.0, 1.0, 0.5][pills],
                                        pad: GamepadPref::Auto,
                                        lost: false,
                                    };
                                    let n = lines.as_ref().map_or(0, Vec::len);
                                    let what = format!(
                                        "{language} {n} lines {corner:?} {w}x{h} x{scale} x{stats_scale} pills {pills}"
                                    );
                                    let part = IRect::from_wh(w as i32, h as i32);
                                    both.compare(&fonts, &hud, (w, h), part, scale, &what);
                                }
                            }
                        }
                    }
                }
            });
        }
        both.report("sweep");
    }

    /// No pill lies over the stats panel: in every top corner, at every stats tier, size and
    /// scale, a corner whose column doesn't fit beside the panel starts it under the panel's
    /// foot, with one gap through the column.
    #[test]
    fn no_pill_lies_over_the_stats_panel() {
        let fonts = test_fonts(&[TEST_FALLBACK]);
        pf_l10n::with_language("en-XA", || {
            use pf_l10n::client as c;
            let tiers = [
                (StatsVerbosity::Compact, false),
                (StatsVerbosity::Normal, false),
                (StatsVerbosity::Detailed, true),
            ];
            let sizes = [SIZES[0], SIZES[1], (534, 450), (640, 400)];
            for (tier, advanced) in tiers {
                let lines = format(&snapshot(), tier, advanced);
                for corner in [HudCorner::TopLeft, HudCorner::TopRight] {
                    for size in sizes {
                        for (scale, stats_scale) in SCALES {
                            let hud = Hud {
                                stats: Some(&lines),
                                stats_corner: corner,
                                stats_scale,
                                mic_notice: Some(true),
                                audio_mute: c::notice_audio_muted_host_and_device(),
                                access: Some(c::grant_ends_soon()),
                                pill: None,
                                held: &[(2, 272)],
                                tags: &[1, 3],
                                tags_alpha: 1.0,
                                pad: GamepadPref::Auto,
                                lost: false,
                            };
                            let mut surface = skia_safe::surfaces::raster_n32_premul((
                                size.0 as i32,
                                size.1 as i32,
                            ))
                            .unwrap();
                            let rects = draw_hud(
                                surface.canvas(),
                                &Frame::default(),
                                &fonts,
                                &hud,
                                size,
                                scale,
                            );
                            // A reach is its shape plus up to 3 px.
                            let panel = rects[0].with_inset((3, 3));
                            let what = format!("{tier:?} {corner:?} {size:?} ×{scale}");
                            for pill in &rects[1..] {
                                assert!(
                                    !IRect::intersects(&panel, pill),
                                    "{what}: {pill:?} over {panel:?}"
                                );
                            }
                            // One gap through each corner's column, give or take a pixel. A
                            // top-left pill starts at the margin; a top-right one may overrun.
                            let at_margin = (base::OSD_MARGIN * scale).floor() as i32 - 2;
                            for left in [true, false] {
                                let col: Vec<&IRect> = (rects[1..].iter())
                                    .filter(|r| (r.left == at_margin) == left)
                                    .collect();
                                let gaps: Vec<i32> =
                                    col.windows(2).map(|w| w[1].top - w[0].bottom).collect();
                                let (lo, hi) = (gaps.iter().min(), gaps.iter().max());
                                assert!(
                                    lo.zip(hi).is_none_or(|(lo, hi)| hi - lo <= 1),
                                    "{what}: gaps {gaps:?} in {col:?}"
                                );
                            }
                        }
                    }
                }
            }
        });
    }

    /// A held place stacks under the players' chip in the chip's corner, one row each, with the
    /// place's tag and its time left; the mute stays in its own corner. With the stats panel
    /// top right, the mute stacks under the held places. Nothing held draws nothing.
    #[test]
    fn a_held_place_stacks_under_the_chip() {
        let fonts = test_fonts(&[TEST_FALLBACK]);
        let lines = format(&snapshot(), StatsVerbosity::Compact, false);
        let draw = |held: &[(u8, u32)], stats: Option<&[HudLine]>| {
            let hud = Hud {
                stats,
                stats_corner: HudCorner::TopRight,
                stats_scale: 1.0,
                mic_notice: Some(true),
                audio_mute: "",
                access: None,
                pill: None,
                held,
                tags: &[1],
                tags_alpha: 1.0,
                pad: GamepadPref::Auto,
                lost: false,
            };
            let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 720)).unwrap();
            draw_hud(
                surface.canvas(),
                &Frame::default(),
                &fonts,
                &hud,
                (1280, 720),
                1.0,
            )
        };
        assert_eq!(draw(&[], None).len(), 2);
        // The chip, two held places, the mute.
        let rects = draw(&[(2, 272), (3, 9)], None);
        assert_eq!(rects.len(), 4);
        let (chip, held, mute) = (rects[0], &rects[1..3], rects[3]);
        let pitch = held[0].top - chip.top;
        assert!(pitch > 0 && held[1].top - held[0].top == pitch, "{rects:?}");
        assert!(
            held.iter().all(|r| r.left == chip.left),
            "in the chip's corner"
        );
        assert!(
            mute.top == chip.top && mute.left > held[0].right,
            "the mute keeps its corner: {rects:?}"
        );
        // The panel holds the top right: the mute comes after the held places, top left.
        let rects = draw(&[(2, 272)], Some(&lines));
        let (chip, held, mute) = (rects[1], rects[2], rects[3]);
        assert!(
            chip.left == held.left && held.left == mute.left,
            "{rects:?}"
        );
        assert!(chip.top < held.top && held.top < mute.top, "{rects:?}");
    }

    /// A side's sizes, px, and the chrome's scale there: a half, a stacked half, and a quarter of
    /// a 1080p window at the side floor.
    const SIDES: [(u32, u32, f32); 3] = [(710, 800, 1.0), (1066, 600, 1.0), (960, 540, 0.9)];

    /// Everything a side's stream draws, drawn without the part's clip, stays inside the part:
    /// the resize scrim, the loss card, the stats panel, every pill, the players' chip, and the
    /// ring opened at the part's centre with its sheet up.
    #[test]
    fn a_sides_chrome_stays_inside_its_part() {
        use crate::ring::Ring;
        use pf_client_core::menu_nav::MenuEvent;
        use pf_client_core::ring::{RingFacts, RingInput};
        let fonts = test_fonts(&[TEST_FALLBACK]);
        pf_l10n::with_language("en-XA", || {
            use pf_l10n::client as c;
            let lines = format(&snapshot(), StatsVerbosity::Normal, false);
            let hint = format!(
                "{} · {}",
                c::notice_capture_click(),
                c::notice_exit_keys("F12")
            );
            let facts = RingFacts {
                mode: (1920, 1080, 60),
                native_mode: (1920, 1080, 60),
                mic_available: true,
                ..RingFacts::default()
            };
            for (w, h, scale) in SIDES {
                // The ring settles off the canvas first: each of its frames draws over the last.
                let mut ring = Ring::new();
                ring.set_facts(&facts);
                let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
                ring.input(RingInput::Toggle { x: cx, y: cy });
                ring.menu(MenuEvent::Confirm);
                let mut scratch = skia_safe::surfaces::raster_n32_premul((8, 8)).unwrap();
                for _ in 0..90 {
                    let ui = Frame::default();
                    ring.render(scratch.canvas(), &ui, w, h, scale, &fonts, 1.0 / 60.0);
                }
                let m = 64;
                let (sw, sh) = (w as i32 + 2 * m, h as i32 + 2 * m);
                let info = ImageInfo::new((sw, sh), ColorType::RGBAF32, AlphaType::Premul, None);
                let mut surface = skia_safe::surfaces::raster(&info, None, None).unwrap();
                let canvas = surface.canvas();
                canvas.clear(Color4f::new(0.0, 0.0, 0.0, 0.0));
                canvas.translate((m as f32, m as f32));
                draw_resize_scrim(canvas, &fonts, w, h, 0.4, scale);
                let hud = Hud {
                    stats: Some(&lines),
                    stats_corner: HudCorner::TopRight,
                    stats_scale: 1.0,
                    mic_notice: Some(true),
                    audio_mute: c::notice_audio_muted_host_and_device(),
                    access: Some(c::grant_ends_soon()),
                    pill: Some(&hint),
                    held: &[(2, 272)],
                    tags: &[1, 3, 4],
                    tags_alpha: 1.0,
                    pad: GamepadPref::Auto,
                    lost: true,
                };
                draw_hud(canvas, &Frame::default(), &fonts, &hud, (w, h), scale);
                let ui = Frame::default();
                ring.render(canvas, &ui, w, h, scale, &fonts, 1.0 / 60.0);
                let row = sw as usize * 16;
                let mut px = vec![0u8; row * sh as usize];
                assert!(surface.read_pixels(&info, &mut px, row, (0, 0)));
                // Past the part only the sheet's shadow reaches, a fringe the part's clip cuts.
                let part = IRect::from_xywh(m, m, w as i32, h as i32);
                for (i, texel) in px.chunks_exact(16).enumerate() {
                    let alpha = f32::from_ne_bytes(texel[12..16].try_into().unwrap());
                    let (x, y) = ((i % sw as usize) as i32, (i / sw as usize) as i32);
                    let inside = x >= m && x < m + w as i32 && y >= m && y < m + h as i32;
                    assert!(
                        alpha < 0.1 || inside,
                        "{w}×{h} ×{scale}: ink at ({x}, {y}) outside the part {part:?}"
                    );
                }
            }
        });
    }

    /// The resize spinner reads light over the scrim: it takes no palette, a pale one
    /// included.
    #[test]
    fn the_resize_spinner_reads_light() {
        let fonts = test_fonts(&[]);
        let (w, h) = (1280, 800);
        let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
        surface.canvas().clear(Color4f::new(0.0, 0.0, 0.0, 1.0));
        draw_resize_scrim(surface.canvas(), &fonts, 1280, 800, 0.4, 1.0);
        // The spinner's box: radius 36 at this size, centred one radius above the middle.
        let info = ImageInfo::new_n32_premul((w, h), None);
        let mut px = vec![0u8; (w * h * 4) as usize];
        assert!(surface.read_pixels(&info, &mut px, (w * 4) as usize, (0, 0)));
        let row = |y: i32| &px[((y * w + 604) * 4) as usize..((y * w + 676) * 4) as usize];
        let colour = |y| row(y).chunks_exact(4).flat_map(|p| p[..3].iter().copied());
        let ink = (328..400).flat_map(colour).max().unwrap_or(0);
        assert!(ink > 160, "the spinner's brightest channel is {ink}");
    }

    /// A stand-in for the picture: pale on the left, dark on the right, so chrome reads over
    /// both.
    fn video(canvas: &Canvas, (w, h): (u32, u32)) {
        let half = w as f32 / 2.0;
        let pale = Color4f::new(0.78, 0.8, 0.82, 1.0);
        let dark = Color4f::new(0.16, 0.18, 0.22, 1.0);
        canvas.draw_rect(Rect::from_xywh(0.0, 0.0, half, h as f32), &fill(pale));
        canvas.draw_rect(Rect::from_xywh(half, 0.0, half, h as f32), &fill(dark));
    }

    /// The console's frame in a palette: the chrome over the stream draws in the look the
    /// console last drew.
    fn look(id: &str) -> Frame {
        Frame::new(
            crate::theme::Ink::of(crate::palette::palette(id)),
            false,
            false,
            0.0,
        )
    }

    /// What the stream draws over the picture, one frame each, at the dump's size and scale:
    /// the HUD, the exit hint, the resize notice, the ring with its label (opened at the centre
    /// and at the foot) and its sheet, at half the scale too, as on a large display at 100 %.
    /// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_stream`.
    #[test]
    #[ignore]
    fn dump_stream() {
        scenes(&crate::dump::Dump::from_env((1280, 800)));
    }

    /// Every frame of [`dump_stream`], drawn by `d`.
    pub(crate) fn scenes(d: &crate::dump::Dump) {
        use crate::ring::Ring;
        use pf_client_core::menu_nav::MenuEvent;
        use pf_client_core::ring::{RingFacts, RingInput};
        use pf_l10n::client as c;
        let fonts = test_fonts(&[TEST_FALLBACK]);
        let size = (d.w as u32, d.h as u32);
        let (w, h) = (size.0 as f32, size.1 as f32);
        let scale = d.k() as f32;
        let mut surface = d.surface();

        let lines = format(&snapshot(), StatsVerbosity::Normal, false);
        let leave = c::notice_exit_keys("Ctrl+Alt+Shift+Q");
        let hint = format!("{} · {leave}", c::notice_capture_click());
        let hud = Hud {
            stats: Some(&lines),
            stats_corner: HudCorner::TopRight,
            stats_scale: 1.0,
            mic_notice: Some(true),
            audio_mute: c::notice_audio_muted_host_and_device(),
            access: Some(c::grant_ends_soon()),
            pill: Some(&hint),
            held: &[(2, 272)],
            tags: &[],
            tags_alpha: 1.0,
            pad: GamepadPref::Auto,
            lost: false,
        };
        video(surface.canvas(), size);
        draw_hud(
            surface.canvas(),
            &Frame::default(),
            &fonts,
            &hud,
            size,
            scale,
        );
        d.save(&mut surface, "stream-pills");
        // One held place alone: Player 2's tag and the 4:32 its number still waits.
        let held = Hud {
            stats: None,
            stats_corner: HudCorner::TopRight,
            stats_scale: 1.0,
            mic_notice: None,
            audio_mute: "",
            access: None,
            pill: None,
            held: &[(2, 272)],
            tags: &[],
            tags_alpha: 1.0,
            pad: GamepadPref::Auto,
            lost: false,
        };
        video(surface.canvas(), size);
        draw_hud(
            surface.canvas(),
            &Frame::default(),
            &fonts,
            &held,
            size,
            scale,
        );
        d.save(&mut surface, "pn-stream-held");
        for (name, alpha) in [("stream-exit-hint", 1.0), ("stream-exit-hint-fading", 0.5)] {
            video(surface.canvas(), size);
            let ui = Frame::default().dim(alpha);
            draw_hint_pill(surface.canvas(), &ui, &fonts, &leave, size, scale);
            d.save(&mut surface, name);
        }
        video(surface.canvas(), size);
        draw_resize_scrim(surface.canvas(), &fonts, size.0, size.1, 0.4, scale);
        d.save(&mut surface, "stream-resize");

        let facts = RingFacts {
            mode: (1920, 1080, 60),
            native_mode: (1920, 1080, 60),
            mic_available: true,
            ..RingFacts::default()
        };
        let rings = [
            ("ring-label", (0.5, 0.5), false, "violet", scale),
            ("ring-bottom", (0.5, 1.0), false, "violet", scale),
            ("ring-sheet-violet", (0.5, 0.4), true, "violet", scale),
            ("ring-sheet-paper", (0.5, 0.4), true, "paper", scale),
            (
                "ring-sheet-half-scale",
                (0.5, 0.4),
                true,
                "violet",
                scale / 2.0,
            ),
        ];
        for (name, (x, y), sheet, palette, s) in rings {
            let ui = look(palette);
            let mut ring = Ring::new();
            ring.set_facts(&facts);
            ring.input(RingInput::Toggle { x: x * w, y: y * h });
            if sheet {
                ring.menu(MenuEvent::Confirm); // the lit centre opens the sheet
            }
            for _ in 0..90 {
                video(surface.canvas(), size);
                ring.render(surface.canvas(), &ui, size.0, size.1, s, &fonts, 1.0 / 60.0);
            }
            d.save(&mut surface, name);
        }
    }
}
