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
const TAB: Type = Type {
    size: 16.0,
    weight: W::Bold,
};
const PILL_PAD_X: f64 = 10.0;
const PILL_GAP: f64 = 4.0;
/// The focus plate's corner behind a tab, dp.
const PILL_CORNER: f64 = 10.0;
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

/// Each pill's width and the run's total, device px. Shared with [`TabStrip::width`], so a
/// caller that trailing-aligns the run measures the edge `render` draws.
fn pill_widths(labels: &[&str], fonts: &Fonts, k: f64) -> (Vec<f64>, f64) {
    let tab = fonts.at(TAB, k);
    let widths: Vec<f64> = labels
        .iter()
        .map(|l| f64::from(tab.measure(l)) + 2.0 * PILL_PAD_X * k)
        .collect();
    let total = widths.iter().sum::<f64>() + PILL_GAP * k * (labels.len().saturating_sub(1)) as f64;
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
        pill_widths(labels, fonts, k).1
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
    /// A run wider than `rect` scrolls sideways to keep the current tab in view.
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
        let (pill_h, size, pad) = (TAB_PILL_H * k, TAB.size * k, PILL_PAD_X * k);
        let (widths, total) = pill_widths(labels, fonts, k);
        // Text on the heading's column: a centred strip under a left-aligned title reads as
        // two pieces of chrome. Clamp, not a branch: full inset, then centred, then
        // flush-left, the overflow scrolling.
        let slack = f64::from(rect.width()) - total;
        let inset = (ui.edge(k) - pad).min((slack / 2.0).max(0.0));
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
            x += widths[i] + PILL_GAP * k;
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
        self.tree.paint_focus(canvas, ui, frame, k as f32, dt);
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

    /// Same column as the heading ([`Frame::edge`]); a shrinking window gives it
    /// up as inset, then centred, then flush. Ordering, not three pixel x's,
    /// so a renamed tab does not break the pin.
    #[test]
    fn tab_strip_stands_on_the_edge_inset_and_gives_it_up_in_order() {
        let ui = &crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1400, 160)).unwrap();
        let dt = 1.0 / 60.0;
        // Measure the actual run so nothing below is a hardcoded pixel.
        let mut run = |w: f32, k: f64| {
            let rect = Rect::from_xywh(0.0, 0.0, w, (TAB_STRIP_H * k) as f32);
            let mut strip = TabStrip::new();
            strip.render(surface.canvas(), ui, rect, &TABS, 0, false, &fonts, k, dt);
            let first = strip.pill(0).expect("the first section was drawn");
            let text = f64::from(first.left) + PILL_PAD_X * k;
            let last = strip
                .pill(TABS.len() - 1)
                .expect("the last section was drawn");
            (rect, f64::from(first.left), f64::from(last.right), text)
        };

        // Both insets fit: the text starts on the heading column at every scale.
        for k in [0.75, 1.0, 2.0] {
            let (rect, _, right, left) = run(1400.0, k);
            assert!(
                (left - (f64::from(rect.left) + ui.edge(k))).abs() < 0.5,
                "k={k}: strip starts at {left}, not on the {} column",
                ui.edge(k)
            );
            assert!(
                right <= f64::from(rect.right),
                "k={k}: strip overran its band"
            );
        }

        let (_, wide_left, wide_right, _) = run(1400.0, 1.0);
        let total = wide_right - wide_left;

        // Narrower than both insets, wider than the run: centre so the shortfall is not all on one edge.
        let (rect, left, right, _) = run((total + crate::theme::EDGE_INSET) as f32, 1.0);
        assert!(
            (left - f64::from(rect.left) - (f64::from(rect.right) - right)).abs() < 0.5,
            "a squeezed strip should sit even: {left} in from the left, {} from the right",
            f64::from(rect.right) - right
        );

        // Wider than the band: flush left, the overflow cut at the right edge only.
        let (rect, left, right, _) = run((total - 40.0) as f32, 1.0);
        assert!(
            (left - f64::from(rect.left)).abs() < 0.5,
            "an overflowing strip should go flush left, not to {left}"
        );
        assert!(
            (right - f64::from(rect.right)).abs() < 0.5,
            "the run was supposed to overflow, cut at the edge: {right}"
        );
    }
}
