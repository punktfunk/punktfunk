//! The looks that a choice has, in small and side by side: what an [`Explainer`](super::Explainer)
//! shows under its words. The one that holds has a ring and its name in full ink.
//!
//! A drawing is of no real page: its covers are plain, and it takes the page's own ink.

use crate::render::{Look, Painted, Painter};
use crate::theme::{corner, fill, stroke, wash, Fonts, Frame, Tone, Type};
use crate::view::prelude::*;
use crate::widgets::framed::TALL;
use skia_safe::{Canvas, PathBuilder, RRect, Rect};

/// How high a drawing is by its width, and between two of them, design units.
const HIGH: f64 = 212.0 / 376.0;
const GAP: f64 = 10.0;
/// From a drawing to its name.
const NAME_GAP: f64 = 12.0;
/// The ring, and how far outside of the drawing its middle runs.
const RING: f64 = 2.0;
const RING_OUT: f64 = 1.0;
/// Of a drawing's width: its side to the first cover, a cover's height, and the space between two.
const SIDE: f32 = 0.052;
const COVER: f32 = 0.142;
const APART: f32 = 0.024;
/// How wide the open cover is, in heights.
const OPEN: f32 = 1.72;
/// The rounding of a cover, in heights of one.
const COVER_ROUND: f32 = 0.07;
/// How many covers a row has.
const COVERS: usize = 7;

/// What a drawing shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Scene {
    /// Rows of covers, the first one open.
    Rows,
    /// A picture that fills the page, over one low row.
    Picture,
}

#[component]
pub(crate) fn Looks(
    /// Each with its name.
    looks: Vec<(Scene, &'static str)>,
    /// The one that holds.
    at: usize,
) -> Element {
    rsx! {
        row { fill: true, gap: GAP,
            for (i, (scene, name)) in looks.into_iter().enumerate() {
                column { key: "{i}", grow: true, least: 0.0,
                    paint { fill: true, painter: Painted::new(Small { scene, on: i == at }) }
                    column { height: NAME_GAP }
                    text {
                        style: Type::NOTE,
                        tone: if i == at { Tone::FULL } else { Tone::THIRD },
                        "{name}"
                    }
                }
            }
        }
    }
}

#[derive(PartialEq)]
struct Small {
    scene: Scene,
    on: bool,
}

impl Painter for Small {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        let w = width.unwrap_or(0.0);
        (w, w * HIGH as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        let round = (corner::BLOCK * k) as f32;
        let page = RRect::new_rect_xy(rect, round, round);
        let (w, h) = (rect.width(), rect.height());
        let cover = |x: f32, foot: f32, wide: f32, strong: f32| {
            let high = COVER * w;
            let at = Rect::from_xywh(x, foot - high, wide, high);
            canvas.draw_round_rect(
                at,
                COVER_ROUND * high,
                COVER_ROUND * high,
                &fill(ui.fg(strong)),
            );
            at.right + APART * w
        };
        let row = |mut x: f32, foot: f32, from: usize| {
            for i in from..COVERS {
                // Every other one is fainter, so that they read as different titles.
                let strong = [wash::SWITCH_OFF, wash::TAB][i % 2];
                x = cover(x, foot, COVER * w * TALL as f32, strong);
            }
        };
        let left = rect.left + SIDE * w;
        canvas.draw_rrect(page, &fill(ui.fg(wash::CHOSEN)));
        match self.scene {
            Scene::Rows => {
                let first = rect.top + 0.46 * h;
                let x = cover(left, first, COVER * w * OPEN, Tone::OFF.share());
                row(x, first, 2);
                row(left, rect.top + 0.84 * h, 0);
            }
            Scene::Picture => {
                canvas.save();
                canvas.clip_rrect(page, None, true);
                canvas.draw_circle(
                    (rect.left + 0.68 * w, rect.top + 0.44 * h),
                    0.15 * w,
                    &fill(ui.fg(wash::SWITCH_OFF)),
                );
                let mut hills = PathBuilder::new();
                let y = |share: f32| rect.top + share * h;
                hills.move_to((rect.left, y(0.62)));
                hills.quad_to(
                    (rect.left + 0.3 * w, y(0.4)),
                    (rect.left + 0.56 * w, y(0.6)),
                );
                hills.quad_to((rect.left + 0.8 * w, y(0.74)), (rect.right, y(0.52)));
                hills.line_to((rect.right, rect.bottom));
                hills.line_to((rect.left, rect.bottom));
                hills.close();
                canvas.draw_path(&hills.detach(), &fill(ui.fg(wash::TAB)));
                canvas.restore();
                row(left, rect.top + 0.88 * h, 0);
            }
        }
        if self.on {
            let out = (RING_OUT * k) as f32;
            let ring = page.with_outset((out, out));
            canvas.draw_rrect(ring, &stroke(ui.ink(Tone::FULL), (RING * k) as f32));
        }
    }
}
