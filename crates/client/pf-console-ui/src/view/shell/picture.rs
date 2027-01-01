//! A console's one tree, with the shell and each of its screens in it, and how one screen takes the
//! place of another: the one that goes leaves as a whole while the one that comes is already there.

use super::hold::{Held, HeldView};
use super::{title_id, Hit, Holds, Scene, ShellView, Shows, WaitCard};
use crate::glyphs::Hint;
use crate::pointer::{Pointer, PointerKind};
use crate::render::{Absent, RunsOn, ScopeKey, Speed};
#[cfg(test)]
use crate::render::{Tree, Work};
use crate::theme::{fade, Fonts, Frame};
use crate::view::{Host, SharedTree};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use skia_safe::{Canvas, Rect};

/// How a screen takes the place of another.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Passage {
    /// Where the one that comes is from, and where the one that goes is off to.
    pub(crate) comes: Absent,
    pub(crate) goes: Absent,
    /// The one that comes lies over the other.
    pub(crate) over: bool,
}

pub(crate) struct Picture {
    tree: SharedTree,
    host: Host<Shows>,
    /// The screens that are drawn, the lowest first: the one in front, and those that still leave.
    standing: Vec<ScopeKey>,
    front: Option<ScopeKey>,
    /// The page in front: that screen, or the one under it where it is a sheet.
    page: Option<ScopeKey>,
    /// The bar has the console's focus, and not the screen in front.
    on_bar: bool,
    /// The wait for a title, over all of the screens, with its legend as it was last, and whether it is
    /// up or leaves.
    wait: Host<Held>,
    wait_keys: Vec<Hint>,
    waits: bool,
}

impl Default for Picture {
    fn default() -> Picture {
        let tree = SharedTree::default();
        let mut host = Host::new(ShellView);
        host.join(&tree);
        let mut wait = Host::new(HeldView);
        wait.join(&tree);
        wait.tree().be_gone();
        Picture {
            tree,
            host,
            standing: Vec::new(),
            front: None,
            page: None,
            on_bar: false,
            wait,
            wait_keys: Vec::new(),
            waits: false,
        }
    }
}

impl Picture {
    /// The tree that each screen of the console joins before its first input and its first frame.
    pub(crate) fn tree(&self) -> &SharedTree {
        &self.tree
    }

    pub(crate) fn standing(&self) -> &[ScopeKey] {
        &self.standing
    }

    /// `front` is the screen in front from here on: a page, or a sheet over the page `under`. The one
    /// before it goes as `how` has it, also from halfway in, and one that comes back while it still leaves
    /// turns round. While the page stays, only the sheet over it comes or goes, as every sheet does.
    /// Without `how` the screens stand as they are to at once.
    pub(crate) fn stage(&mut self, front: ScopeKey, under: Option<ScopeKey>, how: Option<Passage>) {
        let page = under.unwrap_or(front);
        let same = self.page.replace(page) == Some(page);
        let before = self.front.replace(front);
        let mut tree = self.tree.borrow_mut();
        let up = [Some(page), under.and(Some(front))];
        match how.filter(|_| before.is_some()) {
            Some(how) if before != Some(front) => {
                let (comes, goes) = match same {
                    true => (Absent::FADED, Absent::FADED),
                    false => (how.comes, how.goes),
                };
                for key in self
                    .standing
                    .iter()
                    .filter(|key| !up.contains(&Some(**key)))
                {
                    if tree.holds(*key) {
                        tree.enter(*key).leave(goes);
                    }
                }
                let mut at = if how.over { self.standing.len() } else { 0 };
                for key in up.into_iter().flatten() {
                    match self.standing.iter().position(|k| *k == key) {
                        Some(stands) => at = stands + 1,
                        None => {
                            self.standing.insert(at, key);
                            tree.enter(key).come(comes);
                            at += 1;
                            continue;
                        }
                    }
                    if tree.enter(key).is_leaving() {
                        tree.come(comes);
                    }
                }
                // Over its own page a sheet takes the focus plate from there and gives it back.
                if let Some(before) = before.filter(|key| same && tree.holds(*key)) {
                    tree.pass_plate(before, front);
                }
            }
            Some(_) => {}
            None => {
                for key in self
                    .standing
                    .drain(..)
                    .filter(|key| !up.contains(&Some(*key)))
                {
                    if tree.holds(key) {
                        tree.enter(key).be_gone();
                    }
                }
                for key in up.into_iter().flatten() {
                    self.standing.push(key);
                    if !tree.enter(key).is_there() {
                        tree.be_there();
                    }
                }
            }
        }
        tree.enter(front).be_sheet(under.is_some());
        if let Some(under) = under {
            tree.enter(under).rests(true);
        }
        let stands = |key: &ScopeKey| tree.holds(*key) && !tree.enter(*key).gone();
        self.standing.retain(stands);
    }

    /// `wait` is up over the screens from here on, or none is: what of one is drawn. It fades in and out,
    /// and a picture that it shares with the screen in front flies there and back. `covered`: a takeover
    /// without a title hides the screens, so nothing flies.
    pub(crate) fn hold(
        &mut self,
        wait: Option<&WaitCard>,
        scene: &Scene,
        k: f64,
        covered: bool,
    ) -> Option<Holds> {
        let was = self.wait.shown().clone();
        let front = self.front.expect("a screen in front");
        let scope = self.wait.scope();
        let mut tree = self.tree.borrow_mut();
        let fades = Absent {
            speed: Speed::Eased(fade::APPEAR),
            ..Absent::FADED
        };
        let another = |w: &WaitCard| was.as_ref().is_some_and(|was| was.picture != w.picture);
        match wait {
            Some(wait) if !self.waits || another(wait) => {
                tree.share_pictures(!covered);
                if self.waits {
                    tree.enter(scope).be_gone();
                }
                tree.enter(front).lend_pictures();
                tree.enter(scope).come(fades);
            }
            None if self.waits => {
                tree.share_pictures(!covered);
                tree.enter(scope).leave(fades);
                tree.enter(front).take_pictures();
            }
            _ => {}
        }
        self.waits = wait.is_some();
        let gone = tree.enter(scope).gone();
        drop(tree);
        let held = match wait {
            Some(wait) => {
                self.wait_keys.clone_from(&wait.keys);
                Held {
                    scene: scene.clone(),
                    insets: scene.insets.map(|px| f64::from(px) / k),
                    picture: wait.picture.clone(),
                    face: wait.face.clone(),
                    state: wait.state.clone(),
                }
            }
            None => was.filter(|_| !gone)?,
        };
        let dark = held.dark();
        self.wait.show(held);
        Some(Holds {
            scope,
            dark,
            keys: self.wait_keys.clone(),
        })
    }

    /// Nothing of a wait is drawn from here on: a stream has the surface.
    pub(crate) fn end_wait(&mut self) {
        self.waits = false;
        self.wait.tree().be_gone();
    }

    /// The console's focus is in the bar, or in the screen in front, and the plate goes over between the
    /// two. A screen that leaves keeps the plate it has.
    pub(crate) fn focus(&mut self, on_bar: bool) {
        let front = self.front.expect("a screen in front");
        let shell = self.host.scope();
        let mut tree = self.tree.borrow_mut();
        if self.on_bar != on_bar {
            match on_bar {
                true => tree.pass_plate(front, shell),
                false => tree.pass_plate(shell, front),
            }
        }
        self.on_bar = on_bar;
        tree.enter(shell).rests(!on_bar);
        tree.enter(front).rests(on_bar);
    }

    /// What in the bar has its focus, by the name that [`Bar`](crate::view::kit::Bar) gives its parts.
    /// `None` before the first frame.
    pub(crate) fn on(&self) -> Option<String> {
        self.host.peek().on().map(str::to_owned)
    }

    /// What a screen reader says for that.
    pub(crate) fn spoken(&self) -> Option<String> {
        self.host.spoken()
    }

    /// Where the part of the shell called `id` stands, px in the safe area.
    pub(crate) fn place(&self, id: &str) -> Option<Rect> {
        let stands = self.host.peek().stands(id);
        stands.or_else(|| self.wait.peek().stands(id))
    }

    /// Takes the bar's focus to its part called `id`. `false` where that takes none.
    pub(crate) fn go_to(&mut self, id: &str) -> bool {
        let to =
            |tree: &mut crate::render::Tree, fire: crate::render::Fire| tree.focus_on(id, fire);
        self.host.input::<_, Hit>(to).0
    }

    /// A menu event for what stands around the screens: what its tree did, and what it was for.
    pub(crate) fn menu(&mut self, ev: MenuEvent) -> (Option<MenuPulse>, Option<Hit>) {
        let (pulse, hits) = self.host.input(|tree, fire| tree.menu(ev, fire));
        (pulse, hits.into_iter().next())
    }

    /// The first part of a frame: the shell is laid out on the whole surface, which starts `from` px
    /// before the safe area. Each screen that stands is laid out after it, in its [`Self::room`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn lay(
        &mut self,
        shows: Shows,
        ui: &Frame,
        fonts: &Fonts,
        surface: Rect,
        k: f64,
        (t, dt): (f64, f64),
    ) {
        self.host.tree().clock(t);
        let props = shows.clone();
        let step = |_: &mut Picture, _: Hit| props.clone();
        Host::lay(
            self,
            |p| &mut p.host,
            shows,
            ui,
            fonts,
            surface,
            k,
            dt,
            step,
        );
        let held = self.wait.shown().clone();
        if let Some((held, room)) = held.zip(self.room(self.wait.scope())) {
            let same = held.clone();
            let step = |_: &mut Picture, (): ()| same.clone();
            self.wait.tree().clock(t);
            Host::lay(self, |p| &mut p.wait, held, ui, fonts, room, k, dt, step);
        }
    }

    /// Whether the shell shows `shows` already.
    pub(crate) fn shows(&self, shows: &Shows) -> bool {
        self.host.shown().as_ref() == Some(shows)
    }

    /// Where the screen stands, px in the safe area.
    pub(crate) fn room(&self, screen: ScopeKey) -> Option<Rect> {
        self.host.peek().mount(screen)
    }

    /// Where the title of a pushed screen ends, px under the safe area's top. `None` for one without.
    pub(crate) fn title_foot(&self, screen: ScopeKey) -> Option<f32> {
        let title = self.host.peek().stands(&title_id(screen));
        title.map(|title| title.bottom)
    }

    /// How strong the screen stands, 0–1, and how far the trays are to reach in over it, px.
    pub(crate) fn strength(&self, screen: ScopeKey) -> f32 {
        self.tree.borrow_mut().enter(screen).strength()
    }

    /// What of the screen runs on under the trays, and how much of it a sheet of its own has, 0–1.
    pub(crate) fn runs_on(&self, screen: ScopeKey) -> (RunsOn, f64) {
        let mut tree = self.tree.borrow_mut();
        let screen = tree.enter(screen);
        (screen.runs_on(), screen.covered())
    }

    /// How much of the surface a sheet that opened from the bar has, 0–1.
    pub(crate) fn covered(&self) -> f64 {
        self.host.peek().covered()
    }

    /// Paints the shell and each screen in it, once each of them is laid out.
    pub(crate) fn paint(&mut self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, k: f64, dt: f64) {
        self.host.tree().paint(canvas, ui, fonts, k, dt);
        self.host.rested::<Hit>(ui);
        self.wait.rested::<()>(ui);
    }

    /// In how many places focus can rest in the screen in front.
    pub(crate) fn stops(&self) -> usize {
        let front = self.front.expect("a frame was drawn");
        self.tree.borrow_mut().enter(front).stops()
    }

    /// OK went down on what has the bar's focus.
    pub(crate) fn press(&mut self) {
        self.host.tree().press();
    }

    /// The mouse or a finger on the sheet that is open, which scrolls under both.
    pub(crate) fn touch(&mut self, p: Pointer) -> Option<Hit> {
        use PointerKind::{Fling, Pan, PanStart};
        let (_, hits) = self.host.input(|tree, fire| match p.kind {
            PanStart { .. } | Pan { .. } | Fling { .. } => tree.pan(p, fire),
            _ => tree.pointer(p, fire),
        });
        hits.into_iter().next()
    }

    /// The mouse or a tap on what stands around the screens. `true` when it was for something there,
    /// and what it hit.
    pub(crate) fn pointer(&mut self, p: Pointer) -> (bool, Option<Hit>) {
        let seen = match p.kind {
            // A wheel over the bar is for it, as a hover is.
            PointerKind::Scroll { .. } => Pointer {
                kind: PointerKind::Move,
                ..p
            },
            _ => p,
        };
        let (taken, hits) = self.host.input(|tree, fire| {
            let taken = tree.pointer(seen, fire);
            // Everything here acts on the press. What follows it is for whoever is there then.
            if p.press() {
                let kind = PointerKind::Cancel;
                tree.pointer(Pointer { kind, ..p }, fire);
            }
            taken
        });
        (taken, hits.into_iter().next())
    }
}

#[cfg(test)]
impl Picture {
    pub(crate) fn shown(&self) -> std::cell::Ref<'_, Option<Shows>> {
        self.host.shown()
    }

    /// The scope of the wait over the screens.
    pub(crate) fn waiting(&self) -> ScopeKey {
        self.wait.scope()
    }

    /// What the last frame did in the shell's scope and in that of each screen that stands.
    pub(crate) fn last(&self) -> Work {
        let all = [self.host.scope(), self.wait.scope()];
        let all = all.into_iter().chain(self.standing.clone());
        all.fold(Work::default(), |sum, key| {
            let done = self.tree.borrow_mut().enter(key).last();
            Work {
                edits: sum.edits + done.edits,
                layouts: sum.layouts + done.layouts,
            }
        })
    }

    /// The tree in the shell's scope, as the last frame left it.
    pub(crate) fn around(&self) -> std::cell::Ref<'_, Tree> {
        self.host.peek()
    }

    /// Each legend that was drawn, the topmost last: its keys, each with its box, px.
    pub(crate) fn legends(&self) -> Vec<Vec<(crate::glyphs::HintKey, Rect)>> {
        let shown = self.shown();
        let shown = shown.as_ref().expect("a frame was drawn");
        // A page under a sheet draws none.
        let screens = shown.screens.iter().filter(|s| !s.under);
        let screens = screens.map(|s| &s.hints);
        let cards = shown.card.iter().map(|c| &c.keys);
        let waits = shown.held.iter().map(|c| &c.keys);
        let all = screens.chain(cards).chain(waits).filter(|h| !h.is_empty());
        let drawn = self.around().heard("legend");
        let keyed = all.zip(drawn).map(|(hints, (_, boxes))| {
            let each = hints.iter().map(|h| h.key).zip(boxes);
            each.filter(|(_, r)| !r.is_empty()).collect()
        });
        keyed.collect()
    }
}
