//! Home with the games under its row. The games are a screen of their own with a tree of their own,
//! drawn in the rectangle of an empty node: an input goes to them or to the row, whichever has
//! focus or is under the pointer. The rest of Home is [`Home`] and its component.

use super::state::{Home, Msg, Spot};
use super::view::GAMES;
use super::*;
use crate::screens::library::PAGE;
use crate::screens::Raw;
use crate::view::Hosted;

pub(crate) struct HomeScreen {
    view: Hosted<Home>,
    /// A scroll handed focus back to the row: a pointer resting on the games leaves it
    /// there until it moves off them.
    scrolled_up: bool,
}

impl HomeScreen {
    pub(crate) fn new() -> HomeScreen {
        HomeScreen {
            view: Hosted::of(Home::default()),
            scrolled_up: false,
        }
    }

    /// The host whose games the row wants now: the one it rests on, when paired, saved and online,
    /// and when `library_host` (the host of the fetch the shared list answers) is not already
    /// its. A sleeping host is left alone: a fetch wakes it.
    pub(crate) fn wants_shelf<'h>(
        &self,
        hosts: &'h [HostRow],
        library_host: &str,
    ) -> Option<&'h HostRow> {
        let h = self.view.focused(hosts)?;
        let current =
            self.view.shelf.as_ref().is_some_and(|s| s.shelf_of(h)) && library_host == h.fp_hex;
        (self.view.rests() && h.paired && h.saved && h.online && !current).then_some(h)
    }

    pub(crate) fn set_shelf(&mut self, shelf: LibraryScreen, ctx: &mut Ctx, fx: &mut Outbox) {
        self.view.tell(Msg::Shelf(Box::new(shelf)), ctx, fx);
    }

    /// The embedded games, focused or not: the warm-up fills them.
    pub(crate) fn shelf_mut(&mut self) -> Option<&mut LibraryScreen> {
        self.view.state_mut().shelf.as_deref_mut()
    }

    /// The games the focus is in, for the launch hold and the running refresh.
    pub(crate) fn shelf(&self) -> Option<&LibraryScreen> {
        self.view.shelf()
    }

    /// Browse games from the card's menu. `false` when there will be no games here to
    /// browse: an offline or unpaired card.
    pub(crate) fn browse(&mut self, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        self.view.tell(Msg::Browse, ctx, fx).is_some()
    }

    /// The focused tile's key: a host's, or an action tile's sentinel.
    pub(crate) fn focused_key(&self) -> Option<&str> {
        self.view.key.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn on_add_tile_for_test(&self) -> bool {
        self.focused_key() == Some(ADD_KEY)
    }

    #[cfg(test)]
    pub(super) fn tree(&mut self) -> &mut crate::render::Tree {
        self.view.tree()
    }

    /// The place of the row's tile among `hosts`.
    #[cfg(test)]
    pub(super) fn cursor(&self, hosts: &[HostRow]) -> usize {
        self.view.at(hosts)
    }

    /// The verb focus is on.
    #[cfg(test)]
    pub(super) fn verb(&self) -> Option<usize> {
        match self.view.on {
            Spot::Verb(i) => Some(i),
            _ => None,
        }
    }

    /// Where the games go.
    #[cfg(test)]
    pub(super) fn shelf_rect(&mut self) -> Rect {
        self.tree().room_from(GAMES).expect("a frame was drawn")
    }

    /// Has the tree focus the tile of `key`, also before the first frame.
    #[cfg(test)]
    pub(super) fn focus_tile(&mut self, key: &str, ctx: &mut Ctx) {
        let mut fx = Outbox {
            focus: Some(crate::screens::Focus::On(key.into())),
            ..Outbox::default()
        };
        self.view.follow(ctx, &mut fx);
        assert_eq!(self.focused_key(), Some(key));
    }

    /// Home over the games of `host`.
    #[cfg(test)]
    pub(super) fn with_games(host: &HostRow) -> HomeScreen {
        let mut home = HomeScreen::new();
        home.view.state_mut().shelf = Some(Box::new(LibraryScreen::embedded(host)));
        home
    }

    /// The pointer over the games.
    fn pointer_below(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let Some(shelf) = self.view.shelf.as_ref() else {
            return false;
        };
        let (below, titles) = (self.view.below(), shelf.has_titles());
        // A step up from the games' top row is the row's, as Up is on the pad.
        if p.kind == (PointerKind::Scroll { up: true }) && shelf.at_top() {
            if below {
                self.view.tell(Msg::Go(Spot::Tile), ctx, fx);
                self.scrolled_up = true;
            }
            return true;
        }
        let mut p = p;
        if !below && titles {
            // Once a scroll gave the row focus back, only a press or a scroll takes it.
            if self.scrolled_up
                && !matches!(p.kind, PointerKind::Press | PointerKind::Scroll { .. })
            {
                return false;
            }
            self.scrolled_up = false;
            self.view.tell(Msg::Go(Spot::Games), ctx, fx);
            // A quiet shelf shows no focus, so a tap that wakes it only takes focus, as on
            // any card not yet focused. A mouse wakes it on hover first.
            if p.kind == PointerKind::Press {
                p.kind = PointerKind::Move;
                if let Some(shelf) = self.shelf_mut() {
                    shelf.pointer(p, ctx, fx);
                }
                return true;
            }
        }
        self.shelf_mut().is_some_and(|s| s.pointer(p, ctx, fx))
    }

    fn pan_games(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) {
        if let Some(shelf) = self.shelf_mut() {
            shelf.raw(Raw::Finger(p), ctx, fx);
        }
    }

    /// A finger's drag up or down. The row and the games under it go as one: up, the games scroll
    /// once the row is out of the way, and down, the row comes back once they stand on their top.
    /// Lifted, focus goes to what the finger left there. With no games there is nothing to move.
    fn pan_page(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) {
        let left = self.view.tree().slides().map_or(0.0, |s| s.0);
        let offset = |s: &LibraryScreen| s.peek().offset(PAGE);
        let scrolled = self.view.shelf.as_deref().and_then(offset);
        let scrolled = f64::from(scrolled.unwrap_or(0.0)).max(0.0);
        let with = |kind| Pointer { kind, ..p };
        match p.kind {
            PointerKind::PanStart { .. } if self.view.games(ctx.hosts) => {
                let held = self.view.raw(Raw::Finger(p), ctx, fx);
                self.view.tell(Msg::Held(held), ctx, fx);
                // The games stop too, wherever on the page the finger is.
                if let Some(on) = self.view.tree().room_from(GAMES) {
                    let (x, y) = (on.center_x().into(), f64::from(on.top) + 1.0);
                    self.pan_games(Pointer { x, y, ..p }, ctx, fx);
                }
            }
            PointerKind::Pan { dx, dy } => {
                let row = match dy < 0.0 {
                    true => dy.max(-left),
                    false => (dy - scrolled).max(0.0),
                };
                let by = |dy| with(PointerKind::Pan { dx, dy });
                self.view.raw(Raw::Finger(by(row)), ctx, fx);
                self.pan_games(by(dy - row), ctx, fx);
            }
            PointerKind::Fling { vx, vy } => {
                let (row, on) = match scrolled > 0.0 || (left == 0.0 && vy < 0.0) {
                    true => (0.0, vy),
                    false => (vy, 0.0),
                };
                let by = |vy| with(PointerKind::Fling { vx, vy });
                self.view.raw(Raw::Finger(by(row)), ctx, fx);
                self.pan_games(by(on), ctx, fx);
                self.view.tell(Msg::Held(false), ctx, fx);
                let up = self.view.tree().slides().is_some_and(|s| s.1);
                match (up, self.view.below()) {
                    (true, false) => drop(self.view.tell(Msg::Go(Spot::Games), ctx, fx)),
                    (false, true) => {
                        self.view.tell(Msg::Go(Spot::Tile), ctx, fx);
                        self.scrolled_up = true;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl ScreenView for HomeScreen {
    /// OK went down: the plate dips under the focused card, verb, or poster.
    fn press(&mut self) {
        match self.view.below() {
            true => self.shelf_mut().into_iter().for_each(ScreenView::press),
            false => self.view.press(),
        }
    }

    /// A finger's drag along the row takes the row with it, and one up or down the page. One along
    /// the games moves nothing.
    fn raw(&mut self, input: Raw, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let Raw::Finger(p) = input else {
            return self.view.raw(input, ctx, fx);
        };
        if self.view.held || p.kind == (PointerKind::PanStart { horizontal: false }) {
            self.pan_page(p, ctx, fx);
            return true;
        }
        let games = self.view.tree().room_from(GAMES);
        let drags = p.kind != PointerKind::LongPress && self.view.games(ctx.hosts);
        self.view.raw(input, ctx, fx) || drags && games.is_some_and(|r| p.hits(r))
    }

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        self.view.catch_up(ctx, fx);
        let Some(shelf) = self.view.shelf() else {
            return self.view.menu(ev, ctx, fx);
        };
        let up = ev == MenuEvent::Move(MenuDir::Up) && shelf.at_top();
        if up || ev == MenuEvent::Back {
            let to = if up { Spot::Verb(0) } else { Spot::Tile };
            return self.view.tell(Msg::Go(to), ctx, fx);
        }
        self.shelf_mut()?.menu(ev, ctx, fx)
    }

    /// Only the focused card activates. A press that also connected would start a session
    /// for a host that was merely aimed at. A verb acts on the first press.
    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        self.view.catch_up(ctx, fx);
        let games = self.view.tree().room_from(GAMES);
        if self.view.shelf_live(ctx.hosts) && games.is_some_and(|r| p.hits(r)) {
            return self.pointer_below(p, ctx, fx);
        }
        if self.view.below() && matches!(p.kind, PointerKind::Move | PointerKind::Press) {
            self.view.tell(Msg::Go(Spot::Tile), ctx, fx);
        }
        if p.kind == PointerKind::Move {
            self.scrolled_up = false;
        }
        self.view.pointer(p, ctx, fx)
    }

    fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        self.view.render(canvas, rect, k, dt, fonts, ctx);
        let games = self.view.tree().room_from(GAMES);
        let Some(games) = games.filter(|_| self.view.shelf_live(ctx.hosts)) else {
            return;
        };
        // To the content's foot, not the screen's: the games run on under the hint bar by their own
        // clip, and measure their last row against this edge.
        let mut asked = std::mem::take(self.view.outbox());
        if let Some(shelf) = self.shelf_mut() {
            // The shell takes one outbox from this screen: the games add to it.
            *shelf.outbox() = asked;
            shelf.render(canvas, games, k, dt, fonts, ctx);
            asked = std::mem::take(shelf.outbox());
        }
        *self.view.outbox() = asked;
    }

    fn catch_up(&mut self, ctx: &mut Ctx, fx: &mut Outbox) {
        self.view.catch_up(ctx, fx);
    }

    fn moves(&self) -> bool {
        self.view.moves()
    }

    fn asked(&mut self) -> Option<&mut Outbox> {
        self.view.asked()
    }

    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        self.view.announcement(ctx)
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        self.view.hints(ctx)
    }

    fn title(&self) -> String {
        self.view.title()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::Work;
    use crate::testbed::Testbed;
    use crate::view::Drawn;

    fn host(key: &str) -> HostRow {
        HostRow {
            fp_hex: key.into(),
            ..HostRow::fixture(key, key)
        }
    }

    /// What a frame costs: nothing where nothing changed, the cards' and the verbs' attributes for
    /// a focus move, one card's nodes for a host that appears.
    #[test]
    fn a_frame_edits_what_changed_and_an_unchanged_one_nothing() {
        let mut bed = Testbed::new(HomeScreen::new(), &[host("a"), host("b")]);
        let work = |bed: &mut Testbed<HomeScreen>| {
            bed.frames(1);
            bed.screen.view.tree().last()
        };
        work(&mut bed);
        assert_eq!(work(&mut bed), Work::default());
        let same = bed.with(|s, ctx, _| s.view.props(ctx) == s.view.props(ctx));
        assert!(same, "the component does not run");
        bed.go(MenuDir::Right);
        let moved = work(&mut bed);
        assert_eq!(work(&mut bed), Work::default(), "only motion");
        bed.hosts.insert(1, host("x"));
        let came = work(&mut bed);
        assert_eq!(work(&mut bed), Work::default());
        println!("a focus move: {moved:?}, a host appearing: {came:?}");
        assert_eq!((moved.edits, moved.layouts), (2, 0), "the two cards' lift");
        assert_eq!(bed.screen.focused_key(), Some("b"));
        assert_eq!(came.layouts, 1);
    }

    /// The games under the row draw in the same frame, and what was asked for before stays.
    #[test]
    fn what_a_frame_asks_for_passes_the_games() {
        use crate::model::ConsoleCmd;
        let host = host("a");
        let mut bed = Testbed::new(HomeScreen::with_games(&host), std::slice::from_ref(&host));
        bed.fx.cmds.push(ConsoleCmd::Probe);
        bed.frames(2);
        assert!(bed.screen.view.shelf_live(&bed.hosts), "they are drawn");
        assert_eq!(bed.fx.cmds, [ConsoleCmd::Probe]);
    }
}
