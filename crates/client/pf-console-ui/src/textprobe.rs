//! Test-only record of the text runs the kit draws, for the pseudo-language gate
//! (`shell/tests/pseudo.rs`). `Fonts::draw` and the paragraph path report here; nothing is kept
//! outside a [`begin`] .. [`end`] window.

use skia_safe::Canvas;
use std::cell::{Cell, RefCell};

/// One run as it was drawn, in the canvas's local space.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    /// The string handed to Skia: a run cut short ends in `…`.
    pub text: String,
    /// Left and right edge of the ink.
    pub x0: f32,
    pub x1: f32,
    /// Top and bottom of the ink.
    pub y0: f32,
    pub y1: f32,
    /// The ink's place on the screen, px: a node on its way moves the canvas.
    pub on: skia_safe::Rect,
    /// How strong it is, 0–1, without the strength of a layer round it.
    pub ink: f32,
    /// The width the caller gave the run, when it gave one.
    pub box_w: Option<f32>,
    /// The canvas clip: what clips the run when the caller gave no box, and hides the part of
    /// it outside.
    pub clip: Option<skia_safe::Rect>,
    /// Which pass drew it: [`layer`] starts a new one.
    pub layer: u32,
    /// A char drew as the missing-glyph box: no face, fallback included, has it.
    pub missing: bool,
    /// The kit cut the text to its box and ended it in `…`.
    pub cut: bool,
}

thread_local! {
    static RUNS: RefCell<Option<Vec<Run>>> = const { RefCell::new(None) };
    static LAYER: Cell<u32> = const { Cell::new(0) };
    static BARE: Cell<bool> = const { Cell::new(false) };
    static CUT: Cell<bool> = const { Cell::new(false) };
    static PART: Cell<&str> = const { Cell::new("") };
}

/// The next run [`run`] records is text the kit cut to its box.
pub(crate) fn cut_next() {
    CUT.with(|c| c.set(true));
}

/// Skips the backdrop and the bands' blur on this thread. Their SkSL runs on the CPU here, a
/// frame each, and none of what they draw is text or a focus plate.
pub(crate) fn set_bare(on: bool) {
    BARE.with(|b| b.set(on));
}

pub(crate) fn bare() -> bool {
    BARE.with(Cell::get)
}

/// What was recorded up to here, while words are laid that nobody sees. [`resume`] takes it back.
pub(crate) fn pause() -> Option<Vec<Run>> {
    RUNS.take()
}

pub(crate) fn resume(runs: Option<Vec<Run>>) {
    RUNS.set(runs);
}

/// Starts recording on this thread.
pub(crate) fn begin() {
    LAYER.with(|l| l.set(0));
    PART.with(|p| p.set(""));
    RUNS.with(|r| *r.borrow_mut() = Some(Vec::new()));
}

/// Stops recording and returns what was drawn since [`begin`].
pub(crate) fn end() -> Vec<Run> {
    RUNS.with(|r| r.borrow_mut().take().unwrap_or_default())
}

/// What is drawn from here on sits over what came before: a modal over the screen under it.
/// Runs of different layers may overlap.
pub(crate) fn layer() {
    LAYER.with(|l| l.set(l.get() + 1));
}

/// What is drawn from here on is `part` of the picture, over the one before it: a new [`layer`]
/// where that is another one.
pub(crate) fn part(part: &'static str) {
    if PART.with(|p| p.replace(part)) != part {
        layer();
    }
}

/// A run of `width` from `x` between the rows `y`, `missing` when a char of it drew as a box.
/// One the clip hides top to bottom draws nothing and is not kept.
pub(crate) fn run(
    canvas: &Canvas,
    text: &str,
    (x, width): (f32, f32),
    (y0, y1): (f32, f32),
    ink: f32,
    box_w: Option<f32>,
    missing: bool,
) {
    let cut = CUT.with(|c| c.replace(false));
    RUNS.with(|r| {
        if let Some(runs) = r.borrow_mut().as_mut() {
            let bounds = canvas.local_clip_bounds();
            if bounds.is_some_and(|c| y1 <= c.top || y0 >= c.bottom) {
                return;
            }
            runs.push(Run {
                text: text.to_owned(),
                x0: x,
                x1: x + width,
                y0,
                y1,
                on: canvas
                    .local_to_device_as_3x3()
                    .map_rect(skia_safe::Rect::new(x, y0, x + width, y1))
                    .0,
                ink,
                box_w,
                clip: bounds,
                layer: LAYER.with(Cell::get),
                missing,
                cut,
            });
        }
    });
}
