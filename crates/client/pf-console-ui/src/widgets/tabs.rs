//! The section tab strip, the tab's label, and the console's button: a control pill.

use super::{Look, Pill, Size};
use crate::el::{Axis, El, Id, Tree};
use crate::pointer::Pointer;
use crate::theme::{Fonts, Frame, Tone, Type, W};
use skia_safe::{Canvas, Rect};

/// Strip band height, including air under the pills before the first row.
pub const TAB_STRIP_H: f64 = 46.0;

/// Pill row inside the band: top 2, height 30; the rest of the band is air below.
pub const TAB_PILL_TOP: f64 = 2.0;
pub const TAB_PILL_H: f64 = 30.0;

/// Horizontal section switcher, drawn as the console's tabs: bold text, the current one
/// in full ink, the plate behind it while the strip has focus. Presentational: the screen
/// owns selection and the shoulders.
pub struct TabStrip {
    /// The tabs as focus targets, so the plate travels between them. Boxed: a strip sits
    /// inside screens that are variants of one enum.
    tree: Box<Tree>,
    /// Last-drawn tab rects, device px — the pointer hit-tests what was drawn.
    pills: Vec<Rect>,
}

/// A section tab's label.
pub(crate) const TAB: Type = Type {
    size: 16.0,
    weight: W::Bold,
};
pub(crate) const PILL_PAD_X: f64 = 10.0;
pub(crate) const PILL_GAP: f64 = 4.0;
/// The focus plate's corner behind a tab, dp.
pub(crate) const PILL_CORNER: f64 = 10.0;
/// The least share of the space between two labels that a strip which does not fit keeps: the gap
/// of a mark and its words.
pub(crate) const TAB_LEAST: f64 = crate::theme::space::MARK_GAP / (2.0 * PILL_PAD_X + PILL_GAP);
/// The strip's viewport reaches this far above and below its band, dp: past the focus
/// plate's outset and shadow, so the viewport cuts neither.
const TAB_AIR: f64 = 80.0;

/// A button's height, design units: a control pill's.
pub(crate) const BUTTON_H: f64 = Size::Control.h();

/// The console's button: a control pill in the flow with its label. The plate behind it is focus.
pub(crate) fn button(canvas: &Canvas, ui: &Frame, fonts: &Fonts, label: &str, r: Rect, k: f64) {
    Pill::new(Size::Control, Look::Quiet, label).paint(canvas, ui, fonts, r, k);
}

/// A button's width for `label`, device px.
pub(crate) fn button_w(fonts: &Fonts, label: &str, k: f64) -> f64 {
    Pill::new(Size::Control, Look::Quiet, label).measure(fonts, k)
}

/// A tab's label, Bold at `size` px, centred in `r`. Every row of tabs in the console draws
/// with it.
pub(crate) fn text_tab(
    canvas: &Canvas,
    fonts: &Fonts,
    label: &str,
    r: Rect,
    size: f64,
    ink: skia_safe::Color4f,
) {
    let (cx, cy) = (f64::from(r.center_x()), f64::from(r.center_y()));
    let bold = Type { size, ..TAB };
    fonts.at(bold, 1.0).mid_centered(canvas, label, cx, cy, ink);
}

/// Each pill's width and the run's total, device px, with `air` of the pads and gaps, 0–1.
/// Shared with [`TabStrip::width`], so a caller that trailing-aligns the run measures the edge
/// `render` draws.
fn pill_widths(labels: &[&str], fonts: &Fonts, k: f64, air: f64) -> (Vec<f64>, f64) {
    let tab = fonts.at(TAB, k);
    let widths: Vec<f64> = labels
        .iter()
        .map(|l| f64::from(tab.measure(l)) + 2.0 * PILL_PAD_X * k * air)
        .collect();
    let gaps = PILL_GAP * k * air * (labels.len().saturating_sub(1)) as f64;
    let total = widths.iter().sum::<f64>() + gaps;
    (widths, total)
}

fn tab_id(i: usize) -> Id {
    Id::new("tab-strip", i)
}

/// The strip's sideways scroll.
fn strip_id() -> Id {
    Id::new("tab-strip-row", 0)
}

impl Default for TabStrip {
    fn default() -> Self {
        Self::new()
    }
}

impl TabStrip {
    /// Drawn width of this pill run, for a caller placing it on a trailing edge.
    pub fn width(labels: &[&str], fonts: &Fonts, k: f64) -> f64 {
        pill_widths(labels, fonts, k, 1.0).1
    }

    pub fn new() -> TabStrip {
        TabStrip {
            tree: Box::new(Tree::new()),
            pills: Vec::new(),
        }
    }

    /// Last-drawn pill rect; tests assert what a press can reach.
    #[cfg(test)]
    pub fn pill(&self, i: usize) -> Option<Rect> {
        self.pills.get(i).copied()
    }

    /// OK went down on the focused tab: its plate dips.
    pub fn press(&mut self) {
        self.tree.press();
    }

    /// Tab a press landed on. Hit box is the full strip height: pills are too
    /// small for a tap that misses the text.
    pub fn pointer(&self, p: Pointer) -> Option<usize> {
        p.press().then(|| p.pick(&self.pills)).flatten()
    }

    /// Draw the tabs on the leading edge of `rect`'s top band, the text on [`Frame::edge`].
    /// `focused` is D-pad focus (no-shoulder remote): the plate stands behind the current tab.
    /// A run wider than its margins first tightens its air, as the console's tabs do, down to
    /// the mark gap between two labels; past that it scrolls sideways to keep the current tab
    /// in view and ends in soft edges.
    #[allow(clippy::too_many_arguments)] // shaped like MenuList::render
    pub fn render(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        rect: Rect,
        labels: &[&str],
        selected: usize,
        focused: bool,
        fonts: &Fonts,
        k: f64,
        dt: f64,
    ) {
        if labels.is_empty() {
            return;
        }
        // The text stands on the heading's column; the air between labels gives way first.
        let (bare, n) = (pill_widths(labels, fonts, k, 0.0).1, labels.len() as f64);
        let room = f64::from(rect.width()) - 2.0 * ui.edge(k);
        let full = (2.0 * n * PILL_PAD_X + (n - 1.0) * PILL_GAP) * k;
        let tight = ((room - bare) / full).clamp(TAB_LEAST, 1.0);
        let (pill_h, size, pad) = (TAB_PILL_H * k, TAB.size * k, PILL_PAD_X * k * tight);
        let (widths, total) = pill_widths(labels, fonts, k, tight);
        let inset = ui.edge(k) - pad;
        let (air, top) = (TAB_AIR * k, TAB_PILL_TOP * k);
        let sel = selected.min(labels.len() - 1);
        let run = Rect::from_xywh(0.0, 0.0, (2.0 * inset + total) as f32, 1.0);
        let mut row = El::scroll(strip_id(), Axis::Horizontal).child(El::column().place(run));
        let mut x = inset;
        for (i, label) in labels.iter().copied().enumerate() {
            let ink = ui.ink(if i == sel { Tone::FULL } else { Tone::SECOND });
            let r = Rect::from_xywh(
                x as f32,
                (air + top) as f32,
                widths[i] as f32,
                pill_h as f32,
            );
            row = row.child(
                El::paint(move |canvas, r| text_tab(canvas, fonts, label, r, size, ink))
                    .id(tab_id(i))
                    .focusable((PILL_CORNER * k) as f32)
                    .place(r),
            );
            x += widths[i] + PILL_GAP * k * tight;
        }
        let view = Rect::from_xywh(
            0.0,
            -air as f32,
            rect.width(),
            rect.height() + 2.0 * air as f32,
        );
        let frame = self.tree.layout(El::column().child(row.place(view)), rect);
        let snap = ui.reduce_motion || self.pills.is_empty();
        self.tree
            .centre_sideways(&frame, strip_id(), tab_id(sel), snap);
        self.tree.tick(dt as f32);
        self.tree.set_focus(focused.then(|| tab_id(sel)));
        let over = (
            rect.left,
            rect.top - air as f32,
            rect.right,
            rect.bottom + air as f32,
        );
        let band = Rect::from_ltrb(over.0, over.1, over.2, over.3);
        let scrolled = (
            self.tree.offset(strip_id()),
            (2.0 * inset + total) as f32 - rect.width(),
        );
        let tree = &mut self.tree;
        super::soft_across(canvas, band, scrolled, k, || {
            tree.paint_focus(canvas, ui, frame, k as f32, dt);
        });
        // Full-height hit boxes where the tabs show; width is one tab only, so neighbours
        // cannot both claim a press.
        let hit = rect.height().max((pill_h + 4.0 * k) as f32);
        self.pills.clear();
        for i in 0..labels.len() {
            let r = self.tree.visible(tab_id(i)).unwrap_or_else(Rect::new_empty);
            self.pills
                .push(Rect::from_xywh(r.left, rect.top, r.width(), hit));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(r: Rect) -> Pointer {
        Pointer {
            x: f64::from(r.center_x()),
            y: f64::from(r.center_y()),
            kind: crate::pointer::PointerKind::Press,
        }
    }

    const TABS: [&str; 7] = [
        "Stream",
        "Video",
        "Audio",
        "Controller",
        "Input",
        "Interface",
        "Presets",
    ];

    /// Focused, a burst of section changes leaves the plate on the selected tab.
    #[test]
    fn the_plate_lands_on_the_selected_tab() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 120)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 900.0, TAB_STRIP_H as f32);
        let mut strip = TabStrip::new();
        let dt = 1.0 / 60.0;
        for sel in (0..=5).chain([5; 240]) {
            strip.render(
                surface.canvas(),
                ui,
                rect,
                &TABS,
                sel,
                true,
                &fonts,
                1.0,
                dt,
            );
        }
        let pill = strip.pill(5).expect("the selected tab was drawn");
        let (plate, _) = strip
            .tree
            .plate_rect()
            .expect("a focused strip has a plate");
        assert!(
            (plate.left - pill.left).abs() < 0.5 && (plate.width() - pill.width()).abs() < 0.5,
            "the plate rests at {plate:?}, the tab is at {pill:?}"
        );
    }

    /// A strip wider than its band follows the selected tab sideways: the last tab, picked
    /// on a phone, comes into view whole.
    #[test]
    fn an_overflowing_strip_follows_the_selected_tab() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((390, 120)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 390.0, TAB_STRIP_H as f32);
        let mut strip = TabStrip::new();
        let last = TABS.len() - 1;
        for sel in [0].into_iter().chain([last; 120]) {
            strip.render(
                surface.canvas(),
                ui,
                rect,
                &TABS,
                sel,
                true,
                &fonts,
                1.0,
                1.0 / 60.0,
            );
        }
        let pill = strip.pill(last).expect("the last tab was drawn");
        assert!(
            pill.left >= rect.left && pill.right <= rect.right,
            "{pill:?}"
        );
        assert!(
            strip.pointer(press(pill)) == Some(last),
            "a press finds it where it shows"
        );
    }

    /// The text starts on the heading's column ([`Frame::edge`]) at every width. A run wider
    /// than its margins tightens its air first, and in German at 593 dp (534 px at 0.9) it
    /// still starts on the margin, scrolls to show the last section whole, and fades at the
    /// end it runs past.
    #[test]
    fn tab_strip_starts_on_the_margin_and_tightens_before_it_scrolls() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1400, 160)).unwrap();
        let dt = 1.0 / 60.0;
        let german = [
            "Allgemein",
            "Anzeige",
            "Audio",
            "Eingabe",
            "Controller",
            "Voreinstellungen",
            "Über",
        ];
        for (labels, w, k) in [
            (&TABS, 1400.0, 1.0),
            (&TABS, 420.0, 1.0),
            (&german, 534.0, 0.9),
        ] {
            let rect = Rect::from_xywh(0.0, 0.0, w, (TAB_STRIP_H * k) as f32);
            let mut strip = TabStrip::new();
            crate::textprobe::begin();
            strip.render(surface.canvas(), ui, rect, labels, 0, false, &fonts, k, dt);
            let runs = crate::textprobe::end();
            let first = runs.iter().find(|r| r.text == labels[0]).expect("drawn");
            let edge = ui.edge(k) as f32;
            assert!(
                (first.x0 - edge).abs() < 1.0,
                "{w}: starts at {}, not {edge}",
                first.x0
            );
            let last = labels.len() - 1;
            for _ in 0..120 {
                strip.render(
                    surface.canvas(),
                    ui,
                    rect,
                    labels,
                    last,
                    false,
                    &fonts,
                    k,
                    dt,
                );
            }
            let pill = strip.pill(last).expect("the last section was drawn");
            assert!(
                pill.right <= rect.right + 0.5,
                "{w}: {pill:?} runs past the side"
            );
            if w < 600.0 {
                let offset = strip.tree.offset(strip_id());
                assert!(offset > 0.0, "{w}: the run scrolls, so its ends fade");
            }
        }
    }
}
