//! The launch hold: a title's cover on a takeover's ground while the title starts, with its name and
//! facts beside it and a word for the wait.

use crate::coverflow::{card_matrix, PERSPECTIVE};
use crate::library::LibraryGame;
use crate::render::{Look, Painter};
use crate::shell::BOTTOM_BAND;
use crate::theme::{fill, Fonts, Frame, Tone, Type, W};
use pf_client_core::library::DownloadProgress;
use skia_safe::{Canvas, Image, RRect, Rect, M44};

/// The hold, under its legend.
#[derive(Clone, PartialEq)]
pub(crate) struct Hold {
    pub(crate) title: String,
    /// Under the title, each where it is not empty.
    pub(crate) facts: String,
    pub(crate) host_line: String,
    pub(crate) developer: String,
    pub(crate) genres: String,
    /// What is waited for, beside a spinner.
    pub(crate) word: String,
    /// Why the wait ended, in the place of the word.
    pub(crate) failed: Option<String>,
    /// The title's files on their way, in the place of the word.
    pub(crate) download: Option<DownloadProgress>,
    /// The tile the cover comes from, empty with none, and the cover: the title's poster, or the face
    /// that `game`'s tile wears without one.
    pub(crate) from: Rect,
    pub(crate) poster: Option<Poster>,
    pub(crate) game: Option<LibraryGame>,
    /// How far the copy has faded in, and how far the cover is from its tile to its place, 0–1.
    pub(crate) appear: f64,
    pub(crate) flight: f64,
}

/// A decoded poster. Two are the same where they are one image.
#[derive(Clone)]
pub(crate) struct Poster(pub(crate) Image);

impl PartialEq for Poster {
    fn eq(&self, other: &Poster) -> bool {
        self.0.unique_id() == other.0.unique_id()
    }
}

impl Painter for Hold {
    /// It takes the room it is given.
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    /// A spinner turns, or a bar with no total runs.
    fn reads_clock(&self, _: bool) -> bool {
        self.failed.is_none()
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        let copy = ui.dim(self.appear as f32);
        let rows: Vec<(&String, Type, Tone)> = [
            (&self.facts, FACTS, Tone::SECOND),
            (&self.host_line, Type::BODY, Tone::SECOND),
            (&self.developer, Type::BODY, Tone::THIRD),
            (&self.genres, Type::BODY, Tone::THIRD),
        ]
        .into_iter()
        .filter(|(text, _, _)| !text.is_empty())
        .collect();
        // Under the title: the rows, then the spinner line 38 k below the last row, or the
        // download's bar and two lines, 66 k.
        let tail = if self.download.is_some() { 66.0 } else { 38.0 };
        let lines: f64 = rows.iter().map(|(_, style, _)| style.size + 7.0).sum();
        let rest = (11.0 + lines + tail) * k;
        // A styled handle has no wrapping title: the hero style goes in as its weight and size.
        let (weight, size) = (Type::HERO.weight, Type::HERO.size * k);
        let ink = copy.ink(Tone::FULL);
        let (w, h) = (f64::from(rect.width()), f64::from(rect.height()));
        let lay = launch_layout(w, h, k, rest, |dw| {
            fonts.title_height(&self.title, weight, size, ink, dw)
        });
        self.cover(canvas, ui, fonts, &lay, k);
        // The column goes by the title's measured height, which may be of two lines.
        let (dx, dw) = (lay.col_x, lay.dw);
        fonts.title(canvas, &self.title, weight, size, ink, dx, lay.col_y, dw);
        let mut y = lay.col_y + lay.title_h + 11.0 * k;
        for (text, style, tone) in rows {
            let at = fonts.at(style, k);
            at.leading(canvas, text, copy.ink(tone), dx, y, dw);
            y += (style.size + 7.0) * k;
        }
        self.wait(canvas, (ui, &copy), fonts, (dx, y, dw), k, look.t);
    }
}

impl Hold {
    /// The cover on its way from its tile to its place, with one full turn about its own upright
    /// axis, through the projection that the coverflow tilts its side cards with. Under Reduce
    /// Motion it stands in its place and fades in with the copy.
    fn cover(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, lay: &LaunchLayout, k: f64) {
        let (cw, ch) = (lay.cw, lay.ch);
        let place = Rect::from_xywh(lay.cover_x as f32, lay.cover_y as f32, cw as f32, ch as f32);
        // With no tile to leave it comes from its place, a little smaller.
        let from = match self.from.is_empty() {
            true => place.with_inset((place.width() * 0.07, place.height() * 0.07)),
            false => self.from,
        };
        let p = self.flight;
        let lerp = |a: f32, b: f32| f64::from(a) + (f64::from(b) - f64::from(a)) * p;
        canvas.save();
        let size = f64::from(from.width()) / cw.max(1.0);
        let m = card_matrix(
            lerp(from.center_x(), place.center_x()),
            lerp(from.center_y(), place.center_y()),
            360.0 * p,
            size + (1.0 - size) * p,
            cw,
            ch,
            PERSPECTIVE * k,
        );
        canvas.concat_44(&M44::row_major(&m));
        let faded = ui.reduce_motion.then(|| ui.dim(self.appear as f32));
        let ui = faded.as_ref().unwrap_or(ui);
        let card = Rect::from_wh(cw as f32, ch as f32);
        let corner = (14.0 * k) as f32;
        let round = |r: Rect| RRect::new_rect_xy(r, corner, corner);
        let mut shadow = fill(ui.shade(0.6));
        shadow.set_mask_filter(skia_safe::MaskFilter::blur(
            skia_safe::BlurStyle::Normal,
            (18.0 * k) as f32,
            None,
        ));
        let below = card.with_offset((0.0, (12.0 * k) as f32));
        canvas.draw_rrect(round(below), &shadow);
        canvas.save();
        canvas.clip_rrect(round(card), None, true);
        match &self.poster {
            Some(Poster(img)) => {
                // Cover-fit: crop the source to the card's aspect, centred.
                let (iw, ih) = (f64::from(img.width()), f64::from(img.height()));
                let scale = (cw / iw).max(ch / ih);
                let (sw, sh) = (cw / scale, ch / scale);
                let src = Rect::from_xywh(
                    ((iw - sw) / 2.0) as f32,
                    ((ih - sh) / 2.0) as f32,
                    sw as f32,
                    sh as f32,
                );
                canvas.draw_image_rect_with_sampling_options(
                    img,
                    Some((&src, skia_safe::canvas::SrcRectConstraint::Fast)),
                    card,
                    crate::theme::art_sampling(),
                    &fill(ui.ink(Tone::FULL)),
                );
            }
            None => {
                let game = self.game.as_ref();
                crate::widgets::cover::draw_poster_placeholder(
                    canvas, ui, fonts, game, card, k, 1.0,
                );
            }
        }
        canvas.restore();
        let edge = crate::theme::stroke(ui.fg(COVER_EDGE), k.max(1.0) as f32);
        canvas.draw_rrect(round(card), &edge);
        canvas.restore();
    }

    /// Under the rows, from `y`: why the wait ended, how far the download is, or the spinner with its
    /// word.
    fn wait(
        &self,
        canvas: &Canvas,
        (ui, copy): (&Frame, &Frame),
        fonts: &Fonts,
        (x, y, wide): (f64, f64, f64),
        k: f64,
        t: f64,
    ) {
        let caption = fonts.at(Type::CAPTION, k);
        if let Some(why) = &self.failed {
            // Brighter than the word it replaces: it is what the person has to read.
            caption.leading(canvas, why, copy.ink(Tone::TEXT), x, y + 26.0 * k, wide);
            return;
        }
        let Some(d) = &self.download else {
            crate::theme::spinner(canvas, ui, x + 8.0 * k, y + 30.0 * k, 8.0 * k, t);
            let ink = copy.ink(Tone::THIRD);
            caption.leading(canvas, &self.word, ink, x + 24.0 * k, y + 22.0 * k, wide);
            return;
        };
        let bar = Rect::from_xywh(
            x as f32,
            (y + 24.0 * k) as f32,
            wide.min(360.0 * k) as f32,
            (4.0 * k) as f32,
        );
        let r = (2.0 * k) as f32;
        canvas.draw_rrect(RRect::new_rect_xy(bar, r, r), &fill(copy.fg(TRACK)));
        let (from, width) = match d.fraction() {
            Some(f) => (0.0, f as f32),
            // No total: a segment travels the track.
            None => (((t * 0.6).fract() * 0.75) as f32, 0.25),
        };
        let done = Rect::from_xywh(
            bar.left + bar.width() * from,
            bar.top,
            bar.width() * width,
            bar.height(),
        );
        canvas.draw_rrect(RRect::new_rect_xy(done, r, r), &fill(copy.fg(DONE)));
        let line = match d.state == "downloading" {
            true => {
                let word = pf_l10n::client::lib_hold_downloading();
                format!("{word} \u{b7} {}", d.line())
            }
            false => d.line(),
        };
        caption.leading(canvas, &line, copy.ink(Tone::SECOND), x, y + 36.0 * k, wide);
        let leaving = pf_l10n::client::lib_hold_leaving();
        let (fine, ink) = (fonts.at(Type::FINE, k), copy.ink(Tone::THIRD));
        fine.leading(canvas, leaving, ink, x, y + 54.0 * k, wide);
    }
}

/// The launch hold's facts, a size up from the lines under them: no style is 15 Regular.
pub(crate) const FACTS: Type = Type {
    size: 15.0,
    weight: W::Regular,
};
/// The foreground's strength in the hold's cover edge, and in the download bar's track and
/// its filled part.
pub(crate) const COVER_EDGE: f32 = 0.14;
pub(crate) const TRACK: f32 = 0.14;
pub(crate) const DONE: f32 = 0.85;

/// Where the launch hold puts its cover and text column, in layout pixels.
pub(crate) struct LaunchLayout {
    pub(crate) cover_x: f64,
    pub(crate) cover_y: f64,
    pub(crate) cw: f64,
    pub(crate) ch: f64,
    pub(crate) col_x: f64,
    pub(crate) col_y: f64,
    pub(crate) dw: f64,
    pub(crate) title_h: f64,
}

/// Where the hold's cover settles in a `w` by `h` landscape window.
#[cfg(test)]
pub(crate) fn hold_cover_for_test(w: f64, h: f64, k: f64) -> Rect {
    let lay = launch_layout(w, h, k, 0.0, |_| 0.0);
    Rect::from_xywh(
        lay.cover_x as f32,
        lay.cover_y as f32,
        lay.cw as f32,
        lay.ch as f32,
    )
}

/// Landscape: a 2:3 cover and a text column beside it, one centred pair. Portrait, or a
/// window too narrow for the pair: the cover on top, the column under it, the cover shrunk
/// before anything leaves the screen. `title_h(dw)` measures the title at a column width;
/// `rest` is the height of everything under the title.
pub(crate) fn launch_layout(
    w: f64,
    h: f64,
    k: f64,
    rest: f64,
    title_h: impl Fn(f64) -> f64,
) -> LaunchLayout {
    let margin = (w * 0.06).max(24.0 * k);
    let gap = (w * 0.04).min(56.0 * k);
    let ch = (h * 0.62).min(460.0 * k);
    let cw = ch * 2.0 / 3.0;
    let dw = (w * 0.34).clamp(260.0 * k, 460.0 * k);
    if w >= h && cw + gap + dw <= w - 2.0 * margin {
        let cover_x = (w - (cw + gap + dw)) / 2.0;
        let cover_y = (h - ch) / 2.0;
        let title_h = title_h(dw);
        // Centred on the cover's height: a block hung from the top of a card this
        // tall reads as fallen off it.
        let col_y = cover_y + (ch - title_h - rest).max(0.0) / 2.0;
        return LaunchLayout {
            cover_x,
            cover_y,
            cw,
            ch,
            col_x: cover_x + cw + gap,
            col_y,
            dw,
            title_h,
        };
    }
    let dw = w - 2.0 * margin;
    let title_h = title_h(dw);
    let text = title_h + rest;
    // The hint row owns the bottom band; the stack is centred in what is left.
    let avail = h - margin - BOTTOM_BAND * k;
    let ch = (h * 0.4)
        .min(460.0 * k)
        .min(avail - gap - text)
        .min(dw * 1.5)
        .max(0.0);
    let cw = ch * 2.0 / 3.0;
    let cover_y = margin + (avail - margin - (ch + gap + text)).max(0.0) / 2.0;
    LaunchLayout {
        cover_x: (w - cw) / 2.0,
        cover_y,
        cw,
        ch,
        col_x: margin,
        col_y: cover_y + ch + gap,
        dw,
        title_h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two title lines at 34 k, the paragraph's line height.
    fn two_lines(k: f64) -> impl Fn(f64) -> f64 {
        move |_| 2.0 * 41.0 * k
    }

    fn inside(l: &LaunchLayout, w: f64, h: f64, rest: f64) {
        assert!(l.cover_x >= 0.0, "cover left {}", l.cover_x);
        assert!(l.cover_x + l.cw <= w, "cover right {}", l.cover_x + l.cw);
        assert!(
            l.col_x >= 0.0 && l.col_x + l.dw <= w,
            "column {}..{}",
            l.col_x,
            l.dw
        );
        assert!(
            l.col_y + l.title_h + rest <= h,
            "text bottom {}",
            l.col_y + l.title_h + rest
        );
        assert!(
            l.cover_y >= 0.0 && l.cover_y + l.ch <= h,
            "cover {}..{}",
            l.cover_y,
            l.ch
        );
    }

    /// A portrait phone: the pair does not fit side by side, so the cover sits on top of
    /// the column instead of past the left edge.
    #[test]
    fn portrait_stacks_the_cover_over_the_column() {
        let (w, h, k) = (1440.0, 3216.0, 3.0);
        let rest = 120.0 * k;
        let l = launch_layout(w, h, k, rest, two_lines(k));
        inside(&l, w, h, rest);
        assert!(l.cover_y + l.ch <= l.col_y, "column starts under the cover");
        assert!(l.dw > w * 0.8, "the column takes the width: {}", l.dw);
        assert!(l.ch > 0.3 * h, "the cover keeps its size: {}", l.ch);
    }

    /// A landscape screen keeps the pair, centred, with the column past the cover.
    #[test]
    fn landscape_keeps_the_pair() {
        let (w, h, k) = (1920.0, 1080.0, 1.35);
        let rest = 120.0 * k;
        let l = launch_layout(w, h, k, rest, two_lines(k));
        inside(&l, w, h, rest);
        assert!(l.col_x >= l.cover_x + l.cw, "column beside the cover");
        assert!(
            (l.cover_x - (w - (l.col_x + l.dw))).abs() < 1.0,
            "pair is centred"
        );
    }

    /// A narrow landscape window that cannot hold the pair stacks too, on screen.
    #[test]
    fn a_narrow_window_never_puts_the_cover_off_screen() {
        let (w, h, k) = (400.0, 380.0, 0.75);
        let rest = 120.0 * k;
        let l = launch_layout(w, h, k, rest, two_lines(k));
        inside(&l, w, h, rest);
        assert!(l.cover_y + l.ch <= l.col_y);
    }
}
