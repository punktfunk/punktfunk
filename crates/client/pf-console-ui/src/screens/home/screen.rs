//! Home as the shell drives it. An input or a frame first brings focus to where the last step sent
//! it, then goes to the tree or to the games, whichever has focus. The games are a screen with a
//! tree of their own, drawn in the rectangle of an empty node.

use super::state::{Home, Spot, ACTIONS};
use super::view::{verb_id, Entry, Face, View, ViewProps, GAMES};
use super::*;
use crate::el::Id;
use crate::render::Painted;
use crate::screens::library::GRID;
use crate::view::Host;

/// Home as the shell has it: what it knows, what it looks like, and the games under the row, which
/// are a screen of their own with a tree of their own.
pub(crate) struct HomeScreen {
    state: Home,
    view: Host<ViewProps>,
    /// The focused host's games; the shell sets it ([`Self::wants_shelf`]).
    shelf: Option<Box<LibraryScreen>>,
    /// A scroll handed focus back to the row: a pointer resting on the games leaves it
    /// there until it moves off them.
    scrolled_up: bool,
    /// The last frame had titles under the row.
    under: bool,
    /// A finger drags the page up or down.
    held: bool,
    /// Where the last frame had the top of the games, px.
    top: f32,
}

impl HomeScreen {
    pub(crate) fn new() -> HomeScreen {
        let mut view = Host::new(View);
        view.tree().rest_whole();
        HomeScreen {
            state: Home::default(),
            view,
            shelf: None,
            scrolled_up: false,
            under: false,
            held: false,
            top: 0.0,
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
        let h = self.state.focused(hosts)?;
        let current =
            self.shelf.as_ref().is_some_and(|s| s.shelf_of(h)) && library_host == h.fp_hex;
        (self.state.rests() && h.paired && h.saved && h.online && !current).then_some(h)
    }

    pub(crate) fn set_shelf(&mut self, shelf: LibraryScreen) {
        self.shelf = Some(Box::new(shelf));
        if self.below() {
            self.state.go(Spot::Tile);
        }
    }

    /// The embedded games, focused or not: the warm-up fills them.
    pub(crate) fn shelf_mut(&mut self) -> Option<&mut LibraryScreen> {
        self.shelf.as_deref_mut()
    }

    /// The games the focus is in, for the launch hold and the running refresh.
    pub(crate) fn shelf(&self) -> Option<&LibraryScreen> {
        self.shelf.as_deref().filter(|_| self.below())
    }

    /// Browse games from the card's menu. `false` when there will be no games here to
    /// browse: an offline or unpaired card.
    pub(crate) fn browse(&mut self, hosts: &[HostRow]) -> bool {
        let focused = self.state.focused(hosts);
        self.state.browse = focused.is_some_and(|h| h.paired && h.online);
        self.state.browse
    }

    /// The focused tile's key: a host's, or an action tile's sentinel.
    pub(crate) fn focused_key(&self) -> Option<&str> {
        self.state.key.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn on_add_tile_for_test(&self) -> bool {
        self.focused_key() == Some(ADD_KEY)
    }

    /// Its row or what hangs from it moves by itself ([`Host::restless`]).
    pub(crate) fn moves(&self) -> bool {
        self.view.restless()
    }

    #[cfg(test)]
    pub(super) fn tree(&mut self) -> &mut crate::render::Tree {
        self.view.tree()
    }

    /// The place of the row's tile among `hosts`.
    #[cfg(test)]
    pub(super) fn cursor(&self, hosts: &[HostRow]) -> usize {
        self.state.at(hosts)
    }

    /// The verb focus is on.
    #[cfg(test)]
    pub(super) fn verb(&self) -> Option<usize> {
        match self.state.on {
            Spot::Verb(i) => Some(i),
            _ => None,
        }
    }

    /// Where the games go.
    #[cfg(test)]
    pub(super) fn shelf_rect(&mut self) -> Rect {
        self.view
            .tree()
            .room_from(GAMES)
            .expect("a frame was drawn")
    }

    /// Has the tree focus the tile of `key`, also before the first frame.
    #[cfg(test)]
    pub(super) fn focus_tile(&mut self, key: &str, ctx: &mut Ctx) {
        let fx = &mut Outbox::default();
        let props = self.settle(ctx, fx);
        self.view.show(props);
        self.focus(key, ctx, fx);
        assert_eq!(self.focused_key(), Some(key));
    }

    /// Focus is in the games, not the row.
    fn below(&self) -> bool {
        self.state.on == Spot::Games
    }

    /// The games drawn under the row: the focused card's.
    fn shelf_live(&self, hosts: &[HostRow]) -> bool {
        let focused = self.state.focused(hosts);
        (self.shelf.as_ref()).is_some_and(|s| focused.is_some_and(|h| s.shelf_of(h)))
    }

    /// The games have titles to walk, so focus can go down to them.
    fn games(&self, hosts: &[HostRow]) -> bool {
        self.shelf_live(hosts) && self.shelf.as_ref().is_some_and(|s| s.has_titles())
    }

    /// Out of the games `to` the row's tile or its first verb.
    fn go_up(&mut self, to: Spot) {
        self.state.go(to);
        if let Some(shelf) = self.shelf.as_mut() {
            shelf.set_quiet(true);
        }
    }

    fn props(&self, ctx: &Ctx) -> ViewProps {
        let slot = self.state.slot(ctx.hosts);
        let verbs = match &slot {
            Slot::Host(h) => verbs(&slot, ctx)
                .into_iter()
                .map(|v| (v, v.label(h)))
                .collect(),
            _ => Vec::new(),
        };
        let line = match self.shelf_live(ctx.hosts) {
            true => None,
            false if ctx.hosts.is_empty() => Some(pf_l10n::client::hosts_empty_body().into()),
            false => no_games(&slot),
        };
        ViewProps {
            tiles: entries(ctx),
            at: self.state.at(ctx.hosts),
            on: self.state.on,
            verbs,
            games: self.games(ctx.hosts),
            line,
            captions: grouping(ctx.settings) != "none",
            held: self.held,
        }
    }

    /// Brings focus to where it can be and was asked to go, before an input or a frame. Answers
    /// with what the view shows then.
    fn settle(&mut self, ctx: &mut Ctx, fx: &mut Outbox) -> ViewProps {
        self.state.keep(ctx.hosts);
        if self.below() && !self.shelf_live(ctx.hosts) {
            self.go_up(Spot::Tile);
        }
        let mut props = self.props(ctx);
        if matches!(self.state.on, Spot::Verb(i) if i >= props.verbs.len()) {
            self.state.go(Spot::Tile);
            props.on = Spot::Tile;
        }
        let Some(to) = self.state.ask.take() else {
            return props;
        };
        self.view.show(props);
        match to {
            Spot::Games => self.view.tree().leave(&mut |_, _| false),
            Spot::Verb(i) => self.focus(&verb_id(i), ctx, fx),
            Spot::Tile => {
                let key = keys(ctx).nth(self.state.at(ctx.hosts));
                if let Some(key) = key {
                    self.focus(&key, ctx, fx);
                }
            }
        }
        if let Some(shelf) = self.shelf.as_mut().filter(|_| to == Spot::Games) {
            shelf.set_quiet(false);
        }
        self.props(ctx)
    }

    /// The pointer over the games.
    fn pointer_below(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let below = self.below();
        let Some(shelf) = self.shelf.as_mut() else {
            return false;
        };
        // A step up from the games' top row is the row's, as Up is on the pad.
        if p.kind == (PointerKind::Scroll { up: true }) && shelf.at_top() {
            if below {
                self.go_up(Spot::Tile);
                self.scrolled_up = true;
            }
            return true;
        }
        if !below && shelf.has_titles() {
            // Once a scroll gave the row focus back, only a press or a scroll takes it.
            if self.scrolled_up
                && !matches!(p.kind, PointerKind::Press | PointerKind::Scroll { .. })
            {
                return false;
            }
            self.scrolled_up = false;
            shelf.set_quiet(false);
            self.state.go(Spot::Games);
            // A quiet shelf shows no focus, so a tap that wakes it only takes focus, as on
            // any card not yet focused. A mouse wakes it on hover first.
            if p.kind == PointerKind::Press {
                let take_focus = Pointer {
                    kind: PointerKind::Move,
                    ..p
                };
                shelf.pointer(take_focus, ctx, fx);
                return true;
            }
        }
        shelf.pointer(p, ctx, fx)
    }

    /// A finger's drag up or down. The row and the games under it go as one: up, the games scroll
    /// once the row is out of the way, and down, the row comes back once they stand on their top.
    /// Lifted, focus goes to what the finger left there. With no games there is nothing to move.
    fn pan_page(&mut self, p: Pointer) {
        let tree = self.view.tree();
        let left = tree.slides().map_or(0.0, |s| s.0);
        let offset = |s: &LibraryScreen| s.grid.borrow().offset(Id::new(GRID, 0));
        let scrolled = f64::from(self.shelf.as_deref().map_or(0.0, offset)).max(0.0);
        let mut games = |p| self.shelf.as_mut().is_some_and(|s| s.pan(p));
        match p.kind {
            PointerKind::PanStart { .. } if self.under => {
                self.held = tree.pan(p, &mut |_, _| false);
                // The games stop too, wherever on the page the finger is.
                if let Some(on) = tree.room_from(GAMES) {
                    let (x, y) = (on.center_x().into(), f64::from(on.top) + 1.0);
                    games(Pointer { x, y, ..p });
                }
            }
            PointerKind::Pan { dx, dy } => {
                let row = match dy < 0.0 {
                    true => dy.max(-left),
                    false => (dy - scrolled).max(0.0),
                };
                let kind = |dy| PointerKind::Pan { dx, dy };
                let p = Pointer {
                    kind: kind(row),
                    ..p
                };
                tree.pan(p, &mut |_, _| false);
                games(Pointer {
                    kind: kind(dy - row),
                    ..p
                });
            }
            PointerKind::Fling { vx, vy } => {
                self.held = false;
                let (row, on) = match scrolled > 0.0 || (left == 0.0 && vy < 0.0) {
                    true => (0.0, vy),
                    false => (vy, 0.0),
                };
                let kind = |vy| PointerKind::Fling { vx, vy };
                let p = Pointer {
                    kind: kind(row),
                    ..p
                };
                tree.pan(p, &mut |_, _| false);
                games(Pointer {
                    kind: kind(on),
                    ..p
                });
                let up = tree.slides().is_some_and(|s| s.1);
                match (up, self.below()) {
                    (true, false) => self.state.go(Spot::Games),
                    (false, true) => {
                        self.go_up(Spot::Tile);
                        self.scrolled_up = true;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn focus(&mut self, id: &str, ctx: &mut Ctx, fx: &mut Outbox) {
        let state = &mut self.state;
        let step = |msg, fx: &mut Outbox| state.step(msg, ctx, fx);
        self.view.focus(id, fx, step);
    }
}

/// The keys of the row's tiles: the hosts', then the actions'.
pub(super) fn keys<'c>(ctx: &'c Ctx) -> impl Iterator<Item = String> + 'c {
    let actions = &ACTIONS[..2 + usize::from(offer(ctx).is_some())];
    let actions = actions.iter().map(|k| k.to_string());
    ctx.hosts.iter().map(|h| h.key.clone()).chain(actions)
}

/// What the row shows. The first card of each band carries its name.
fn entries(ctx: &Ctx) -> Vec<Entry> {
    let (default, grouping) = (default_key(ctx.hosts, ctx.settings), grouping(ctx.settings));
    let entry = |(i, key): (usize, String)| {
        let slot = slot_at(i, ctx.hosts);
        let band = |i: usize| ctx.hosts.get(i).and_then(|h| group_of(h, grouping));
        let caption = band(i).filter(|here| i == 0 || band(i - 1).as_ref() != Some(here));
        let face = match slot {
            Slot::Host(h) => Face::Host {
                host: Box::new(h.clone()),
                starred: is_default(h, default),
                side: playing_side(ctx, h),
            },
            Slot::AddHost => Face::Add,
            Slot::Rescan => Face::Rescan,
            Slot::Update => Face::Update(offer(ctx).unwrap_or_default().to_owned()),
        };
        Entry {
            key,
            face: Painted::new(face),
            caption,
        }
    };
    keys(ctx).enumerate().map(entry).collect()
}

impl ScreenView for HomeScreen {
    /// OK went down: the plate dips under the focused card, verb, or poster.
    fn press(&mut self) {
        let below = self.below();
        match self.shelf.as_mut().filter(|_| below) {
            Some(shelf) => shelf.press(),
            None => self.view.tree().press(),
        }
    }

    /// A finger's drag along the row takes the row with it, and one up or down the page. One along
    /// the games moves nothing.
    fn pan(&mut self, p: Pointer) -> bool {
        if self.held || p.kind == (PointerKind::PanStart { horizontal: false }) {
            self.pan_page(p);
            return true;
        }
        let games = self.view.tree().room_from(GAMES);
        self.view.tree().pan(p, &mut |_, _| false) || self.under && games.is_some_and(|r| p.hits(r))
    }

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let props = self.settle(ctx, fx);
        if self.below() {
            let shelf = self.shelf.as_mut()?;
            let up = ev == MenuEvent::Move(MenuDir::Up) && shelf.at_top();
            if up || ev == MenuEvent::Back {
                self.go_up(if up { Spot::Verb(0) } else { Spot::Tile });
                self.settle(ctx, fx);
                return Some(MenuPulse::Move);
            }
            return shelf.menu(ev, ctx, fx);
        }
        let state = &mut self.state;
        let step = |msg, fx: &mut Outbox| state.step(msg, ctx, fx);
        let pulse = self.view.menu(props, ev, fx, step);
        self.settle(ctx, fx);
        pulse
    }

    /// Only the focused card activates. A press that also connected would start a session
    /// for a host that was merely aimed at. A verb acts on the first press.
    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        self.settle(ctx, fx);
        let games = self.view.tree().room_from(GAMES);
        if self.shelf_live(ctx.hosts) && games.is_some_and(|r| p.hits(r)) {
            return self.pointer_below(p, ctx, fx);
        }
        if self.below() && matches!(p.kind, PointerKind::Move | PointerKind::Press) {
            self.go_up(Spot::Tile);
        }
        if p.kind == PointerKind::Move {
            self.scrolled_up = false;
        }
        let props = self.settle(ctx, fx);
        let state = &mut self.state;
        let step = |msg, fx: &mut Outbox| state.step(msg, ctx, fx);
        self.view.pointer(props, p, fx, step)
    }

    /// The focused tile as a screen reader speaks it: the name, then what the card draws
    /// round it — the line, the preset, the star and who plays.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        if let Some(shelf) = self.shelf() {
            return shelf.announcement(ctx);
        }
        let hosts = ctx.hosts;
        let slot = self.state.slot(hosts);
        if let (Spot::Verb(i), Slot::Host(h)) = (self.state.on, &slot) {
            if let Some(verb) = verbs(&slot, ctx).get(i) {
                return Some(verb.label(h).trim_end_matches('\u{2026}').to_string());
            }
        }
        let say = |(title, sub): (&str, Cow<str>)| format!("{title}, {sub}");
        Some(match slot {
            Slot::Host(h) => {
                let s = host_status(h);
                let line = status(ctx.ui, h, &s, playing_side(ctx, h)).0;
                let mut say = format!("{}, {line}", h.name);
                if let Some((p, _)) = preset(h, &s) {
                    say += &format!(", {}", p.name);
                }
                if is_default(h, default_key(hosts, ctx.settings)) {
                    say += &format!(", {}", pf_l10n::client::hostcard_default_host());
                }
                if let Some(p) = h.remembered() {
                    let who = pf_l10n::client::hostcard_playing_as(&p.display_name);
                    say += &format!(", {who}");
                }
                say
            }
            Slot::AddHost => say(action_text(ActionTile::AddHost)),
            Slot::Rescan => say(action_text(ActionTile::Rescan)),
            Slot::Update => say(action_text(ActionTile::Update(
                offer(ctx).unwrap_or_default(),
            ))),
        })
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some(shelf) = self.shelf() {
            return shelf.hints(ctx);
        }
        let word = match on_ok(&self.state.slot(ctx.hosts)) {
            OnOk::Add => pf_l10n::client::hosts_add(),
            OnOk::Rescan => pf_l10n::client::hosts_rescan(),
            OnOk::Update => pf_l10n::client::appupdate_show(),
            OnOk::Pair(_) => pf_l10n::console::console_card_pair(),
            OnOk::Games => pf_l10n::console::console_verb_games(),
            OnOk::WakeConnect(_) => pf_l10n::console::console_hint_wake_connect(),
            OnOk::Connect(_) => pf_l10n::common::common_connect(),
        };
        let mut hints = vec![Hint::new(HintKey::Confirm, word)];
        if self.state.focused(ctx.hosts).is_some() {
            hints.push(Hint::new(
                HintKey::Secondary,
                pf_l10n::console::console_hint_options(),
            ));
        }
        hints.push(Hint::new(
            HintKey::Tertiary,
            pf_l10n::client::hosts_open_settings(),
        ));
        if ctx.device.can_quit() {
            hints.push(Hint::new(
                HintKey::Back,
                pf_l10n::console::console_hint_quit(),
            ));
        }
        hints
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
        // What comes of a frame is a focus that landed, which asks the shell for nothing.
        let fx = &mut Outbox::default();
        let props = self.settle(ctx, fx);
        self.under = props.games;
        let ui = ctx.ui;
        let step = |s: &mut Self, msg| {
            s.state.step(msg, ctx, fx);
            let props = s.props(ctx);
            s.under = props.games;
            props
        };
        Host::frame(
            self,
            |s| &mut s.view,
            props,
            canvas,
            ui,
            fonts,
            rect,
            k,
            dt,
            step,
        );
        if !self.shelf_live(ctx.hosts) {
            return;
        }
        // To the content's foot, not the screen's: the grid runs on under the band by its own
        // clip, and measures its last row against this edge.
        if let (Some(shelf), Some(games)) = (&mut self.shelf, self.view.tree().room_from(GAMES)) {
            let by = games.top - std::mem::replace(&mut self.top, games.top);
            shelf.grid.get_mut().carry(by);
            shelf.draw(canvas, games, k, dt, fonts, ctx);
        }
        if self.state.browse && self.games(ctx.hosts) {
            self.state.go(Spot::Games);
        }
    }

    fn title(&self) -> String {
        pf_l10n::console::console_home_title().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::Work;
    use pf_client_core::trust::Settings;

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
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let two = [host("a"), host("b")];
        let three = [host("a"), host("x"), host("b")];
        let mut ctx = Ctx {
            hosts: &two,
            ..Ctx::test(&mut settings, &library)
        };
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        let mut s = HomeScreen::new();
        let mut fx = Outbox::default();
        let mut work = |s: &mut HomeScreen, ctx: &mut Ctx| {
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, ctx);
            s.view.tree().last()
        };
        work(&mut s, &mut ctx);
        assert_eq!(work(&mut s, &mut ctx), Work::default());
        assert!(s.props(&ctx) == s.props(&ctx), "the component does not run");
        s.menu(MenuEvent::Move(MenuDir::Right), &mut ctx, &mut fx);
        let moved = work(&mut s, &mut ctx);
        assert_eq!(work(&mut s, &mut ctx), Work::default(), "only motion");
        ctx.hosts = &three;
        let came = work(&mut s, &mut ctx);
        assert_eq!(work(&mut s, &mut ctx), Work::default());
        println!("a focus move: {moved:?}, a host appearing: {came:?}");
        assert_eq!((moved.edits, moved.layouts), (2, 0), "the two cards' lift");
        assert_eq!(s.focused_key(), Some("b"));
        assert_eq!(came.layouts, 1);
    }
}
