//! A title's pictures at the size of the place they stand in: the wide one with the blurred copy that
//! it runs out into, and the logo. A cover can be had the same way, for a title with nothing wide.
//!
//! A page says each frame which it draws ([`TitleArt::want`]) and draws what has arrived
//! ([`TitleArt::get`]). [`stands`] is what a place shows of a title that lacks some of them. What the
//! kit's pieces take is made of that: [`TitleArt::opened`] for a cover that opens, and
//! [`TitleArt::behind`] for a page.

use super::{decode_near, ArtBudget, Pic, Worker};
use crate::anim::LOGO_WAITS;
use crate::library::{DecodedPoster, LibraryGame, LibraryPhase, LibraryShared, Stale};
use crate::model::RequestKey;
use crate::theme::{art_sampling, fill, shaded};
use crate::widgets::cover::crop;
use crate::widgets::framed::{TALL, WIDE};
use pf_client_core::library::ArtKind;
use skia_safe::canvas::SrcRectConstraint;
use skia_safe::{
    image_filters, surfaces, Color, Color4f, Data, Image, ImageInfo, Rect, SamplingOptions,
    TileMode,
};
use std::collections::HashSet;
use std::sync::Arc;

/// Px across a blurred copy: small enough to cost nothing, and [`BLUR`] leaves no detail that a
/// linear filter would show as squares at the size of a window.
const BLURRED_W: i32 = 128;
/// The blur of a blurred copy, in its own px.
const BLUR: f32 = 4.0;
/// The share of its light a blurred copy keeps. White ink of the second rank reads on the copy of
/// a white picture at 4.5:1.
const BLURRED_LIGHT: f32 = 0.32;
/// Pictures the worker has at once. It cannot drop one, so the title in focus never waits behind
/// more than these.
const DECODES: usize = 2;
/// The most px decoded in full: 8K, 133 MB while it lasts. A larger one is left out unless its
/// codec scales it down as it decodes.
const MOST_PIXELS: i64 = 7680 * 4320;

/// A place for one picture of a title.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Place {
    /// Behind a page.
    Wide,
    /// A cover that has opened to the shape of a wide picture.
    Opened,
    /// A tile of a grid or a shelf.
    Cover,
}

/// What a place shows of a title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stands {
    /// The wide picture with the logo on it.
    WideLogo,
    /// The wide picture with the title's name set on it.
    WideName,
    /// The header, which has the name in it.
    Header,
    Cover,
    /// The title's name, set as a cover.
    Name,
}

/// What `place` shows of a title that has the pictures `can` says it has: the first of
/// [`Stands`], in order, that they allow. A cover's place shows nothing wide, and a header is too
/// small for a page. A [`Place::Opened`] place that stands as a cover or a name does not open.
pub(crate) fn stands(place: Place, can: impl Fn(ArtKind) -> bool) -> Stands {
    let wide = place != Place::Cover && can(ArtKind::Wide);
    match place {
        _ if wide && can(ArtKind::Logo) => Stands::WideLogo,
        _ if wide => Stands::WideName,
        Place::Opened if can(ArtKind::Header) => Stands::Header,
        _ if can(ArtKind::Cover) => Stands::Cover,
        _ => Stands::Name,
    }
}

/// A picture, decoded for its place.
#[derive(Clone, Debug)]
pub(crate) struct Picture {
    /// What its place shows of it, and what more of it shows on its way to its other place ([`cut`]). Never
    /// larger than that takes, mips baked. A logo is whole.
    pub(crate) image: Image,
    /// `image` in small, blurred and darkened, to fill the same rect under words and covers. Drawn
    /// with a linear filter it is one image and no blur. A logo has none.
    pub(crate) blurred: Option<Image>,
    /// When it arrived, on the clock of [`TitleArt::sync`], which a painter reads as
    /// [`Look::t`](crate::render::Look::t).
    pub(crate) at: f64,
}

impl PartialEq for Picture {
    fn eq(&self, other: &Picture) -> bool {
        self.image.unique_id() == other.image.unique_id()
    }
}

/// The wide picture of a title in a cover that has opened, and how that says the title's name.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Wide {
    pub(crate) picture: Pic,
    pub(crate) name: Named,
}

/// How a picture says whose it is.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Named {
    /// With the logo on it, once that has come.
    Logo(Option<Pic>),
    /// With the name set on it.
    Set,
    /// The name is in the picture itself.
    Drawn,
}

/// What stands on the line of a title's name, on a page about that title. The logo or the name in type,
/// once it stands there, stays for as long as the page is about the title.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum NameLine {
    /// The name in type: the title has no logo.
    #[default]
    Name,
    /// Nothing: the logo is on its way, and waited for since then, by the console's clock. Before the
    /// page's first frame that is [`f64::INFINITY`].
    Waits(f64),
    Logo(Pic),
    /// The name in type: the logo did not come in [`LOGO_WAITS`]. It is there for the next page.
    Late,
}

impl NameLine {
    /// The line of a page that opens, by what there is of the `logo` then. `Some(None)`: it is on its way.
    pub(crate) fn new(logo: Option<Option<Pic>>) -> NameLine {
        match logo {
            None => NameLine::Name,
            Some(None) => NameLine::Waits(f64::INFINITY),
            Some(Some(logo)) => NameLine::Logo(logo),
        }
    }

    /// Once a frame, with what there is of the `logo` now, `t` the console's clock.
    pub(crate) fn follow(&mut self, logo: Option<Option<Pic>>, t: f64) {
        *self = match (std::mem::take(self), logo) {
            // A logo that stands can come again, for a place of another size.
            (NameLine::Waits(_) | NameLine::Logo(_), Some(Some(logo))) => NameLine::Logo(logo),
            (NameLine::Waits(since), Some(None)) if t - since < LOGO_WAITS => {
                NameLine::Waits(since.min(t))
            }
            (NameLine::Waits(_), _) => NameLine::Late,
            (stands, _) => stands,
        };
    }

    /// The title has a logo, so the line is as high as one gets, whatever stands on it.
    pub(crate) fn high(&self) -> bool {
        *self != NameLine::Name
    }

    pub(crate) fn logo(&self) -> Option<Pic> {
        match self {
            NameLine::Logo(logo) => Some(logo.clone()),
            _ => None,
        }
    }

    /// The `name` as the page has it: nothing while the line is empty.
    pub(crate) fn name(&self, name: &str) -> String {
        match self {
            NameLine::Waits(_) => String::new(),
            _ => name.to_owned(),
        }
    }
}

/// What a page has behind it of the title it is about.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Behind {
    /// The title has no picture: the console's own background.
    #[default]
    Nothing,
    /// A picture is on its way. What was there stays until it has come.
    Waits,
    /// This picture, running out into its blurred copy, and which of the title's it is.
    Picture(Pic, Option<Pic>, ArtKind),
    /// A blurred copy alone, of a picture that is not made for a page.
    Blurred(Pic),
}

type Px = (i32, i32);
/// A title's id, which of its pictures, and the place that it is cut to. A logo is cut to none, and has
/// [`Place::Wide`].
type Key = (String, ArtKind, Place);
/// What the worker gets: the picture's bytes, its place, px, and the shape of its other place ([`cut`]).
type Job = (Key, Arc<[u8]>, Px, Option<f32>);
/// A picture and its blurred copy, on their way from the worker.
type Made = (DecodedPoster, Option<DecodedPoster>);
type Done = (Key, Px, Option<Made>);

/// One picture of a title that is held, in the shape of one place.
struct Slot {
    kind: ArtKind,
    place: Place,
    /// The largest place it was wanted for, px.
    size: Px,
    /// The size [`Self::picture`] was decoded for. With no picture: the title has none.
    answered: Option<Px>,
    picture: Option<Picture>,
    /// The shelf turned live since it was asked for, and a host that was away then may have it.
    again: bool,
}

impl Slot {
    /// It was never answered, or its place has grown since, or it is asked for [`Self::again`].
    fn lacks(&self) -> bool {
        match self.picture {
            Some(_) => self.answered != Some(self.size),
            None => self.again || self.answered.is_none(),
        }
    }

    /// A sharper copy keeps the time of the one it replaces: it does not arrive again.
    fn answer(&mut self, size: Px, made: Option<Made>, t: f64) {
        (self.answered, self.again) = (Some(size), false);
        if let Some((image, blurred)) = made {
            let image = image.into_image();
            let blurred = blurred.map(DecodedPoster::into_image);
            let all = [Some(image.clone()), blurred.clone()];
            crate::kept::upload_soon(all.into_iter().flatten());
            let at = self.picture.as_ref().map_or(t, |p| p.at);
            self.picture = Some(Picture { image, blurred, at });
        }
    }
}

/// The pictures of the few titles that pages draw large, at most [`ArtBudget::wide`] of them. One
/// serves a whole console: a page opened from another then has the title's pictures at once.
pub(crate) struct TitleArt {
    /// Each title held with its pictures, the one wanted last first.
    titles: Vec<(String, Vec<Slot>)>,
    /// What the pages wanted since the last [`Self::sync`].
    wanted: Vec<(Key, Px)>,
    /// The last place behind a page, px.
    page: Px,
    /// The fetch these pictures are from.
    req: RequestKey,
    /// The host itself answered that fetch: its titles are not the cached ones.
    live: bool,
    worker: Worker<Job, Done>,
    /// With the worker.
    decoding: HashSet<Key>,
}

impl Default for TitleArt {
    fn default() -> Self {
        TitleArt {
            titles: Vec::new(),
            wanted: Vec::new(),
            page: (0, 0),
            req: RequestKey::default(),
            live: false,
            worker: Worker::new(|(key, bytes, size, other)| {
                let made = decode(&bytes, key.1, size, other);
                (key, size, made)
            }),
            decoding: HashSet::new(),
        }
    }
}

impl TitleArt {
    /// A page draws title `id`'s picture of `kind` in a place of `size` px. Said every frame, the
    /// title in focus first: past the budget the later titles go without. `size` is that of the
    /// place at rest: each time it grows, the picture is fetched and decoded again.
    pub(crate) fn want(&mut self, id: &str, kind: ArtKind, size: (i32, i32)) {
        self.want_in(Place::Wide, id, kind, size);
    }

    fn want_in(&mut self, place: Place, id: &str, kind: ArtKind, size: Px) {
        if size.0 > 0 && size.1 > 0 {
            self.wanted.push(((id.to_string(), kind, place), size));
        }
    }

    /// The picture, once it has arrived.
    pub(crate) fn get(&self, id: &str, kind: ArtKind) -> Option<&Picture> {
        self.get_in(Place::Wide, id, kind)
    }

    fn get_in(&self, place: Place, id: &str, kind: ArtKind) -> Option<&Picture> {
        let mut own = self.slots(id, kind).filter(|s| s.place == place);
        own.find_map(|s| s.picture.as_ref())
    }

    /// The place behind a page is `size` px large. A cover that opens is told so before a page is: its
    /// picture goes there.
    pub(crate) fn on_page(&mut self, size: Px) {
        if size.0 > 0 && size.1 > 0 {
            self.page = size;
        }
    }

    /// Whether `game` has a picture of `kind`, for [`stands`]: its host names one, and it has not
    /// turned out not to load.
    pub(crate) fn can(&self, game: &LibraryGame, kind: ArtKind) -> bool {
        let none = |s: &Slot| s.picture.is_none() && s.answered.is_some();
        game.art.has(kind) && !self.slots(&game.id, kind).any(none)
    }

    /// Wants what `game`'s cover needs to open `size` px large, with `logo` px for the logo. Said every
    /// frame for the title in focus and then for its neighbours, as [`Self::want`] is.
    pub(crate) fn want_opened(&mut self, game: &LibraryGame, size: Px, logo: Px) {
        let opened = Place::Opened;
        match stands(opened, |kind| self.can(game, kind)) {
            Stands::WideLogo => {
                self.want_in(opened, &game.id, ArtKind::Wide, size);
                self.want(&game.id, ArtKind::Logo, logo);
            }
            Stands::WideName => self.want_in(opened, &game.id, ArtKind::Wide, size),
            Stands::Header => self.want_in(opened, &game.id, ArtKind::Header, size),
            Stands::Cover | Stands::Name => {}
        }
    }

    /// What `game`'s cover opens into, once its picture is here. `None`: it stays closed.
    pub(crate) fn opened(&self, game: &LibraryGame) -> Option<Wide> {
        let pic = |p: &Picture| Pic(p.image.clone());
        let logo = || self.get(&game.id, ArtKind::Logo).map(pic);
        let (kind, name) = match stands(Place::Opened, |kind| self.can(game, kind)) {
            Stands::WideLogo => (ArtKind::Wide, Named::Logo(logo())),
            Stands::WideName => (ArtKind::Wide, Named::Set),
            Stands::Header => (ArtKind::Header, Named::Drawn),
            Stands::Cover | Stands::Name => return None,
        };
        let picture = self.get_in(Place::Opened, &game.id, kind).map(pic)?;
        Some(Wide { picture, name })
    }

    /// Wants what a page about `game` has behind it, in a place of `size` px, and says what is there
    /// of it. A page taller than it is wide has the cover, which is made for that shape. Any other has
    /// the wide picture, and without one the cover's blurred copy. The logo is the page's own to want.
    ///
    /// A page that has no size yet comes over one that has: with a `size` of 0 it is given what that one
    /// would show, and wants nothing.
    pub(crate) fn behind(&mut self, game: &LibraryGame, size: Px) -> Behind {
        self.on_page(size);
        let tall = self.is_tall();
        let kinds = match tall {
            true => [ArtKind::Cover, ArtKind::Wide],
            false => [ArtKind::Wide, ArtKind::Cover],
        };
        let Some(kind) = kinds.into_iter().find(|kind| self.can(game, *kind)) else {
            return Behind::Nothing;
        };
        self.want(&game.id, kind, size);
        let Some(p) = self.get(&game.id, kind) else {
            return Behind::Waits;
        };
        let blurred = p.blurred.clone().map(Pic);
        match (kind, tall, blurred) {
            (ArtKind::Cover, false, Some(blurred)) => Behind::Blurred(blurred),
            (_, _, blurred) => Behind::Picture(Pic(p.image.clone()), blurred, kind),
        }
    }

    /// The last place behind a page was taller than it is wide.
    pub(crate) fn is_tall(&self) -> bool {
        self.page.1 > self.page.0
    }

    /// What is held of title `id`'s picture of `kind`, for each place that wanted it.
    fn slots(&self, id: &str, kind: ArtKind) -> impl Iterator<Item = &Slot> {
        let title = self.titles.iter().filter(move |(title, _)| title == id);
        title
            .flat_map(|(_, slots)| slots)
            .filter(move |s| s.kind == kind)
    }

    /// Take in what was decoded, let go of the titles past `budget`, and ask for what the rest
    /// lack. Once a frame, `t` the console's clock in seconds.
    pub(crate) fn sync(&mut self, shared: &LibraryShared, budget: ArtBudget, t: f64) {
        self.follow(shared.req());
        self.turn(shared);
        let of = |kind, place| move |s: &&mut Slot| (s.kind, s.place) == (kind, place);
        for (key, size, made) in self.worker.done() {
            let title = self.titles.iter_mut().find(|(title, _)| *title == key.0);
            if let Some(slot) = title.and_then(|(_, s)| s.iter_mut().find(of(key.1, key.2))) {
                slot.answer(size, made, t);
            }
            self.decoding.remove(&key);
        }
        // Backwards, so that the title wanted first ends up in front.
        for ((id, kind, place), size) in std::mem::take(&mut self.wanted).into_iter().rev() {
            let at = self.titles.iter().position(|(title, _)| *title == id);
            let mut title = at.map_or_else(|| (id, Vec::new()), |at| self.titles.remove(at));
            match title.1.iter_mut().find(of(kind, place)) {
                Some(s) => s.size = (s.size.0.max(size.0), s.size.1.max(size.1)),
                None => title.1.push(Slot {
                    kind,
                    place,
                    size,
                    answered: None,
                    picture: None,
                    again: false,
                }),
            }
            self.titles.insert(0, title);
        }
        self.titles.truncate(budget.wide);
        let page = self.page;
        let mut lacks = Vec::new();
        for (id, slots) in &mut self.titles {
            for slot in slots.iter_mut().filter(|s| s.lacks()) {
                let key = (id.clone(), slot.kind, slot.place);
                if self.decoding.contains(&key) {
                    continue;
                }
                let other = other_shape(page, slot.kind, slot.place);
                let size = (slot.size.0 as f32, slot.size.1 as f32);
                let takes = [size, keeps(size, other)];
                let room = self.decoding.len() < DECODES;
                let take = || shared.take_picture(id, slot.kind, size);
                match room.then(take).flatten() {
                    Some(Some(bytes)) => {
                        self.decoding.insert(key.clone());
                        self.worker.send((key, bytes, slot.size, other));
                    }
                    // The ask went out before the shelf turned live, so the answer may be old.
                    Some(None) if slot.again && slot.answered.is_none() => {
                        slot.again = false;
                        lacks.push((key.0, key.1, takes));
                    }
                    Some(None) => slot.answer(slot.size, None, t),
                    None => lacks.push((key.0, key.1, takes)),
                }
            }
        }
        if !lacks.is_empty() {
            shared.ask_pictures(lacks);
        }
    }

    /// Another host's list: nothing here is its. The same host asked again may have a picture that
    /// did not load before.
    fn follow(&mut self, req: RequestKey) {
        if req == self.req {
            return;
        }
        if req.host != self.req.host {
            // The worker goes too: what it still decodes is the other host's.
            let wanted = std::mem::take(&mut self.wanted);
            *self = TitleArt {
                wanted,
                ..TitleArt::default()
            };
        }
        for (_, slots) in &mut self.titles {
            slots.retain(|s| s.picture.is_some());
        }
        self.req = req;
    }

    /// A host that was away has answered: what did not load is asked for once more. Until that is
    /// answered, a place shows what it did.
    fn turn(&mut self, shared: &LibraryShared) {
        let shelf = shared.snapshot();
        let live = shelf.phase == LibraryPhase::Ready && shelf.stale == Stale::No;
        if live && !self.live {
            for slot in self.titles.iter_mut().flat_map(|(_, slots)| slots) {
                slot.again = slot.picture.is_none();
            }
        }
        self.live = live;
    }
}

/// The shape of the other place that a picture of `kind` in `place` flies to and comes from: a `page` for
/// one in an open cover, and a cover for one behind a page.
fn other_shape(page: Px, kind: ArtKind, place: Place) -> Option<f32> {
    match (place, kind) {
        (Place::Opened, ArtKind::Wide) if page.1 > 0 => Some(page.0 as f32 / page.1 as f32),
        (Place::Wide, ArtKind::Wide) => Some(WIDE as f32),
        (Place::Wide, ArtKind::Cover) if page.1 > page.0 => Some(TALL as f32),
        _ => None,
    }
}

/// How a picture of `src` px meets a place of `size`: the part of it that is kept, and at which px, no
/// more than it has. A `whole` one fits in the place. Any other fills it, cut evenly on both sides. It
/// keeps what a place of the `other` shape shows too: the picture is cut to each shape between the two on
/// its way, from the copies of both places, which then lie on each other.
fn cut(src: Px, size: Px, other: Option<f32>, whole: bool) -> (Rect, Px) {
    let (iw, ih) = (src.0 as f32, src.1 as f32);
    let s = scale(src, size, whole);
    let (w, h) = keeps((size.0 as f32, size.1 as f32), other);
    let (w, h) = ((w / s).min(iw), (h / s).min(ih));
    let part = Rect::from_xywh((iw - w) / 2.0, (ih - h) / 2.0, w, h);
    let px = |v: f32| (v * s.min(1.0)).round().max(1.0) as i32;
    (part, (px(w), px(h)))
}

/// What a place of `size` px keeps of a picture that fills it: what a place of the `other` shape shows too.
fn keeps((w, h): (f32, f32), other: Option<f32>) -> (f32, f32) {
    other.map_or((w, h), |shape| (w.max(h * shape), h.max(w / shape)))
}

/// What a picture of `src` px is scaled by to fill `size`, or to fit in it `whole`.
fn scale(src: Px, size: Px, whole: bool) -> f32 {
    let x = size.0 as f32 / src.0.max(1) as f32;
    let y = size.1 as f32 / src.1.max(1) as f32;
    if whole {
        x.min(y)
    } else {
        x.max(y)
    }
}

/// Runs on the worker: a stored picture can take a television some hundred ms.
fn decode(bytes: &[u8], kind: ArtKind, size: Px, other: Option<f32>) -> Option<Made> {
    let started = std::time::Instant::now();
    let whole = kind == ArtKind::Logo;
    let data = Data::new_copy(bytes);
    let near = decode_near(&data, |src| {
        let s = scale(src, size, whole).min(1.0);
        let px = |v: i32| (v as f32 * s).round().max(1.0) as i32;
        (px(src.0), px(src.1))
    });
    let stored = near.or_else(|| {
        // Decoded only by the second step, once its size is known to be fit to.
        let img = Image::from_encoded(data)?;
        let pixels = i64::from(img.width()) * i64::from(img.height());
        let fit = pixels <= MOST_PIXELS;
        fit.then(|| img.make_raster_image(None, None)).flatten()
    })?;
    let (part, kept) = cut((stored.width(), stored.height()), size, other, whole);
    let image = draw(&stored, part, kept)?;
    let own = crop(&image, Rect::from_wh(size.0 as f32, size.1 as f32));
    let blurred = (!whole).then(|| blurred(&image, own)).flatten();
    let ms = started.elapsed().as_millis() as u64;
    tracing::debug!(?kind, ms, w = kept.0, h = kept.1, "picture decoded");
    let image = image.with_default_mipmaps().unwrap_or(image);
    Some((
        DecodedPoster::new(image)?,
        blurred.and_then(DecodedPoster::new),
    ))
}

/// How far off whole px a part may lie and still be copied: the sums of [`cut`] are off by less, and a
/// filter that far off changes no pixel by more than its last bit.
const WHOLE: f32 = 1.0 / 1024.0;

/// The `part` of `img` at `size` px. A part that is that size already is copied.
fn draw(img: &Image, part: Rect, size: Px) -> Option<Image> {
    let mut surface = surfaces::raster(&ImageInfo::new_n32_premul(size, None), None, None)?;
    let whole = Rect::from_xywh(
        part.left.round(),
        part.top.round(),
        size.0 as f32,
        size.1 as f32,
    );
    let near = |a: f32, b: f32| (a - b).abs() < WHOLE;
    let at = near(part.left, whole.left) && near(part.top, whole.top);
    let (part, sampling) =
        match at && near(part.right, whole.right) && near(part.bottom, whole.bottom) {
            true => (whole, SamplingOptions::default()),
            false => (part, art_sampling()),
        };
    surface.canvas().draw_image_rect_with_sampling_options(
        img,
        Some((&part, SrcRectConstraint::Strict)),
        Rect::from_wh(size.0 as f32, size.1 as f32),
        sampling,
        &shaded(),
    );
    Some(surface.image_snapshot())
}

/// The `part` of `image` that its place shows as its [`Picture::blurred`]: opaque, whatever the picture is.
fn blurred(image: &Image, part: Rect) -> Option<Image> {
    let own = part.round();
    let w = BLURRED_W.min(own.width());
    let h = (w * own.height() / own.width()).max(1);
    let small = draw(image, part, (w, h))?;
    let mut surface = surfaces::raster(&ImageInfo::new_n32_premul((w, h), None), None, None)?;
    let canvas = surface.canvas();
    canvas.clear(Color::BLACK);
    // Clamped at the picture's own edge: past it there is nothing, which would darken the rim.
    let blur = (BLUR, BLUR);
    let edge = Rect::from_wh(w as f32, h as f32);
    let mut paint = shaded();
    paint.set_image_filter(image_filters::blur(blur, TileMode::Clamp, None, edge));
    canvas.draw_image(&small, (0, 0), Some(&paint));
    canvas.draw_paint(&fill(Color4f {
        a: 1.0 - BLURRED_LIGHT,
        ..Color4f::from(Color::BLACK)
    }));
    Some(surface.image_snapshot())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::art::{art_cache_size, Covers};
    use crate::shell::{gpu_cache_budget, DEFAULT_GPU_CACHE_BYTES, MIN_GPU_CACHE_BYTES};
    use crate::theme::{Frame, Tone};
    use pf_client_core::library::Artwork;
    use ArtKind::{Cover, Header, Logo, Wide};

    const ROOM: Px = (1920, 1080);
    const TV: ArtBudget = ArtBudget::TV;

    /// A PNG of `size`, in upright stripes of `colors`.
    fn png(size: Px, colors: &[Color]) -> Vec<u8> {
        let mut surface = surfaces::raster_n32_premul(size).unwrap();
        let w = size.0 as f32 / colors.len() as f32;
        for (i, &c) in colors.iter().enumerate() {
            let stripe = Rect::from_xywh(i as f32 * w, 0.0, w, size.1 as f32);
            surface.canvas().draw_rect(stripe, &fill(c.into()));
        }
        let png = skia_safe::EncodedImageFormat::PNG;
        let data = surface.image_snapshot().encode(None, png, 100).unwrap();
        data.as_bytes().to_vec()
    }

    fn pixel(img: &Image, at: (i32, i32)) -> Color {
        img.peek_pixels().expect("a raster").get_color(at)
    }

    /// Title `id` with the pictures of `kinds`.
    fn title(id: &str, kinds: &[ArtKind]) -> LibraryGame {
        let url = |kind| kinds.contains(&kind).then(|| format!("/{id}"));
        LibraryGame {
            id: id.into(),
            art: Artwork {
                portrait: url(Cover),
                hero: url(Wide),
                logo: url(Logo),
                header: url(Header),
            },
            ..Default::default()
        }
    }

    /// One frame at `t` of a page that draws the wide pictures of `ids` over a window.
    fn frame(art: &mut TitleArt, shared: &LibraryShared, ids: &[&str], t: f64) {
        for id in ids {
            art.want(id, Wide, ROOM);
        }
        art.sync(shared, TV, t);
    }

    /// Answers each ask with `bytes`, and says how many there were.
    fn serve(shared: &LibraryShared, bytes: Option<&[u8]>) -> usize {
        let asks = shared.take_picture_asks();
        for (id, kind) in &asks {
            shared.push_picture(id, *kind, bytes.map(<[u8]>::to_vec));
        }
        asks.len()
    }

    /// What a title has, and what each place shows of it: a page, an opened cover, a cover.
    #[test]
    fn a_place_falls_back_in_order() {
        use Stands::{Name, WideLogo, WideName};
        let table: [(&[ArtKind], [Stands; 3]); 9] = [
            (
                &[Cover, Wide, Header, Logo],
                [WideLogo, WideLogo, Stands::Cover],
            ),
            (&[Cover, Wide, Header], [WideName, WideName, Stands::Cover]),
            (&[Wide], [WideName, WideName, Name]),
            (
                &[Cover, Header, Logo],
                [Stands::Cover, Stands::Header, Stands::Cover],
            ),
            (&[Header], [Name, Stands::Header, Name]),
            (&[Cover, Logo], [Stands::Cover; 3]),
            (&[Cover], [Stands::Cover; 3]),
            (&[Logo], [Name; 3]),
            (&[], [Name; 3]),
        ];
        for (has, shows) in table {
            let places = [Place::Wide, Place::Opened, Place::Cover];
            let now = places.map(|p| stands(p, |kind| has.contains(&kind)));
            assert_eq!(now, shows, "{has:?}");
        }
    }

    /// A cover opens once its wide picture is here, and its logo may come later. One whose wide picture
    /// does not load opens into its header, with no logo and no name on that.
    #[test]
    fn a_cover_opens_once_its_wide_picture_is_here() {
        let game = title("a", &[Cover, Wide, Header, Logo]);
        let (red, wide) = (png((40, 20), &[Color::RED]), (426, 240));
        let step = |art: &mut TitleArt, shared: &LibraryShared, has: &[ArtKind]| {
            art.want_opened(&game, wide, (190, 100));
            art.sync(shared, TV, 0.0);
            for (id, kind) in shared.take_picture_asks() {
                if has.contains(&kind) {
                    shared.push_picture(&id, kind, Some(red.clone()));
                } else if kind == Wide {
                    shared.push_picture(&id, kind, None);
                }
            }
        };
        let run = |has: &[ArtKind]| {
            let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
            assert_eq!(art.opened(&game), None);
            (0..5).for_each(|_| step(&mut art, &shared, has));
            art.opened(&game).map(|w| w.name)
        };
        assert_eq!(run(&[Logo, Header]), Some(Named::Drawn));
        assert_eq!(run(&[Wide]), Some(Named::Logo(None)), "that is on its way");
        assert!(matches!(run(&[Wide, Logo]), Some(Named::Logo(Some(_)))));
        assert_eq!(run(&[]), None);
        let bare = title("a", &[Cover, Logo]);
        let mut art = TitleArt::default();
        art.want_opened(&bare, wide, (190, 100));
        assert!(art.wanted.is_empty() && art.opened(&bare).is_none());
    }

    /// A page and an opened cover are of two shapes, and each has the picture at its own size, with what the
    /// other shows more of it. The one that the page asks for later changes nothing on the cover.
    #[test]
    fn each_place_has_the_picture_in_its_own_shape() {
        let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
        let game = title("a", &[Cover, Wide]);
        let bytes = png((1920, 1080), &[Color::RED, Color::BLUE]);
        let mut run = |page: bool| {
            for _ in 0..4 {
                art.want_opened(&game, (426, 240), (190, 100));
                if page {
                    art.behind(&game, (1280, 600));
                }
                art.sync(&shared, TV, 0.0);
                serve(&shared, Some(&bytes));
            }
            let size = |p: &Pic| (p.0.width(), p.0.height());
            let page = match art.behind(&game, (1280, 600)) {
                Behind::Picture(p, ..) => Some(size(&p)),
                _ => None,
            };
            (art.opened(&game).map(|w| w.picture), page)
        };
        let (cover, none) = run(false);
        assert_eq!(none, None, "the page has no other place's picture");
        let there = |p: &Pic| (p.0.width(), p.0.height());
        assert_eq!(cover.as_ref().map(there), Some((426, 240)));
        assert_eq!(run(true), (cover, Some((1280, 720))));
    }

    /// An ask says what the place that takes its answer shows of the picture, and an answer of that size is
    /// kept px for px. A second place that waits is told of once the first has taken its own.
    #[test]
    fn an_ask_says_how_large_its_picture_is_drawn() {
        let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
        let game = title("a", &[Cover, Wide]);
        let mut said = Vec::new();
        for _ in 0..6 {
            art.want_opened(&game, (426, 240), (190, 100));
            art.behind(&game, (1280, 540));
            art.sync(&shared, TV, 0.0);
            if let Some([_, keeps]) = shared.picture_size("a", Wide) {
                let px = (keeps.0 as i32, keeps.1 as i32);
                said.push(px);
                serve(&shared, Some(&png(px, &[Color::RED, Color::BLUE])));
            }
        }
        assert_eq!(said, [(1280, 720), (568, 240)]);
        let px = |place| {
            art.get_in(place, "a", Wide)
                .map(|p| (p.image.width(), p.image.height()))
        };
        assert_eq!(
            [px(Place::Wide), px(Place::Opened)],
            [Some((1280, 720)), Some((568, 240))]
        );
    }

    /// A picture that was made for a smaller place is not shown soft: a place that grew meanwhile asks for
    /// its own. A shell that read no size sent all there is, and is asked no more.
    #[test]
    fn a_picture_made_for_a_smaller_place_is_asked_for_again() {
        let run = |reads: bool| {
            let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
            // The shell answers at once, and the place has grown when the console takes the answer.
            [(320, 180), (640, 360), (640, 360), (640, 360)].map(|size| {
                for _ in 0..2 {
                    art.want("a", Wide, size);
                    art.sync(&shared, TV, 0.0);
                }
                let asks = shared.take_picture_asks().len();
                if asks > 0 {
                    let read = reads.then(|| shared.picture_size("a", Wide)).flatten();
                    let px = read.map_or((320, 180), |[(w, h), _]| (w as i32, h as i32));
                    shared.push_picture("a", Wide, Some(png(px, &[Color::RED])));
                }
                (asks, art.get("a", Wide).map(|p| p.image.width()))
            })
        };
        let (small, own) = ((0, Some(320)), (0, Some(640)));
        assert_eq!(run(true), [(1, None), (1, None), own, own]);
        assert_eq!(run(false), [(1, None), small, small, small]);
    }

    /// On its way from an open cover to a page the picture is drawn from both decoded copies, cut to each
    /// shape between the two. Both then show the same part of it, whatever its own shape is, so nothing
    /// steps where the one gives way to the other.
    #[test]
    fn both_copies_show_the_same_part_on_the_way() {
        let (cover, wide) = ((426, 240), WIDE as f32);
        for page in [(1280, 600), (1422, 600), (900, 600)] {
            let shape = page.0 as f32 / page.1 as f32;
            for src in [(1920, 1080), (1920, 620), (1500, 1000), (2000, 1000)] {
                let kept = |size: Px, other: f32| {
                    let (part, px) = cut(src, size, Some(other), false);
                    (
                        part,
                        surfaces::raster_n32_premul(px).unwrap().image_snapshot(),
                    )
                };
                let copies = [kept(cover, shape), kept(page, wide)];
                for i in 0..=4 {
                    let at = wide + (shape - wide) * i as f32 / 4.0;
                    let [a, b] = copies.each_ref().map(|(part, copy)| {
                        let shown = crop(copy, Rect::from_wh(at, 1.0));
                        let of = |v: f32, px: i32, all: f32| v / px as f32 * all;
                        [
                            part.left + of(shown.left, copy.width(), part.width()),
                            part.top + of(shown.top, copy.height(), part.height()),
                            of(shown.width(), copy.width(), part.width()),
                            of(shown.height(), copy.height(), part.height()),
                        ]
                    });
                    let off = a.iter().zip(b).map(|(a, b)| (a - b).abs());
                    let off = off.fold(0.0, f32::max) / src.0 as f32;
                    assert!(off < 0.004, "{page:?} {src:?} {at}: {a:?} {b:?}");
                }
            }
        }
    }

    /// A picture is drawn once in the frame after it came, in one pixel of what shows, and its blurred
    /// copy after it.
    #[test]
    fn a_picture_that_came_is_drawn_once_before_its_page() {
        let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
        let bytes = png((1920, 1080), &[Color::RED]);
        for _ in 0..4 {
            art.behind(&title("a", &[Wide]), (1280, 600));
            art.sync(&shared, TV, 0.0);
            serve(&shared, Some(&bytes));
        }
        let drawn = || {
            let mut surface = surfaces::raster_n32_premul((40, 40)).unwrap();
            // As a side of a split window has it.
            let part = Rect::from_xywh(20.0, 0.0, 20.0, 40.0);
            surface.canvas().clip_rect(part, None, None);
            crate::kept::upload(surface.canvas());
            let shot = surface.image_snapshot();
            let all = (0..40).flat_map(|x| (0..40).map(move |y| (x, y)));
            all.filter(|at| pixel(&shot, *at).a() > 0).count()
        };
        assert_eq!([drawn(), drawn()], [1, 0]);
    }

    /// A title has a cover while its host names one, until that turns out not to decode.
    #[test]
    fn a_cover_that_does_not_decode_is_none() {
        let (mut covers, shared) = (super::super::Covers::default(), LibraryShared::default());
        let games = [title("a", &[Cover])];
        assert!(covers.pictured(&games[0]));
        assert!(!covers.pictured(&title("b", &[Logo])));
        shared.push_art("a".into(), b"no picture".to_vec());
        for _ in 0..400 {
            covers.sync(&shared, "", &games, &[0]);
            if !covers.pictured(&games[0]) {
                assert!(covers.shown().get("a").is_none());
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("it still counts as one");
    }

    /// A page has the title's wide picture behind it, else its cover blurred, else nothing. A tall
    /// page has the cover itself.
    #[test]
    fn a_page_has_the_picture_made_for_its_shape_behind_it() {
        let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
        let red = png((60, 90), &[Color::RED]);
        shared.push_art("a".into(), red.clone());
        let mut run = |kinds: &[ArtKind], size: Px| {
            let game = title("a", kinds);
            for _ in 0..4 {
                art.behind(&game, size);
                art.sync(&shared, TV, 0.0);
                serve(&shared, Some(&red));
            }
            art.behind(&game, size)
        };
        let whole = |b: &Behind| matches!(b, Behind::Picture(_, Some(_), _));
        assert!(whole(&run(&[Cover, Wide], (160, 90))));
        assert!(matches!(run(&[Cover], (160, 90)), Behind::Blurred(_)));
        assert!(whole(&run(&[Cover, Wide], (90, 160))));
        assert_eq!(run(&[Logo], (160, 90)), Behind::Nothing);
        let game = title("new", &[Wide]);
        assert_eq!(art.behind(&game, (160, 90)), Behind::Waits);
    }

    /// A title with four pictures, one with a cover only and one with none, by what their host
    /// names. The host serves a hero as the wide picture and, for a cover, whichever loads.
    #[test]
    fn a_title_stands_by_what_its_host_names() {
        let art = TitleArt::default();
        let on = |json: &str| {
            let game = LibraryGame {
                art: serde_json::from_str(json).unwrap(),
                ..title("a", &[])
            };
            let places = [Place::Wide, Place::Opened, Place::Cover];
            places.map(|p| stands(p, |kind| art.can(&game, kind)))
        };
        let four = r#"{"portrait":"/p","hero":"/h","logo":"/l","header":"/w"}"#;
        let wide = Stands::WideLogo;
        assert_eq!(on(four), [wide, wide, Stands::Cover]);
        assert_eq!(on(r#"{"portrait":"/p"}"#), [Stands::Cover; 3]);
        let header = [Stands::Cover, Stands::Header, Stands::Cover];
        assert_eq!(on(r#"{"header":"/w"}"#), header);
        assert_eq!(on("{}"), [Stands::Name; 3]);
    }

    /// A picture that the host names and does not have, or that is no picture, gives its place to
    /// the next thing. It is asked for once, and again when the host is asked for its list again.
    #[test]
    fn a_picture_that_does_not_load_gives_way() {
        let game = title("a", &[Cover, Wide, Logo]);
        for bytes in [None, Some(&b"no picture"[..])] {
            let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
            frame(&mut art, &shared, &["a"], 0.0);
            let now = |art: &TitleArt| stands(Place::Wide, |kind| art.can(&game, kind));
            assert_eq!(now(&art), Stands::WideLogo, "on its way");
            assert_eq!(serve(&shared, bytes), 1);
            for _ in 0..3 {
                frame(&mut art, &shared, &["a"], 0.0);
            }
            assert_eq!(now(&art), Stands::Cover);
            assert_eq!(serve(&shared, bytes), 0, "asked again");

            shared.begin(&RequestKey::new(""));
            frame(&mut art, &shared, &["a"], 0.0);
            assert_eq!(serve(&shared, bytes), 1, "a new list is a new chance");
        }
    }

    /// A stored picture is cut to its place and kept no larger than it, and one that is smaller
    /// is not enlarged. The logo keeps its shape and has no blurred copy.
    #[test]
    fn a_picture_is_kept_at_the_size_of_its_place() {
        let kept = |src: Px, kind, size| {
            let bytes = png(src, &[Color::RED, Color::GREEN, Color::BLUE]);
            let (image, blurred) = decode(&bytes, kind, size, None).expect("decodes");
            let image = image.into_image();
            assert!(image.has_mipmaps() && !image.is_lazy_generated());
            assert_eq!(pixel(&image, (image.width() / 2, 1)), Color::GREEN);
            let blurred = blurred.map(|b| b.into_image());
            let px = |i: &Image| (i.width(), i.height());
            (px(&image), blurred.as_ref().map(px))
        };
        let size = (400, 300);
        assert_eq!(kept((1600, 600), Wide, size), (size, Some((128, 96))));
        assert_eq!(kept((600, 1800), Cover, size), (size, Some((128, 96))));
        assert_eq!(kept((99, 45), Wide, size), ((60, 45), Some((60, 45))));
        assert_eq!(kept((1200, 300), Logo, size), ((400, 100), None));
        assert_eq!(kept((90, 30), Logo, size), ((90, 30), None));

        let stripes = png((300, 100), &[Color::RED, Color::GREEN, Color::BLUE]);
        let (cut, _) = decode(&stripes, Wide, (98, 98), None).unwrap();
        let cut = cut.into_image();
        assert_eq!(pixel(&cut, (0, 50)), Color::GREEN, "cut on both sides");
        assert_eq!(pixel(&cut, (97, 50)), Color::GREEN);
    }

    /// A picture whose part is its own size already comes through as it is, also where the sum of its
    /// place is off by the last bit of a float. Half a px off, it is filtered.
    #[test]
    fn a_picture_at_its_size_is_copied() {
        let png = png(
            (64, 48),
            &[Color::RED, Color::GREEN, Color::BLUE, Color::WHITE],
        );
        let img = Image::from_encoded(Data::new_copy(&png)).unwrap();
        let img = img.make_raster_image(None, None).unwrap();
        let own: Vec<_> = (16..48).map(|x| pixel(&img, (x, 5))).collect();
        let row = |x: f32| {
            let drawn = draw(&img, Rect::from_xywh(x, 8.0, 32.0, 32.0), (32, 32)).unwrap();
            (0..32).map(|x| pixel(&drawn, (x, 5))).collect::<Vec<_>>()
        };
        assert_eq!(row(16.0), own);
        assert_eq!(row(16.0 + 1e-4), own);
        assert_ne!(row(16.5), own);
    }

    /// The blurred copy of the palest picture still has words on it: opaque, and as dark at its rim as in
    /// its middle, with 4.5:1 to ink of the second rank. What was an edge is a slope.
    #[test]
    fn a_blurred_copy_is_dark_and_soft() {
        let of = |colors: &[Color]| {
            let (_, blurred) = decode(&png((640, 360), colors), Wide, (640, 360), None).unwrap();
            blurred.expect("a wide picture has one").into_image()
        };
        let white = of(&[Color::WHITE]);
        for at in [(0, 0), (127, 71), (64, 36), (0, 36)] {
            let c = Color4f::from(pixel(&white, at));
            assert_eq!(c.a, 1.0);
            assert!((c.r - BLURRED_LIGHT).abs() < 0.01, "{c:?} at {at:?}");
        }
        let lum = |v: f32| ((v + 0.055) / 1.055).powf(2.4) + 0.05;
        let ink = Frame::default().ink(Tone::SECOND);
        let word = ink.r * ink.a + BLURRED_LIGHT * (1.0 - ink.a);
        assert!(lum(word) / lum(BLURRED_LIGHT) >= 4.5);

        let split = of(&[Color::BLACK, Color::WHITE]);
        let row: Vec<u8> = (0..128).map(|x| pixel(&split, (x, 36)).r()).collect();
        assert!(row.is_sorted(), "from dark to light");
        let step = row.windows(2).map(|w| w[1] - w[0]).max();
        assert!(step < Some(12), "a step of {step:?} shows");
    }

    /// However many titles the focus passes, a page holds its budget of them: the last ones, and no
    /// more bytes than so many windows.
    #[test]
    fn wide_pictures_stay_in_their_bound() {
        let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
        let bytes = png((2400, 1350), &[Color::RED, Color::BLUE]);
        let ids: Vec<String> = (0..10).map(|i| format!("g{i}")).collect();
        for id in &ids {
            for _ in 0..3 {
                frame(&mut art, &shared, &[id.as_str()], 0.0);
                serve(&shared, Some(&bytes));
            }
            assert!(art.get(id, Wide).is_some(), "{id} arrived");
            assert!(art.titles.len() <= TV.wide);
        }
        let held: Vec<&Picture> = ids.iter().filter_map(|id| art.get(id, Wide)).collect();
        assert_eq!(held.len(), TV.wide);
        assert!(art.get("g9", Wide).is_some() && art.get("g0", Wide).is_none());
        let bytes = |i: &Image| i.image_info().compute_min_byte_size();
        let all = held.iter().map(|p| bytes(&p.image)).sum::<usize>();
        assert_eq!(all, TV.wide * (ROOM.0 * ROOM.1 * 4) as usize);
        let blurred = held.iter().filter_map(|p| p.blurred.as_ref());
        assert!(blurred.map(bytes).sum::<usize>() < 128 << 10);
    }

    /// A page that draws more titles than the budget gets the first it names, and the rest are not
    /// fetched over and over.
    #[test]
    fn past_the_budget_the_first_wanted_win() {
        let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
        let bytes = png((320, 180), &[Color::RED]);
        let ids = ["focus", "left", "right", "far", "farther"];
        let mut asked = 0;
        for _ in 0..12 {
            frame(&mut art, &shared, &ids, 0.0);
            asked += serve(&shared, Some(&bytes));
        }
        let held = ids.map(|id| art.get(id, Wide).is_some());
        assert_eq!(held, [true, true, true, false, false]);
        assert_eq!(asked, TV.wide);
    }

    /// Home as a picture on the GPU, the fullest page: two wide pictures while one gives way to the
    /// other, their blurred copies, a row of covers and two targets, in the budget a television has at 1080p
    /// and in the desktop's at 1440p and 4K.
    #[test]
    fn a_page_with_a_wide_picture_fits_the_gpu_budget() {
        let bytes = |(w, h): Px| (w as usize) * (h as usize) * 4;
        let mips = |size: Px| bytes(size) * 4 / 3;
        let desktop = |k| gpu_cache_budget(DEFAULT_GPU_CACHE_BYTES, [k]);
        for (window, budget) in [
            (ROOM, MIN_GPU_CACHE_BYTES),
            ((2560, 1440), desktop(1.8)),
            ((3840, 2160), desktop(2.7)),
        ] {
            let cover = art_cache_size((1000, 1500), f64::from(window.1) / 800.0);
            let blurred = 2 * bytes((BLURRED_W, BLURRED_W));
            let need = 2 * mips(window) + blurred + 12 * mips(cover) + 2 * bytes(window);
            assert!(need < budget, "{window:?}: {} MB", need >> 20);
        }
    }

    /// A painter learns when a picture came. One decoded anew for a place that grew is the same
    /// picture, sharper: it does not come again. A larger place alone asks for it.
    #[test]
    fn a_picture_says_when_it_arrived() {
        let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
        let bytes = png((800, 450), &[Color::RED]);
        let mut at = |size: Px, t: f64| {
            for _ in 0..3 {
                art.want("a", Wide, size);
                art.sync(&shared, TV, t);
                serve(&shared, Some(&bytes));
            }
            let p = art.get("a", Wide).expect("arrived");
            (p.at, p.image.width())
        };
        assert_eq!(at((320, 180), 7.0), (7.0, 320));
        assert_eq!(at((160, 90), 8.0), (7.0, 320), "kept for a smaller place");
        assert_eq!(at((640, 360), 9.0), (7.0, 640));
    }

    /// Another host's list drops every picture, also one that its worker still has.
    #[test]
    fn another_hosts_titles_keep_no_picture() {
        let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
        let bytes = png((320, 180), &[Color::RED]);
        shared.begin(&RequestKey::new("one"));
        frame(&mut art, &shared, &["a", "b"], 0.0);
        shared.push_picture("a", Wide, Some(bytes.clone()));
        frame(&mut art, &shared, &["a", "b"], 0.0);
        frame(&mut art, &shared, &["a", "b"], 0.0);
        assert!(art.get("a", Wide).is_some());
        shared.push_picture("b", Wide, Some(bytes));
        frame(&mut art, &shared, &["a", "b"], 0.0);
        assert!(!art.decoding.is_empty(), "b is with the worker");
        shared.begin(&RequestKey::new("two"));
        frame(&mut art, &shared, &["a", "b"], 0.0);
        frame(&mut art, &shared, &["a", "b"], 0.0);
        assert!(["a", "b"].iter().all(|id| art.get(id, Wide).is_none()));
        assert_eq!(shared.take_picture_asks().len(), 2, "asked of the new host");
    }

    /// A shelf shown from the cache has no picture of a host that is away. Once the host answers,
    /// each that did not load is asked for once more, also one whose ask was out at that moment. A
    /// picture that did load stays. One that still does not load waits for the next such turn.
    #[test]
    fn what_did_not_load_is_asked_for_again_once_the_host_answers() {
        let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
        let bytes = png((320, 180), &[Color::RED]);
        let req = RequestKey::new("host");
        let ids = ["kept", "failed", "out"];
        let games = || ids.map(|id| title(id, &[Wide])).to_vec();
        let mut frame = || {
            frame(&mut art, &shared, &ids, 0.0);
            ids.map(|id| art.get(id, Wide).is_some())
        };
        let asks = || shared.take_picture_asks().into_iter().map(|(id, _)| id);
        let answer = |id: &str, bytes: Option<&Vec<u8>>| {
            shared.push_picture(id, Wide, bytes.cloned());
        };

        shared.begin(&req);
        shared.set_games_cached(&req, games());
        frame();
        assert!(asks().eq(ids));
        answer("kept", Some(&bytes));
        answer("failed", None);
        (0..3).for_each(|_| _ = frame());
        assert_eq!(frame(), [true, false, false]);
        assert_eq!(asks().count(), 0, "the host is still away");

        shared.set_games(&req, games());
        frame();
        assert!(asks().eq(["failed"]), "the other is still out");
        answer("failed", None);
        answer("out", None);
        frame();
        assert!(asks().eq(["out"]), "asked before the host was up");
        answer("out", Some(&bytes));
        (0..3).for_each(|_| _ = frame());
        assert_eq!(frame(), [true, false, true]);
        shared.set_games(&req, games());
        frame();
        assert_eq!(asks().count(), 0, "a list that changes is no turn");

        shared.set_games_cached(&req, games());
        frame();
        shared.set_games(&req, games());
        frame();
        assert!(asks().eq(["failed"]));
        answer("failed", Some(&bytes));
        (0..3).for_each(|_| _ = frame());
        assert_eq!(frame(), [true; 3]);
    }

    /// A title with nothing wide: its cover, whose bytes the shelf has, gives the blurred copy.
    #[test]
    fn a_cover_gives_a_blurred_copy_without_an_ask() {
        let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
        shared.push_art("a".into(), png((300, 450), &[Color::RED]));
        for _ in 0..2 {
            art.want("a", Cover, ROOM);
            art.sync(&shared, TV, 0.0);
        }
        assert!(art.get("a", Cover).is_some_and(|p| p.blurred.is_some()));
        assert!(shared.take_picture_asks().is_empty());
        assert_eq!(shared.art_for(["a"], 1).len(), 1, "the shelf's bytes stay");
    }

    /// A cover its screen waited for says when it came. One that another screen had was there.
    #[test]
    fn a_cover_says_when_it_arrived() {
        let shared = LibraryShared::default();
        shared.push_art("came".into(), png((60, 90), &[Color::RED]));
        let games = [title("came", &[Cover])];
        let page = |t: f64| {
            let mut covers = Covers {
                t,
                ..Covers::default()
            };
            covers.place(&[0], 1);
            covers.sync(&shared, "aa", &games, &[0]);
            covers.sync(&shared, "aa", &games, &[0]);
            assert!(covers.art.contains_key("came"));
            covers.came.get("came").copied()
        };
        assert_eq!(page(5.0), Some(5.0));
        assert_eq!(page(6.0), None, "a second screen on this host");
    }

    /// A shell that hands on the host's own bytes and reads no [`LibraryShared::picture_size`]. Every
    /// place that waits has one ask of its own, the most wanted first, and one decode. An empty answer
    /// is asked for no more, and an answer for the host before is nobody's.
    #[test]
    fn a_shell_that_reads_no_size_is_asked_once_for_each_place() {
        let game = title("a", &[Cover, Wide, Logo]);
        let bytes = png((1920, 1080), &[Color::RED, Color::BLUE]);
        // Each letter is a frame, and an answer comes one frame after its ask. The title has an open
        // `c`over, a `p`age or `b`oth. `g` is both on a larger page, `n` both on a new host.
        let run = |frames: &str, has: bool| {
            let (mut art, shared) = (TitleArt::default(), LibraryShared::default());
            shared.begin(&RequestKey::new("one"));
            let (mut asks, mut made) = (shared.take_picture_asks(), HashSet::new());
            let said = frames.chars().map(|at| {
                if at == 'n' {
                    shared.begin(&RequestKey::new("two"));
                }
                for (id, kind) in asks.drain(..) {
                    shared.push_picture(&id, kind, has.then(|| bytes.clone()));
                }
                if at != 'p' {
                    art.want_opened(&game, (426, 240), (190, 100));
                }
                if at != 'c' {
                    let grown = if at == 'g' { (1920, 810) } else { (1280, 540) };
                    art.behind(&game, grown);
                }
                art.sync(&shared, TV, 0.0);
                let held = art.titles.iter().flat_map(|(_, slots)| slots);
                made.extend(held.filter_map(|s| Some(s.picture.as_ref()?.image.unique_id())));
                asks = shared.take_picture_asks();
                match asks[..] {
                    [] => "-".to_owned(),
                    _ => asks.iter().map(|(_, kind)| format!("{kind:?}")).collect(),
                }
            });
            (said.collect::<Vec<_>>().join(" "), made.len())
        };
        let table = [
            ("ppppp", true, "Wide - - - -", 1),
            ("bbbbb", true, "WideLogo Wide - - -", 3),
            ("cbbbb", true, "LogoWide Wide - - -", 3),
            ("cccbbbb", true, "LogoWide - - Wide - - -", 3),
            ("pbbbb", true, "Wide LogoWide - - -", 3),
            ("pppbbbb", true, "Wide - - LogoWide - - -", 3),
            ("bnbbbb", true, "WideLogo WideLogo Wide - - -", 3),
            (
                "bbbbbnbbbb",
                true,
                "WideLogo Wide - - - WideLogo Wide - - -",
                6,
            ),
            ("bbbbbggg", true, "WideLogo Wide - - - Wide - -", 4),
            ("bgggg", true, "WideLogo Wide - - -", 3),
            ("bbbbb", false, "WideLogo Wide - - -", 0),
        ];
        for (frames, has, asks, decodes) in table {
            assert_eq!(run(frames, has), (asks.into(), decodes), "{frames} {has}");
        }
    }
}
