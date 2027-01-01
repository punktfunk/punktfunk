//! A picture that two pages share flies from the one to the other ([`super::Attr::FliesAs`]). While
//! one page takes the place of the other the tree has the picture once, on its way from where the one
//! that leaves had it to where the one that comes has it. Neither draws its own copy.
//!
//! A cover is drawn as a part of the page that lies over the other, in the turn of that one's own copy:
//! over all of the lower page, and under the words that stand on it. Once that page is gone it is over
//! everything. A picture that is the ground of its page, which is one with the shade on it
//! ([`super::Attr::FadesWhole`]), is drawn in each page that has it, in the turn of that one's own copy.
//! So it is under the shade and the words of all of them, and is never over everything.
//!
//! [`Tree::leave`] writes down where the page that leaves shows its pictures. Once the other page is
//! laid out, [`Tree::fly`] looks for the same keys in it and has a [`Flight`] for each that it finds.
//! A flight keeps where it is and how fast it goes, and only its goal changes: so it goes on from
//! there when it is sent back, or to a third page.
//!
//! The key is the name of one image, not of the title that it is of: a cover and a wide picture have two.
//! The places can be of two shapes. On the way the picture fills the rect that it has and is cut to that,
//! as it is where it stands, so nothing of it is stretched. A title's name and the line under it fly as its
//! picture does ([`super::Painter::is_words`]). A cover draws both itself, so each has a node there that
//! only keeps its place, and the cover leaves out what is in the air ([`Lends`]).
//!
//! Words do not fly over a page's buttons ([`super::Attr::KeepsClear`]): they fade out in the one place and
//! then in at the other ([`Tree::words_that_fade`]).

use super::motion::{stands, Moved};
use super::tree::{Kind, Scope, Tree};
use super::{Axis, Look, Mounted, Painted, ScopeKey};
use crate::anim::{springs, Spring, TRAY_C, TRAY_K};
use crate::theme::{save_layer_as, Fonts, Frame, W};
use skia_safe::{BlendMode, Canvas, Picture, PictureRecorder, RRect, Rect};
use std::cell::OnceCell;
use taffy::{NodeId, TraversePartialTree};

/// The left, top, right and bottom side of a picture on screen, and its corner, px.
type Place = [f64; 5];

/// The keys of a title's name, of the line under it and of its wide picture ([`super::Attr::Lends`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Lends(pub(crate) [String; 3]);

/// Which of those are in the `air`.
pub(super) fn lent(air: &[Flight], lends: Option<&Lends>) -> [bool; 3] {
    let flies = |key: &String| air.iter().any(|f| f.key == *key);
    lends.map_or([false; 3], |Lends(keys)| keys.each_ref().map(flies))
}

#[derive(Default)]
pub(super) struct Flights {
    /// [`Tree::share_pictures`]
    shared: bool,
    /// The key, the place and the drawing of each picture on the pages that leave from this frame on.
    noted: Vec<(String, Place, Drawing)>,
    /// The page that comes from this frame on.
    comes: Option<ScopeKey>,
    pub(super) air: Vec<Flight>,
}

/// What it is drawn with: the frame, and the one for what stands on a dark plate.
type With<'a> = ([&'a Frame; 2], &'a Fonts);

/// A picture on its way.
pub(super) struct Flight {
    key: String,
    now: [Spring; 5],
    /// Where the page that it goes to has it.
    goal: Place,
    /// What the pages draw of it, each over the ones before.
    drawings: Vec<Drawing>,
    /// The page that lay over the other as it was last sent.
    over: Option<ScopeKey>,
    /// The nodes in whose turn it is drawn, of the lowest page first. Without one it is over everything.
    turns: Vec<NodeId>,
    /// The one of them that it is whole for while a layer around that fades, and each node around it up to
    /// the page's root.
    around: Vec<NodeId>,
    /// No page has a place for it any more: it goes on to its last one and fades out.
    lost: bool,
    /// It does not go: it fades out where it is, and then in at its goal ([`Tree::words_that_fade`]).
    fades: bool,
    strength: Spring,
    /// What this frame draws of it, which it can draw twice ([`super::Attr::FadesWhole`]).
    drawn: OnceCell<Picture>,
}

/// What one page draws of a picture. The painter and its look are the last ones that the page had,
/// also once that is gone.
struct Drawing {
    page: ScopeKey,
    node: NodeId,
    painted: Painted,
    look: Look<'static>,
    /// How large its node is in its page, px, and what it says there ([`super::Painter::says`]).
    own: (f32, f32),
    says: Option<(String, Option<W>)>,
    /// Its node stands on what is dark on every palette ([`super::Attr::Dark`]).
    dark: bool,
    /// It is the ground of its page ([`Tree::is_ground`]).
    ground: bool,
    /// How much of it shows over the ones before, 0–1, and whether it goes to 1.
    there: Spring,
    stays: bool,
}

impl Flight {
    /// `drawing` in the air, where its page has it.
    fn new(key: String, at: Place, drawing: Drawing) -> Flight {
        let there = Spring::rest(1.0);
        Flight {
            key,
            now: at.map(Spring::rest),
            goal: at,
            drawings: vec![Drawing { there, ..drawing }],
            over: None,
            turns: Vec::new(),
            around: Vec::new(),
            lost: false,
            fades: false,
            strength: Spring::rest(1.0),
            drawn: OnceCell::new(),
        }
    }

    /// The drawing of the page that it goes to.
    fn to(&self) -> &Drawing {
        let to = self.drawings.iter().rfind(|d| d.stays);
        to.expect("a drawing that stays")
    }

    /// How strong drawing `i` is, 0–1. A picture goes over into the next one. Of two lines of words the one
    /// is gone before the other shows: nobody can read both in one place. The same words in two weights turn
    /// from the one into the other all the way, and the two add up to 1.
    fn shown(&self, i: usize) -> f64 {
        let (d, there) = (&self.drawings[i], self.drawings[i].there.pos);
        if !d.painted.painter.is_words() {
            return there;
        }
        let text = |d: &Drawing| d.says.as_ref().map(|says| says.0.clone());
        let turns =
            |other: &Drawing| !self.fades && text(d).is_some_and(|t| Some(t) == text(other));
        let comes = match self.drawings[..i].iter().any(turns) {
            true => there,
            false => (2.0 * there - 1.0).max(0.0),
        };
        let over = self.drawings[i + 1..].iter().map(|o| match turns(o) {
            true => 1.0 - o.there.pos,
            false => (1.0 - 2.0 * o.there.pos).max(0.0),
        });
        comes * over.product::<f64>()
    }

    /// Where it is drawn in this frame. The spring of a side runs past its goal, and nothing is
    /// narrower than nothing.
    pub(super) fn rect(&self) -> Rect {
        let [left, top, right, bottom, _] = self.now.map(|side| side.pos as f32);
        Rect::from_ltrb(left, top, right.max(left), bottom.max(top))
    }

    /// How far it is there where it would stand at `place`, 0–1: not at all from a tenth of its width away.
    fn there(&self, place: Rect) -> f32 {
        let at = self.rect();
        let sides = [
            at.left - place.left,
            at.top - place.top,
            at.right - place.right,
            at.bottom - place.bottom,
        ];
        let far = sides
            .iter()
            .fold(0.0, |most: f32, side| most.max(side.abs()));
        (1.0 - far / (place.width() * 0.1).max(1.0)).max(0.0)
    }

    /// Whether it is drawn in the turn of `node`.
    pub(super) fn is_at(&self, node: NodeId) -> bool {
        self.turns.contains(&node)
    }

    /// Whether it is drawn in no page's turn.
    pub(super) fn is_over_all(&self) -> bool {
        self.turns.is_empty()
    }

    /// Whether it is to be whole while a layer around `node` fades: the node it is so for is that or in it.
    pub(super) fn is_in(&self, node: NodeId) -> bool {
        self.around.contains(&node)
    }

    /// Whether it is drawn in place of each node that has `key`, on whichever page.
    pub(super) fn replaces(&self, key: &str) -> bool {
        self.key == key
    }

    /// Sends it to `goal`, where `new` is drawn. A drawing that it still has goes on from as strong as
    /// it is. So does a ground that looks the same on both pages, as a shade over itself is darker than
    /// either page has it, and so do words, whose edges would be heavier, also where they say the same in
    /// another size. Words that only fade are gone from the one place before they are at the other.
    fn send(&mut self, goal: Place, new: Drawing) {
        (self.goal, self.lost) = (goal, false);
        let once = new.painted.painter.is_words();
        let same = |d: &Drawing| {
            let says = once && d.says.is_some() && d.says == new.says;
            says || (once || d.ground && new.ground) && d.painted == new.painted
        };
        let has = |d: &Drawing| d.node == new.node || !self.fades && same(d);
        match self.drawings.iter().position(has) {
            Some(at) => {
                let d = &mut self.drawings[at];
                (d.page, d.node) = (new.page, new.node);
                let from = self.drawings[at..].iter_mut().enumerate();
                from.for_each(|(i, d)| d.stays = i == 0);
            }
            None => self.drawings.push(new),
        }
    }

    fn step(&mut self, dt: f64) {
        self.drawn.take();
        for d in &mut self.drawings {
            fade(&mut d.there, d.stays, springs::ARRIVE.kc(), dt);
        }
        let to = self.drawings.iter().rposition(|d| d.stays);
        let gone = |i| Some(i) == to || self.shown(i) <= 0.0;
        if !self.fades {
            for (now, goal) in self.now.iter_mut().zip(self.goal) {
                now.step_spec(goal, springs::ARRIVE, dt);
            }
        } else if (0..self.drawings.len()).all(gone) {
            self.now = self.goal.map(Spring::rest);
        }
        // All of it lands at once: a side that did so by itself would jolt the picture's cut.
        let near =
            |(now, goal): (&Spring, f64)| (now.pos - goal).abs() < 0.25 && now.vel.abs() < 4.0;
        if self.now.iter().zip(self.goal).all(near) {
            self.now = self.goal.map(Spring::rest);
        }
        fade(&mut self.strength, !self.lost, (TRAY_K, TRAY_C), dt);
        // Nothing shows of what is under a whole one.
        let whole = |d: &Drawing| d.stays && d.there.pos == 1.0;
        if let Some(whole) = self.drawings.iter().rposition(whole) {
            self.drawings.drain(..whole);
        }
        self.drawings.retain(|d| d.stays || d.there.pos != 0.0);
    }

    /// Nothing of it is on its way any more: it looks as its page has it, or is not to be seen.
    fn rests(&self) -> bool {
        let still = |(now, goal): (&Spring, f64)| *now == Spring::rest(goal);
        match self.lost {
            true => self.strength.pos == 0.0,
            false => {
                let whole = self.strength.pos == 1.0 && self.to().there.pos == 1.0;
                whole && self.drawings.len() == 1 && self.now.iter().zip(self.goal).all(still)
            }
        }
    }

    /// Where the letters stand of words that turn from one weight into another: between the places that each
    /// drawing has `noted`, by how strong it is. A page sets its letters closer than a cover, and heavy ones
    /// are wider, so at their own places each would show twice. `None` where the drawings do not have the same
    /// number of letters, as where one is cut short: then each keeps its own.
    fn letters(&self, noted: impl Fn(&Drawing) -> Vec<f32>) -> Option<Vec<f32>> {
        let mut all: Option<Vec<f32>> = None;
        for (i, d) in self.drawings.iter().enumerate() {
            let shown = self.shown(i) as f32;
            if shown <= 0.0 {
                continue;
            }
            let places = noted(d).into_iter().map(|x| x * shown);
            all = Some(match all {
                None => places.collect(),
                Some(all) if all.len() == places.len() => {
                    all.iter().zip(places).map(|(a, b)| a + b).collect()
                }
                Some(_) => return None,
            });
        }
        all
    }

    /// Draws it in a tree that fills `view` and has the time `t`.
    pub(super) fn draw(&self, canvas: &Canvas, with: With, k: f64, t: f64, view: Rect) {
        let picture = self.drawn.get_or_init(|| {
            let (rect, mut recorder) = (self.rect(), PictureRecorder::new());
            // A shadow falls past it. A shade takes the canvas for the screen.
            let mut all = rect.with_outset((rect.width(), rect.height()));
            if let Some(screen) = canvas.local_clip_bounds() {
                all.intersect(screen);
            }
            self.record(recorder.begin_recording(all, false), with, k, t, view);
            recorder
                .finish_recording_as_picture(None)
                .expect("a recording")
        });
        canvas.draw_picture(picture, None, None);
    }

    fn record(&self, canvas: &Canvas, (uis, fonts): With, k: f64, t: f64, view: Rect) {
        if self.strength.pos <= 0.0 {
            return;
        }
        let (rect, corner) = (self.rect(), self.now[4].pos as f32);
        // Words that show in two weights at once are added up in a layer of their own: the one over the other
        // would let the page show through both.
        let words = self.to().painted.painter.is_words();
        let show = (0..self.drawings.len()).filter(|i| self.shown(*i) > 0.0);
        let adds = words && show.count() > 1;
        let mode = match adds {
            true => BlendMode::Plus,
            false => BlendMode::SrcOver,
        };
        let layer = |strength: f64, mode: BlendMode| {
            let fades = strength < 0.999 || adds;
            if fades {
                save_layer_as(canvas, rect, strength.max(0.0) as f32, mode);
                fonts.in_layer(true);
            }
            fades
        };
        let draw = |d: &Drawing| {
            let painter = &d.painted.painter;
            let (t, age) = match painter.reads_clock(false) {
                true => (t, d.look.age),
                false => (0.0, 0.0),
            };
            let look = Look {
                room: rect,
                view,
                t,
                age,
                ..d.look
            };
            let ui = uis[usize::from(d.dark)];
            painter.paint_aloft(canvas, ui, fonts, rect, d.own, k, &look);
        };
        canvas.save();
        if corner > 0.0 {
            canvas.clip_rrect(RRect::new_rect_xy(rect, corner, corner), None, true);
        }
        let fades = layer(self.strength.pos, BlendMode::SrcOver);
        let letters = adds.then(|| self.letters(|d| fonts.note_letters(|| draw(d))));
        for (i, d) in self.drawings.iter().enumerate() {
            let over = layer(self.shown(i), mode);
            match letters.clone().flatten() {
                Some(places) => fonts.letters_at(places, || draw(d)),
                None => draw(d),
            }
            if over {
                canvas.restore();
                fonts.in_layer(fades);
            }
        }
        if fades {
            canvas.restore();
            fonts.in_layer(false);
        }
        canvas.restore();
    }
}

/// How far the picture `key` is there where it would stand at `place` on screen: all of it where it is not
/// in the `air` ([`super::Attr::LandsWith`]). Words are there once they have landed, or both would show.
pub(super) fn landed(air: &[Flight], key: Option<&String>, place: Rect) -> f32 {
    let flight = key.and_then(|key| air.iter().find(|f| f.key == *key));
    flight.map_or(1.0, |f| match f.to().painted.painter.is_words() {
        true => 0.0,
        false => f.there(place),
    })
}

/// Whether what goes straight from `at` to `to` is over `kept` anywhere on the way.
fn crosses(at: Place, to: Place, kept: Place) -> bool {
    // The two meet while each side is past the opposite one of `kept`. That is one stretch of the way, 0–1.
    let (mut from, mut until) = (0.0, 1.0);
    for (side, other, way) in [(0, 2, 1.0), (1, 3, 1.0), (2, 0, -1.0), (3, 1, -1.0)] {
        let short = |place: Place| way * (kept[other] - place[side]);
        let (first, last) = (short(at), short(to));
        match (first > 0.0, last > 0.0) {
            (true, true) => {}
            (false, false) => return false,
            (true, false) => until = f64::min(until, first / (first - last)),
            (false, true) => from = f64::max(from, first / (first - last)),
        }
    }
    from < until
}

/// Steps `strength` to 1 or to 0, where it rests once it first gets there: one that swings about its
/// goal would blink.
fn fade(strength: &mut Spring, whole: bool, (k, c): (f64, f64), dt: f64) {
    let goal = f64::from(u8::from(whole));
    strength.step(goal, k, c, dt);
    let left = if whole {
        1.0 - strength.pos
    } else {
        strength.pos
    };
    if left < 0.001 {
        *strength = Spring::rest(goal);
    }
}

impl Tree {
    /// Whether a scope that takes the place of another one from here on shares pictures with it. Two
    /// pages do, where one was opened from the other, and two tabs do not.
    pub(crate) fn share_pictures(&mut self, on: bool) {
        self.flights.shared = on;
    }

    /// How strong each picture on its way is drawn as a whole.
    #[cfg(test)]
    pub(crate) fn in_flight(&self) -> Vec<f64> {
        self.flights.air.iter().map(|f| f.strength.pos).collect()
    }

    /// The key and the place of each picture on its way, and how strong each page's drawing of it is.
    #[cfg(test)]
    pub(crate) fn aloft(&self) -> Vec<(String, Rect, Vec<f32>)> {
        let shown = |f: &Flight, i| (f.shown(i) * f.strength.pos) as f32;
        let all = |f: &Flight| (0..f.drawings.len()).map(|i| shown(f, i)).collect();
        let air = self.flights.air.iter();
        air.map(|f| (f.key.clone(), f.rect(), all(f))).collect()
    }

    /// The scope that was entered is about to leave: writes down where it shows its pictures.
    pub(super) fn note_pictures(&mut self) {
        if !self.flights.shared {
            return;
        }
        let (scope, page) = (self.entered(), &*self.now);
        let k = f64::from(page.places.k);
        let mut noted = Vec::new();
        for node in self.pictures(page, false) {
            let Some((key, painted)) = self.picture(node) else {
                continue;
            };
            let drawing = self.drawing((node, painted), scope, page, k);
            let mut at = self.place_of(node, page, None, k);
            // A press dips what has focus. One since the last frame has not shown yet.
            let on = page.focus.filter(|_| drawing.look.on && page.flash < 1.0);
            if let Some(on) = on.map(|on| self.place_of(on, page, None, k)) {
                let dip = f64::from(page.plate.press_scale());
                let mid = [(on[0] + on[2]) / 2.0, (on[1] + on[3]) / 2.0];
                (0..4).for_each(|i| at[i] = mid[i % 2] + (at[i] - mid[i % 2]) * dip);
            }
            noted.push((key.to_owned(), at, drawing));
        }
        self.flights.noted.append(&mut noted);
    }

    /// The scope that was entered comes. Once it is laid out, what it shares with the one that leaves
    /// sets out for it.
    pub(super) fn await_pictures(&mut self) {
        self.flights.comes = Some(self.entered());
    }

    /// Takes each picture that is on its way a step of `dt` seconds on, once every scope of this frame
    /// has had its own ([`Tree::advance`]).
    pub(super) fn fly(&mut self, ui: &Frame, k: f64, dt: f64) {
        let mut flights = std::mem::take(&mut self.flights);
        let (noted, comes) = (std::mem::take(&mut flights.noted), flights.comes.take());
        if ui.reduce_motion {
            flights.air.clear();
        } else if let Some(page) = comes {
            self.send_pictures(&mut flights, noted, page, k);
        }
        flights.air.retain_mut(|f| {
            let flies = self.keep_up(f, k);
            f.step(dt);
            flies
        });
        // All of it lands at once: a picture that is still in the air lies over the words of its page. That
        // page can still be on its way too, and one that leaves has its own copy.
        if flights.air.iter().all(Flight::rests) && self.pages_rest() {
            flights.air.clear();
        }
        self.flights = flights;
    }

    /// Sends each picture in the air, and each that was `noted`, to where `page` has it: of several with
    /// one key the first. One in the air that `page` does not show is lost.
    fn send_pictures(
        &self,
        flights: &mut Flights,
        noted: Vec<(String, Place, Drawing)>,
        page: ScopeKey,
        k: f64,
    ) {
        let shown = self.scope(page).filter(|_| flights.shared);
        let shown = shown.map_or_else(Vec::new, |s| self.pictures(s, false));
        let has = |key: &str| shown.iter().copied().find(|n| self.has(*n, key));
        let fades = self.words_that_fade(flights, &noted, page, k);
        for (key, at, drawing) in noted {
            let flies = flights.air.iter().any(|f| f.key == key);
            let to = has(&key).filter(|to| !flies && !self.stays(*to, page, at, k));
            if to.is_some() {
                flights.air.push(Flight::new(key, at, drawing));
            }
        }
        let over = self.whole().next_back();
        for f in &mut flights.air {
            let to = has(&f.key);
            f.over = over;
            f.fades |= fades.contains(&f.key);
            self.send(f, to, page, k);
        }
    }

    /// The keys of a title's words that fade on the way to `page` and do not fly there: those whose straight
    /// way leads over what either page keeps clear of them ([`super::Attr::KeepsClear`]). The name is the first
    /// of the words. Where that fades, or `page` does not have it, the line under it would fly alone and fades
    /// too.
    fn words_that_fade(
        &self,
        flights: &Flights,
        noted: &[(String, Place, Drawing)],
        page: ScopeKey,
        k: f64,
    ) -> Vec<String> {
        let Some(on) = self.scope(page) else {
            return Vec::new();
        };
        let air = flights.air.iter();
        let air = air.map(|f| (&f.key, f.now.map(|side| side.pos), f.to()));
        let all = air.chain(noted.iter().map(|(key, at, d)| (key, *at, d)));
        let words: Vec<_> = all.filter(|w| w.2.painted.painter.is_words()).collect();
        let mut clear = self.kept_clear(on, Some(on.root), k);
        for (.., d) in words.iter().filter(|w| w.2.page != page) {
            let leaves = self.scope(d.page);
            clear.extend(leaves.map_or_else(Vec::new, |s| self.kept_clear(s, None, k)));
        }
        let shown = self.pictures(on, false);
        let fades = |(key, at, _): &(&String, Place, &Drawing)| {
            let to = shown.iter().find(|n| self.has(**n, key));
            let to = to.map(|to| self.place_of(*to, on, Some(on.root), k));
            to.is_none_or(|to| clear.iter().any(|kept| crosses(*at, to, *kept)))
        };
        let alone = words.first().is_some_and(fades);
        let words = words.iter().filter(|w| alone || fades(w));
        words.map(|(key, ..)| (*key).clone()).collect()
    }

    /// Where `page` has what it keeps clear of flying words, `within` a node around that.
    fn kept_clear(&self, page: &Scope, within: Option<NodeId>, k: f64) -> Vec<Place> {
        let all = self.nodes_in_view(page, false, |n| self.node(n).keeps_clear);
        let all = all.into_iter();
        all.map(|n| self.place_of(n, page, within, k)).collect()
    }

    /// The picture is at `at` already where `to` of `page` has it, and that page only fades in: it has
    /// nowhere to fly, and each of the two pages draws its own.
    fn stays(&self, to: NodeId, page: ScopeKey, at: Place, k: f64) -> bool {
        let near = |to: Place| to.iter().zip(at).all(|(to, at)| (to - at).abs() < 0.5);
        self.scope(page).is_some_and(|on| {
            let within = [Some(on.root), None];
            let places = within.map(|within| self.place_of(to, on, within, k));
            places.into_iter().all(near)
        })
    }

    /// Sends `f` to the node `to` of `page`, or has it lost.
    fn send(&self, f: &mut Flight, to: Option<NodeId>, page: ScopeKey, k: f64) {
        f.lost = true;
        let Some((to, on)) = to.zip(self.scope(page)) else {
            return;
        };
        if let Some((_, painted)) = self.picture(to) {
            let goal = self.place_of(to, on, Some(on.root), k);
            f.send(goal, self.drawing((to, painted), page, on, k));
        }
    }

    /// Brings `f` up to what the pages have now: how each draws the picture, and where the one that it
    /// goes to has it, which can be another node by now. `false` where that page went at once.
    fn keep_up(&self, f: &mut Flight, k: f64) -> bool {
        for d in &mut f.drawings {
            let own = self.picture(d.node).filter(|(key, _)| *key == f.key);
            if let Some(((_, painted), page)) = own.zip(self.scope(d.page)) {
                let now = self.drawing((d.node, painted), d.page, page, k);
                let (ground, there, stays) = (d.ground, d.there, d.stays);
                *d = Drawing {
                    ground,
                    there,
                    stays,
                    ..now
                };
            }
        }
        let Drawing { page, node, .. } = *f.to();
        let Some(on) = self.scope(page).filter(|s| !self.node(s.root).gone()) else {
            return f.lost && self.take_turns(f);
        };
        // A node that leaves keeps it only where no other one of the page has it.
        let has = self.has(node, &f.key);
        let mut other = None;
        if !has || self.goes(node, on) {
            let mut shown = self.pictures(on, false).into_iter();
            other = shown.find(|n| self.has(*n, &f.key));
        }
        if has && other.is_none() {
            f.goal = self.place_of(node, on, Some(on.root), k);
        } else if !f.lost {
            self.send(f, other, page, k);
        }
        self.take_turns(f)
    }

    /// Finds the nodes in whose turn `f` is drawn. `false` where it is the ground of pages that are gone.
    fn take_turns(&self, f: &mut Flight) -> bool {
        let there = |page| self.scope(page).filter(|s| !self.node(s.root).gone());
        let has = |n: &NodeId| self.has(*n, &f.key);
        let ground = f.drawings.iter().all(|d| d.ground);
        let turns: Vec<Option<NodeId>> = if ground {
            // One that leaves has it where no other does.
            let own = |s: &Scope| {
                let of = |leaving| self.pictures(s, leaving).into_iter().find(has);
                let own = of(false).or_else(|| of(true));
                own.filter(|n| self.is_ground(*n))
            };
            self.whole().filter_map(there).map(own).collect()
        } else {
            let over = f.over.filter(|over| !f.lost && there(*over).is_some());
            let own = over.and_then(|over| f.drawings.iter().rfind(|d| d.page == over));
            vec![own.map(|d| d.node).filter(has)]
        };
        let lowest = turns.first().copied().flatten();
        f.turns = turns.into_iter().flatten().collect();
        // A lost one is not whole over a lower page that does not have it: it would hide the words there.
        let whole = lowest.or(f.turns.first().copied().filter(|_| !f.lost));
        f.around.clear();
        f.around.extend(whole.iter().flat_map(|n| self.up(*n)));
        !(ground && f.turns.is_empty())
    }

    /// The pages that are mounted whole, the lowest first.
    fn whole(&self) -> impl DoubleEndedIterator<Item = ScopeKey> + '_ {
        let mounts = self.order.as_ref().map_or(&[][..], |o| &o.mounts);
        mounts.iter().filter_map(|n| match self.node(*n).kind {
            Kind::Mount(Some(Mounted::Whole(key))) => Some(key),
            _ => None,
        })
    }

    /// Whether `node` is the ground of its page: it is one with what lies on it there.
    fn is_ground(&self, node: NodeId) -> bool {
        self.up(node).any(|n| self.node(n).fades_whole)
    }

    /// Whether `node` leaves its `page`, which itself may stay or leave.
    fn goes(&self, node: NodeId, page: &Scope) -> bool {
        let mut in_page = self.up(node).take_while(|n| *n != page.root);
        in_page.any(|n| self.node(n).leaves())
    }

    /// Every scope stands still as a whole, or is gone.
    fn pages_rest(&self) -> bool {
        let all = self.others.iter().flatten().chain([&self.now]);
        all.map(|s| self.node(s.root))
            .all(|root| root.gone() || (!root.leaves() && root.moved == Moved::STILL))
    }

    fn scope(&self, key: ScopeKey) -> Option<&Scope> {
        match key.at() == self.at {
            true => Some(&self.now),
            false => self.others.get(key.at())?.as_deref(),
        }
    }

    /// The key of `node` and its painter, where it lives and has both.
    fn picture(&self, node: NodeId) -> Option<(&str, &Painted)> {
        let n = self.nodes.get_node_context(node)?;
        match (&n.flies_as, &n.kind) {
            (Some(key), Kind::Paint(Some(painted))) => Some((key, painted)),
            _ => None,
        }
    }

    fn has(&self, node: NodeId, key: &str) -> bool {
        self.picture(node).is_some_and(|(own, _)| own == key)
    }

    /// The pictures that the last frame of `page` has in view, in tree order: also those that leave it
    /// where `leaving`.
    fn pictures(&self, page: &Scope, leaving: bool) -> Vec<NodeId> {
        self.nodes_in_view(page, leaving, |n| self.picture(n).is_some())
    }

    /// The nodes that the last frame of `page` has in view and that are `wanted`, as [`Tree::pictures`].
    fn nodes_in_view(
        &self,
        page: &Scope,
        leaving: bool,
        wanted: impl Fn(NodeId) -> bool,
    ) -> Vec<NodeId> {
        let (mut all, mut left) = (Vec::new(), vec![page.root]);
        while let Some(at) = left.pop() {
            let n = self.node(at);
            let drawn = n.born.is_some_and(|born| born <= page.drawn_at);
            let leaves = !leaving && at != page.root && n.leaves();
            if !drawn || n.gone() || leaves {
                continue;
            }
            if wanted(at) && self.in_sight(at, page) {
                all.push(at);
            }
            let held = 0..self.nodes.child_count(at);
            left.extend(held.rev().map(|i| self.child(at, i)));
        }
        all
    }

    /// Whether any of `node` is in view in its page, and in each scroll around it. A sideways one cuts
    /// nothing above or below it: the words of a shelf stand there.
    fn in_sight(&self, node: NodeId, page: &Scope) -> bool {
        let at = stands(&self.nodes, node, None).0;
        let cuts = |n: &NodeId| *n == page.root || matches!(self.node(*n).kind, Kind::Scroll(_));
        let mut around = self.up(node).skip(1).filter(cuts);
        around.all(|n| {
            let mut cut = stands(&self.nodes, n, None).0;
            if matches!(&self.node(n).kind, Kind::Scroll(s) if s.axis == Axis::Horizontal) {
                (cut.top, cut.bottom) = (at.top, at.bottom);
            }
            cut.intersects(at)
        })
    }

    /// Where `node` of `page` stands on screen: as [`stands`] has it `within` a node around it. Its
    /// corner is that of its own cut, else that of the focus plate on it.
    fn place_of(&self, node: NodeId, page: &Scope, within: Option<NodeId>, k: f64) -> Place {
        let (rect, scale) = stands(&self.nodes, node, within);
        let (r, n) = (rect.with_offset(page.origin), self.node(node));
        let corner = n.cut.or(n.focusable.map(f64::from)).unwrap_or(0.0);
        let [left, top, right, bottom] = [r.left, r.top, r.right, r.bottom].map(f64::from);
        [left, top, right, bottom, corner * k * f64::from(scale)]
    }

    fn drawing(
        &self,
        (node, painted): (NodeId, &Painted),
        page: ScopeKey,
        on: &Scope,
        k: f64,
    ) -> Drawing {
        let own = self.node(node).exact(self.node(node).rect);
        Drawing {
            own: (own.width(), own.height()),
            says: painted.painter.says(f64::from(own.height()) / k),
            dark: self.up(node).any(|n| self.node(n).dark),
            page,
            node,
            painted: painted.clone(),
            look: self.look_of(node, on),
            ground: self.is_ground(node),
            there: Spring::rest(0.0),
            stays: true,
        }
    }

    /// The look of `node` in `page`, for its painter in the air. What has focus there is `node`, or a
    /// target around it.
    fn look_of(&self, node: NodeId, page: &Scope) -> Look<'static> {
        let target = self.up(node).find(|n| self.node(*n).focusable.is_some());
        let on = target.is_some() && page.focus == target;
        Look {
            focus: target.map_or(0.0, |n| self.node(n).lit),
            on,
            pressed: if on { page.flash } else { 0.0 },
            number: self.up(node).find_map(|n| self.node(n).moved.number),
            age: page.age - self.node(node).born.unwrap_or(page.age),
            ..Look::STILL
        }
    }
}
