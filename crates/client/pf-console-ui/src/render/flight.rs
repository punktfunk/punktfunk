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
//! A picture flies only between two places of one shape ([`one_shape`]): drawn in another one it would be
//! cut anew in each frame. Two pages that have it in two shapes each draw their own. Words have no shape
//! ([`super::Painter::is_words`]): a title's name and the line under it fly as its picture does.

use super::motion::{stands, Moved};
use super::tree::{Kind, Scope, Tree};
use super::{Look, Mounted, Painted, ScopeKey};
use crate::anim::{springs, Spring, TRAY_C, TRAY_K};
use crate::theme::{save_layer_alpha, Fonts, Frame};
use skia_safe::{Canvas, Picture, PictureRecorder, RRect, Rect};
use std::cell::OnceCell;
use taffy::{NodeId, TraversePartialTree};

/// The left, top, right and bottom side of a picture on screen, and its corner, px.
type Place = [f64; 5];

/// Whether both places have one shape. The sides of a place are whole pixels, which is less than 2 % of any
/// cover.
fn one_shape(a: Place, b: Place) -> bool {
    let [a, b] = [a, b].map(|p| (p[2] - p[0]) / (p[3] - p[1]));
    (a / b - 1.0).abs() < 0.02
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
    /// is gone before the other shows: nobody can read both in one place.
    fn shown(&self, i: usize) -> f64 {
        let there = self.drawings[i].there.pos;
        if !self.drawings[i].painted.painter.is_words() {
            return there;
        }
        let over = self.drawings[i + 1..].iter().map(|d| d.there.pos);
        let over = over.fold(0.0, f64::max);
        (2.0 * there - 1.0).max(0.0) * (1.0 - 2.0 * over).max(0.0)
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

    /// Whether it is drawn in place of `node`, which has `key`: that is a node it came from or goes to or
    /// is drawn for, or one that `leaves`, by itself or with what it stands in.
    pub(super) fn replaces(&self, node: NodeId, key: &str, leaves: bool) -> bool {
        let has = self.drawings.iter().any(|d| d.node == node) || self.is_at(node);
        has || (leaves && self.key == key)
    }

    /// Whether it can go to `goal` from the place it was sent to last.
    fn fits(&self, goal: Place) -> bool {
        self.to().painted.painter.is_words() || one_shape(self.goal, goal)
    }

    /// Sends it to `goal`, where `new` is drawn. A drawing that it still has goes on from as strong as
    /// it is. So does a ground that looks the same on both pages, as a shade over itself is darker than
    /// either page has it, and so do words, whose edges would be heavier.
    fn send(&mut self, goal: Place, new: Drawing) {
        (self.goal, self.lost) = (goal, false);
        let once = new.painted.painter.is_words();
        let same = |d: &Drawing| (once || d.ground && new.ground) && d.painted == new.painted;
        let has = |d: &Drawing| d.node == new.node || same(d);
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
        for (now, goal) in self.now.iter_mut().zip(self.goal) {
            now.step_spec(goal, springs::ARRIVE, dt);
        }
        // All of it lands at once: a side that did so by itself would change the picture's shape.
        let near =
            |(now, goal): (&Spring, f64)| (now.pos - goal).abs() < 0.25 && now.vel.abs() < 4.0;
        if self.now.iter().zip(self.goal).all(near) {
            self.now = self.goal.map(Spring::rest);
        }
        fade(&mut self.strength, !self.lost, (TRAY_K, TRAY_C), dt);
        for d in &mut self.drawings {
            fade(&mut d.there, d.stays, springs::ARRIVE.kc(), dt);
        }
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

    /// Draws it in a tree that fills `view` and has the time `t`.
    pub(super) fn draw(&self, canvas: &Canvas, with: (&Frame, &Fonts), k: f64, t: f64, view: Rect) {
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

    fn record(&self, canvas: &Canvas, (ui, fonts): (&Frame, &Fonts), k: f64, t: f64, view: Rect) {
        if self.strength.pos <= 0.0 {
            return;
        }
        let (rect, corner) = (self.rect(), self.now[4].pos as f32);
        let layer = |strength: f64| {
            let fades = strength < 0.999;
            if fades {
                save_layer_alpha(canvas, rect, strength.max(0.0) as f32);
                fonts.in_layer(true);
            }
            fades
        };
        canvas.save();
        if corner > 0.0 {
            canvas.clip_rrect(RRect::new_rect_xy(rect, corner, corner), None, true);
        }
        let fades = layer(self.strength.pos);
        for (i, d) in self.drawings.iter().enumerate() {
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
            let over = layer(self.shown(i));
            painter.paint(canvas, ui, fonts, rect, k, &look);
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
/// in the `air` ([`super::Attr::LandsWith`]).
pub(super) fn landed(air: &[Flight], key: Option<&String>, place: Rect) -> f32 {
    let flight = key.and_then(|key| air.iter().find(|f| f.key == *key));
    flight.map_or(1.0, |f| f.there(place))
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
            let drawing = self.drawing(node, painted, scope, page);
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
            if !self.keep_up(f, k) {
                return false;
            }
            f.step(dt);
            // The page that it goes to can still be on its way, and one that leaves has its own copy.
            !(f.rests() && self.pages_rest())
        });
        self.flights = flights;
    }

    /// Sends each picture in the air, and each that was `noted`, to where `page` has it: of several with
    /// one key the first. One in the air that `page` does not show in its shape is lost.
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
        for (key, at, drawing) in noted {
            let flies = flights.air.iter().any(|f| f.key == key);
            let to = has(&key).filter(|to| !flies && !self.stays(*to, page, at, k));
            let goal = to.and_then(|to| self.goal(to, page, k));
            let flight = Flight::new(key, at, drawing);
            if goal.is_some_and(|goal| flight.fits(goal)) {
                flights.air.push(flight);
            }
        }
        let over = self.whole().next_back();
        for f in &mut flights.air {
            let to = has(&f.key);
            f.over = over;
            self.send(f, to, page, k);
        }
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

    /// Where `page` has its picture `to` once it stands.
    fn goal(&self, to: NodeId, page: ScopeKey, k: f64) -> Option<Place> {
        let on = self.scope(page)?;
        Some(self.place_of(to, on, Some(on.root), k))
    }

    /// Sends `f` to the node `to` of `page`, or has it lost.
    fn send(&self, f: &mut Flight, to: Option<NodeId>, page: ScopeKey, k: f64) {
        f.lost = true;
        let Some((to, on)) = to.zip(self.scope(page)) else {
            return;
        };
        let goal = self.goal(to, page, k);
        let goal = goal.filter(|goal| f.fits(*goal));
        if let Some((goal, (_, painted))) = goal.zip(self.picture(to)) {
            f.send(goal, self.drawing(to, painted, page, on));
        }
    }

    /// Brings `f` up to what the pages have now: how each draws the picture, and where the one that it
    /// goes to has it, which can be another node by now. `false` where that page went at once.
    fn keep_up(&self, f: &mut Flight, k: f64) -> bool {
        for d in &mut f.drawings {
            let own = self.picture(d.node).filter(|(key, _)| *key == f.key);
            if let Some(((_, painted), page)) = own.zip(self.scope(d.page)) {
                (d.painted, d.look) = (painted.clone(), self.look_of(d.node, page));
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
        let (mut all, mut left) = (Vec::new(), vec![page.root]);
        while let Some(at) = left.pop() {
            let n = self.node(at);
            let drawn = n.born.is_some_and(|born| born <= page.drawn_at);
            let leaves = !leaving && at != page.root && n.leaves();
            if !drawn || n.gone() || leaves {
                continue;
            }
            if self.picture(at).is_some() && self.in_sight(at, page) {
                all.push(at);
            }
            let held = 0..self.nodes.child_count(at);
            left.extend(held.rev().map(|i| self.child(at, i)));
        }
        all
    }

    /// Whether any of `node` is in view in its page, and in each scroll around it.
    fn in_sight(&self, node: NodeId, page: &Scope) -> bool {
        let at = stands(&self.nodes, node, None).0;
        let cuts = |n: &NodeId| *n == page.root || matches!(self.node(*n).kind, Kind::Scroll(_));
        let mut around = self.up(node).skip(1).filter(cuts);
        around.all(|n| stands(&self.nodes, n, None).0.intersects(at))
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

    fn drawing(&self, node: NodeId, painted: &Painted, page: ScopeKey, on: &Scope) -> Drawing {
        Drawing {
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
