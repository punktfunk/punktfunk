//! The wait for a title: its page without anything to do on it. Where the page has the title's facts and
//! its buttons, one line says what is waited for, or why that ended.
//!
//! It stands in a scope of its own over the screens, so that the title's picture goes there from the one
//! it was started on as it does between two pages, and back.

use super::{field, safe, Scene, ALL};
use crate::anim::ambient;
use crate::art::pictures::Behind;
use crate::render::{Look, Painted, Painter};
use crate::screens::title::view::Face;
use crate::shell::BOTTOM_BAND;
use crate::theme::{self, fill, size, space, Fonts, Frame, Tone, Type};
use crate::view::kit::PicturePage;
use crate::view::prelude::*;
use skia_safe::{Canvas, RRect, Rect};

/// From the title's logo or name to the line, over what a page keeps there.
const LINE_HEAD: f64 = 46.0;
/// From the spinner to the word.
const SPINNER_GAP: f64 = 12.0;
/// From one line to the next, and to the bar.
const LINE_GAP: f64 = 8.0;
/// The bar of a download, at its widest, and the foreground's strength in its track and in its filled part.
const BAR: (f64, f64) = (360.0, 4.0);
const TRACK: f32 = 0.14;
const DONE: f32 = 0.85;

/// What the wait says.
#[derive(Clone, PartialEq)]
pub(crate) struct State {
    /// Something is waited for: a spinner stands before the word.
    pub(crate) spinner: bool,
    pub(crate) word: String,
    /// The host's name, after the word, or under it where there is no room.
    pub(crate) host: Option<String>,
    /// How much of a download is here, 0–1. `Some(None)`: nobody knows.
    pub(crate) bar: Option<Option<f64>>,
    /// Under all that.
    pub(crate) more: String,
}

/// The wait as it stands over the screens.
#[derive(Clone, PartialEq)]
pub(crate) struct Held {
    pub(crate) scene: Scene,
    /// From each side of the surface to the safe area, design units: left, top, right and bottom.
    pub(crate) insets: [f64; 4],
    /// The title's cover on every page that shows it.
    pub(crate) picture: String,
    pub(crate) face: Face,
    pub(crate) state: State,
}

impl Held {
    /// Its words stand on a picture.
    pub(crate) fn dark(&self) -> bool {
        self.face.behind != Behind::Nothing
    }
}

/// The wait on a ground of its own. The shell has its legend.
#[allow(non_snake_case)]
pub(crate) fn HeldView(held: Held) -> Element {
    let dark = held.dark();
    let Held {
        scene,
        insets,
        picture,
        face,
        state,
    } = held;
    rsx! {
        paint { pin: ALL, painter: Painted::new(field::Ground(scene)) }
        {safe(insets, rsx! {
            for picture in [picture] {
                column { key: "{picture}", pin: ALL, dark,
                    Wait { picture, face: face.clone(), state: state.clone(), past: insets }
                }
            }
        })}
    }
}

/// The wait on a whole screen, whose legend stands at its foot.
#[component]
fn Wait(
    picture: String,
    face: Face,
    state: State,
    /// How far the screen goes on past the left, the top, the right and the foot of this.
    past: [f64; 4],
) -> Element {
    let Face {
        behind,
        name,
        logo,
        has_logo,
        cover,
        mark,
    } = face;
    let [left, top, right, foot] = past;
    let State { bar, more, .. } = state.clone();
    let facts = rsx! {
        column { fill: true, gap: LINE_GAP,
            column { height: LINE_HEAD - LINE_GAP }
            paint { fill: true, painter: Painted::new(Line(state)) }
            if let Some(done) = bar {
                paint {
                    id: "download",
                    fill: true,
                    max_width: BAR.0,
                    height: BAR.1,
                    painter: Painted::new(Bar(done)),
                }
            }
            if !more.is_empty() {
                text { style: Type::BODY, tone: Tone::SECOND, "{more}" }
            }
        }
    };
    rsx! {
        column { fill: true, grow: true,
            PicturePage {
                behind,
                past: [left, top, right, foot + BOTTOM_BAND],
                flies_as: picture,
                name,
                logo,
                has_logo,
                cover,
                mark,
                facts,
            }
            column { height: BOTTOM_BAND }
        }
    }
}

/// The spinner, the word and the host's name.
#[derive(PartialEq)]
struct Line(State);

/// Where a [`Line`] has its parts, px from its own corner.
struct Laid {
    word: f64,
    /// How wide and how high the word is, in as many lines as it takes.
    size: (f64, f64),
    host: Option<(f64, f64)>,
    high: f64,
}

impl Line {
    fn laid(&self, fonts: &Fonts, wide: f64, k: f64) -> Laid {
        let (word, host) = (fonts.at(Type::ROW, k), fonts.at(Type::VALUE, k));
        let lead = f64::from(u8::from(self.0.spinner)) * (size::SPINNER + SPINNER_GAP) * k;
        let room = (wide - lead).max(0.0);
        let ink = Frame::default().ink(Tone::FULL);
        let across = f64::from(word.measure(&self.0.word)).ceil().min(room);
        let high = word.leading_height(&self.0.word, ink, room);
        let high = high.max(f64::from(u8::from(self.0.spinner)) * size::SPINNER * k);
        let mut laid = Laid {
            word: lead,
            size: (room, high),
            host: None,
            high,
        };
        if let Some(name) = &self.0.host {
            let after = lead + across + (2.0 * space::FACT_GAP + size::FACT_DOT) * k;
            let fits = after + f64::from(host.measure(name)) <= wide;
            let under = high + space::LINE_GAP * k;
            laid.host = Some(if fits { (after, 0.0) } else { (lead, under) });
            if !fits {
                laid.high = under + host.leading_height(name, ink, room);
            }
        }
        laid
    }
}

impl Painter for Line {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let wide = width.map_or(f64::INFINITY, f64::from);
        let high = self.laid(fonts, wide * k, k).high / k;
        (width.unwrap_or(0.0), high as f32)
    }

    fn reads_clock(&self, _: bool) -> bool {
        self.0.spinner
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let (x, y) = (f64::from(rect.left), f64::from(rect.top));
        let (word, host) = (fonts.at(Type::ROW, k), fonts.at(Type::VALUE, k));
        let laid = self.laid(fonts, rect.width().into(), k);
        let (ink, soft) = (ui.ink(Tone::FULL), ui.ink(Tone::THIRD));
        let one = word.size() * 1.2;
        if self.0.spinner {
            let r = size::SPINNER / 2.0 * k;
            theme::spinner(canvas, ui, x + r, y + one / 2.0, r, look.t);
        }
        word.leading(canvas, &self.0.word, ink, x + laid.word, y, laid.size.0);
        let (Some(name), Some((at, down))) = (&self.0.host, laid.host) else {
            return;
        };
        if down == 0.0 {
            let dot = (x + at - (space::FACT_GAP + size::FACT_DOT / 2.0) * k) as f32;
            let r = (size::FACT_DOT / 2.0 * k) as f32;
            canvas.draw_circle((dot, (y + one / 2.0) as f32), r, &fill(soft));
        }
        host.leading(canvas, name, soft, x + at, y + down, laid.size.0);
    }
}

/// How much of a download is here. With no total a part of the bar travels along it.
#[derive(PartialEq)]
struct Bar(Option<f64>);

impl Painter for Bar {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (BAR.0 as f32, BAR.1 as f32)
    }

    fn reads_clock(&self, _: bool) -> bool {
        self.0.is_none()
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, _: f64, look: &Look) {
        let r = rect.height() / 2.0;
        let round = |rect| RRect::new_rect_xy(rect, r, r);
        canvas.draw_rrect(round(rect), &fill(ui.fg(TRACK)));
        let (from, part) = match self.0 {
            Some(done) => (0.0, done as f32),
            None => (((look.t * ambient::BAR).fract() * 0.75) as f32, 0.25),
        };
        let left = rect.left + rect.width() * from;
        let done = Rect::from_xywh(left, rect.top, rect.width() * part, rect.height());
        canvas.draw_rrect(round(done), &fill(ui.fg(DONE)));
    }
}
