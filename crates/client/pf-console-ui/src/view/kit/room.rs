//! What a page about a title has behind it: the title's wide picture, as wide as the screen, running
//! out below into its own blurred copy, with a shade at the foot for the words there.
//!
//! The room is the first thing on its page and the page stands over it. The picture is a node of its own,
//! and the blurred copy with the shade is one draw over its lower part and all that is below. Both go over
//! to a page that has them too, so that the picture is never without its shade on the way. The console's
//! own background still shows where a title has no picture.

use super::cover::{wide_key, Flown};
use crate::anim::springs;
use crate::art::pictures::Behind;
use crate::art::Pic;
use crate::render::{Absent, Align, Enter, Look, Numbers, Painted, Painter, Pin, Speed, To};
use crate::theme::{art_sampling, fade, shaded, Fonts, Frame};
use crate::view::prelude::*;
use crate::widgets::cover::crop;
use crate::widgets::framed::{ramp, Picture};
use pf_client_core::library::ArtKind;
use skia_safe::{shaders, BlendMode, Canvas, Color4f, Matrix, Point, Rect, Shader, TileMode};
use std::cell::RefCell;
use std::rc::Rc;

/// The share of a wide screen's height that the picture takes from the top. On a tall screen it is as
/// high as a cover of that width, up to that share.
const PICTURE: f64 = 0.75;
const TALL_PICTURE: f64 = 1.5;
/// The share of its own height from where the picture runs out.
const RUNS_OUT: f32 = 0.58;
/// Under it, for a picture that has no blurred copy.
const GROUND: Color4f = Color4f::new(0.043, 0.039, 0.071, 1.0);
/// The shade for the words: from this share of the screen's height down, how dark it gets, and at which
/// share of its way.
const SHADE_FROM: f32 = 0.44;
const SHADE: [f32; 3] = [0.0, 0.56, 0.90];
const SHADE_AT: [f32; 3] = [0.0, 0.28, 1.0];
const SHADE_INK: Color4f = Color4f::new(0.031, 0.027, 0.055, 1.0);

/// How high the picture is on a screen of `w` by `h`, as wide as that.
fn picture_height(w: f64, h: f64) -> f64 {
    match h > w {
        true => (w * TALL_PICTURE).min(h * PICTURE),
        false => h * PICTURE,
    }
}

/// The picture's size, px, on a screen of `w` by `h` px: what a screen asks [`TitleArt::behind`] for.
///
/// [`TitleArt::behind`]: crate::art::pictures::TitleArt::behind
pub(crate) fn room_size(w: f64, h: f64) -> (i32, i32) {
    (w.ceil() as i32, picture_height(w, h).ceil() as i32)
}

/// Fills the screen with what is `behind` its page, and goes to the next title by a crossfade. While
/// that one's picture is on its way the last one stays.
///
/// The words on it are light on every palette: they stand in a column that is `dark`.
#[component]
pub(crate) fn Room(
    behind: Behind,
    /// How far the screen goes on past the left, the top, the right and the foot of the page, design
    /// units: under a bar, a legend, a notch. The picture begins at the screen's own corner.
    past: [f64; 4],
    /// [`Cover`](super::Cover)'s, for the sharp picture: the room has a title's cover, or its wide picture.
    flies_as: Option<String>,
) -> Element {
    // The picture it shows, which stays while the next one is on its way, and whether the one before
    // was a picture too: a new one then stands at once, under the old one that fades out.
    let holds = use_hook(|| Rc::new(RefCell::new(None::<Held>)));
    let mut page = use_signal(|| (0.0, 0.0));
    let mut held = holds.borrow_mut();
    let first = held.is_none();
    let held = held.get_or_insert_with(Held::default);
    if behind != Behind::Waits && behind != held.shows {
        held.over = first || held.shows != Behind::Nothing;
        held.flies_as = match &behind {
            Behind::Picture(_, _, ArtKind::Cover) => flies_as,
            _ => flies_as.map(|key| wide_key(&key)),
        };
        held.shows = behind;
    }
    let flies_as = &held.flies_as;
    let (picture, blurred) = match &held.shows {
        Behind::Picture(picture, blurred, _) => (Some(picture.clone()), blurred.clone()),
        Behind::Blurred(blurred) => (None, Some(blurred.clone())),
        Behind::Nothing | Behind::Waits => (None, None),
    };
    let shown = picture
        .as_ref()
        .or(blurred.as_ref())
        .map(|p| p.0.unique_id());
    let fades = Absent {
        speed: Speed::Eased(fade::FIELD),
        ..Absent::FADED
    };
    let pin = |x, y| Pin { x, y, air: 0.0 };
    let all = pin(Align::Fill, Align::Fill);
    let enter = (!held.over).then_some(Enter::From(fades));
    let [left, top, right, foot] = past;
    let (w, h) = (page().0 + left + right, page().1 + top + foot);
    let [shift_x, shift_y] = [left, top].map(|side| To(-side, springs::NAV.kc()));
    // The shade of a room without a picture is another one: it covers all of the screen.
    let shade =
        (flies_as.as_ref().filter(|_| picture.is_some())).map(|key| format!("{key}, shade"));
    rsx! {
        column {
            pin: all,
            onroom: move |e: Event<(f64, f64)>| {
                if page() != *e.data() {
                    page.set(*e.data());
                }
            },
            for id in shown {
                column { key: "{id}", pin: all, enter, exit: fades, fades_whole: true,
                    if let Some(picture) = picture.clone() {
                        // It has sharp corners, so it is not cut.
                        paint {
                            flies_as: flies_as.clone(),
                            pin: pin(Align::Start, Align::Start),
                            width: w,
                            height: picture_height(w, h),
                            shift_x,
                            shift_y,
                            numbers: Numbers(vec![1.0], Speed::Eased(fade::APPEAR)),
                            painter: Painted::new(Flown(Picture::alone(picture), vec![1.0])),
                        }
                    }
                    paint {
                        flies_as: shade.clone(),
                        pin: pin(Align::Start, Align::Start),
                        width: w,
                        height: h,
                        shift_x,
                        shift_y,
                        painter: Painted::new(Veil { over: picture.is_some(), blurred: blurred.clone() }),
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct Held {
    shows: Behind,
    /// The key of what it shows, which is not yet that of a next one on its way.
    flies_as: Option<String>,
    over: bool,
}

/// What covers the picture from where it runs out, and all of the screen below: its blurred copy, and
/// the shade. It covers all of the screen where there is no picture.
#[derive(PartialEq)]
struct Veil {
    /// There is a sharp picture under it.
    over: bool,
    blurred: Option<Pic>,
}

/// `img` as large as `at`, cut to its shape.
fn image(img: &Pic, at: Rect) -> Option<Shader> {
    let src = crop(&img.0, at);
    let (sx, sy) = (at.width() / src.width(), at.height() / src.height());
    let mut local = Matrix::scale((sx, sy));
    local.post_translate((at.left - src.left * sx, at.top - src.top * sy));
    let tile = (TileMode::Clamp, TileMode::Clamp);
    img.0.to_shader(tile, art_sampling(), Some(&local))
}

impl Veil {
    /// All of it as one shader on a screen `all`, whose picture runs out between `from` and `foot`.
    fn shader(&self, all: Rect, [from, foot]: [f32; 2], blurs: bool) -> Option<Shader> {
        let down = |from: f32, to: f32| (Point::new(0.0, from), Point::new(0.0, to));
        let blurred = self.blurred.as_ref().filter(|_| blurs || !self.over);
        let mut veil = (blurred.and_then(|b| image(b, all)))
            .unwrap_or_else(|| shaders::color(GROUND.to_color()));
        if self.over {
            let comes = [0.0, 1.0].map(|a| Color4f { a, ..GROUND });
            let mask = ramp(down(from, foot), &comes, None)?;
            veil = shaders::blend(BlendMode::DstIn, veil, mask);
        }
        let ends = down(all.top + all.height() * SHADE_FROM, all.bottom);
        let dark = SHADE.map(|a| Color4f { a, ..SHADE_INK });
        let shade = ramp(ends, &dark, Some(&SHADE_AT))?;
        Some(shaders::blend(BlendMode::SrcOver, veil, shade))
    }
}

impl Painter for Veil {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        let all = canvas.local_clip_bounds().unwrap_or(rect);
        let high = picture_height(all.width().into(), all.height().into()) as f32;
        let from = all.top + if self.over { high * RUNS_OUT } else { 0.0 };
        let covers = Rect::from_ltrb(all.left, from.floor(), all.right, all.bottom);
        let draw = |canvas: &Canvas| {
            let mut paint = shaded();
            paint.set_shader(self.shader(all, [from, all.top + high], !ui.reduced_ui));
            canvas.draw_rect(covers, &paint);
        };
        let id = self.blurred.as_ref().map(|p| p.0.unique_id());
        let key = ("veil", id, self.over, ui.reduced_ui, k.to_bits());
        if !crate::kept::draw(canvas, key, covers, 1.0, draw) {
            draw(canvas);
        }
    }
}
