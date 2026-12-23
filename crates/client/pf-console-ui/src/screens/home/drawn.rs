//! Home drawn by hand from its cursor's spring, for the component to be compared with.

use super::*;
use crate::anim::{entrances, Entrance, EntranceAt, Spring};
use crate::anim::{BUMP_C, BUMP_K, BUMP_V, ENTER_RISE, ENTER_SCALE, SPRING_C, SPRING_K};
use crate::el::{Axis, El, Group, Id, Tree};
use crate::grid::{step_cursor, StepResult};
use crate::screens::ConnectIntent;
use crate::theme::{Frame, Tone, Type};
use crate::widgets::heading::{self, Kind};
use crate::widgets::{Look, Pill, Size};

pub(super) fn verb_id(i: usize) -> Id {
    Id::new("verb", i)
}

pub(crate) struct HomeScreen {
    pub(super) cursor: i32,
    pub(super) anim: Spring,
    pub(super) bump: Spring,
    /// Last-seen tile keys. Discovery churns the list; focus follows the key.
    pub(super) keys: Vec<String>,
    /// Tiles at their drawn size, lift and entrance included, culled ones too: a direction
    /// reaches past the edge, and a pointer hits the card as drawn, not its neighbour's.
    pub(super) tree: Tree,
    /// Mount entrance. `None` until the first frame (no clock in the constructor)
    /// and again once finished. [`Self::entrance_armed`] stops it re-arming.
    entrance: Option<Entrance>,
    entrance_armed: bool,
    /// The focused host's games; the shell sets it ([`Self::wants_shelf`]).
    pub(super) shelf: Option<Box<LibraryScreen>>,
    /// Focus is in the games, not the row.
    pub(super) below: bool,
    /// Browse games asked for the games; focus goes down once they have titles.
    browse: bool,
    /// Where the games were last drawn, for the pointer.
    pub(super) shelf_rect: Rect,
    /// Focus is on the focused card's verb `i`, not the card.
    pub(super) verb: Option<usize>,
    /// How far the row and verbs have slid up for the games, px.
    pub(super) page: Spring,
    /// A scroll handed focus back to the row: a pointer resting on the games leaves it
    /// there until it moves off them.
    scrolled_up: bool,
}

impl HomeScreen {
    pub(crate) fn new() -> HomeScreen {
        HomeScreen {
            cursor: 0,
            anim: Spring::rest(0.0),
            bump: Spring::rest(0.0),
            keys: Vec::new(),
            tree: Tree::new(),
            entrance: None,
            entrance_armed: false,
            shelf: None,
            below: false,
            browse: false,
            shelf_rect: Rect::new_empty(),
            verb: None,
            page: Spring::rest(0.0),
            scrolled_up: false,
        }
    }

    /// The host whose games the row wants now: the focused one once the carousel rests
    /// on it, when paired, saved and online, and when `library_host` (the host of the fetch
    /// the shared list answers) is not already its. A sleeping host is left alone: a fetch
    /// wakes it.
    pub(crate) fn wants_shelf<'h>(
        &self,
        hosts: &'h [HostRow],
        library_host: &str,
    ) -> Option<&'h HostRow> {
        let h = self.focused(hosts)?;
        let settled = (self.anim.pos - f64::from(self.cursor)).abs() < 0.05;
        let current =
            self.shelf.as_ref().is_some_and(|s| s.shelf_of(h)) && library_host == h.fp_hex;
        (settled && h.paired && h.saved && h.online && !current).then_some(h)
    }

    pub(crate) fn set_shelf(&mut self, shelf: LibraryScreen) {
        self.shelf = Some(Box::new(shelf));
        self.below = false;
    }

    /// The embedded games, focused or not: the warm-up fills them.
    pub(crate) fn shelf_mut(&mut self) -> Option<&mut LibraryScreen> {
        self.shelf.as_deref_mut()
    }

    /// The games the focus is in, for the launch hold and the running refresh.
    pub(crate) fn shelf(&self) -> Option<&LibraryScreen> {
        self.shelf.as_deref().filter(|_| self.below)
    }

    /// Browse games from the card's menu. `false` when there will be no games here to
    /// browse: an offline or unpaired card.
    pub(crate) fn browse(&mut self, hosts: &[HostRow]) -> bool {
        self.browse = self.focused(hosts).is_some_and(|h| h.paired && h.online);
        self.browse
    }

    /// The games drawn under the row: the focused card's.
    fn shelf_live(&self, hosts: &[HostRow]) -> bool {
        let focused = self.focused(hosts);
        (self.shelf.as_ref()).is_some_and(|s| focused.is_some_and(|h| s.shelf_of(h)))
    }

    /// Hand focus down to the games, if they have titles.
    fn go_below(&mut self, hosts: &[HostRow]) -> Option<MenuPulse> {
        if !self.shelf_live(hosts) {
            return Some(MenuPulse::Boundary);
        }
        let shelf = self.shelf.as_mut()?;
        if !shelf.has_titles() {
            return Some(MenuPulse::Boundary);
        }
        shelf.set_quiet(false);
        self.below = true;
        self.browse = false;
        self.verb = None;
        Some(MenuPulse::Move)
    }

    /// Out of the games: to the first verb, where Down came from, or to the card.
    fn go_up(&mut self, to_verbs: bool) {
        self.below = false;
        self.verb = to_verbs.then_some(0);
        if let Some(shelf) = self.shelf.as_mut() {
            shelf.set_quiet(true);
        }
    }

    /// Focus follows the tile key, not the index. `update` holds the update tile.
    fn reconcile(&mut self, hosts: &[HostRow], update: bool) {
        let keys: Vec<String> = hosts
            .iter()
            .map(|h| h.key.clone())
            .chain([ADD_KEY.to_string(), SCAN_KEY.to_string()])
            .chain(update.then(|| UPDATE_KEY.to_string()))
            .collect();
        if keys != self.keys {
            let followed = self
                .keys
                .get(self.cursor as usize)
                .and_then(|old| keys.iter().position(|k| k == old));
            self.cursor = followed.unwrap_or(self.cursor as usize).min(keys.len() - 1) as i32;
            // Leave the spring; render chases the new cursor so the strip animates.
            self.keys = keys;
        }
    }

    fn focused<'h>(&self, hosts: &'h [HostRow]) -> Option<&'h HostRow> {
        hosts.get(self.cursor as usize)
    }

    /// The focused tile's key: a host's, or an action tile's sentinel.
    pub(crate) fn focused_key(&self) -> Option<&str> {
        self.keys
            .get(self.cursor.max(0) as usize)
            .map(String::as_str)
    }

    #[cfg(test)]
    pub(crate) fn on_add_tile_for_test(&self) -> bool {
        self.focused_key() == Some(ADD_KEY)
    }

    fn slot<'h>(&self, hosts: &'h [HostRow]) -> Slot<'h> {
        slot_at(self.cursor.max(0) as usize, hosts)
    }

    pub(super) fn tile_id(key: &str) -> Id {
        Id::new(key, 0)
    }

    fn index_of(&self, id: Id) -> Option<usize> {
        self.keys.iter().position(|k| Self::tile_id(k) == id)
    }

    /// Left or Right through the tree. With no rects yet, or at an end, the index step
    /// moves or bumps.
    fn travel(&mut self, dir: MenuDir, len: usize) -> Option<MenuPulse> {
        self.browse = false;
        self.verb = None;
        let focused = self
            .keys
            .get(self.cursor.max(0) as usize)
            .map(|k| Self::tile_id(k));
        self.tree.set_focus(focused);
        match self.tree.move_focus(dir).and_then(|id| self.index_of(id)) {
            Some(i) => {
                self.cursor = i as i32;
                Some(MenuPulse::Move)
            }
            None => self.step(if dir == MenuDir::Left { -1 } else { 1 }, len, false),
        }
    }

    /// The painted card under `p`, by key: discovery can reorder the row between draw and
    /// press.
    fn pick(&self, p: Pointer, len: usize) -> Option<usize> {
        let i = self.index_of(self.tree.hit(p.x as f32, p.y as f32)?)?;
        (i < len).then_some(i)
    }

    fn step(&mut self, delta: i32, len: usize, clamp: bool) -> Option<MenuPulse> {
        self.verb = None;
        match step_cursor(self.cursor, len, delta, clamp) {
            StepResult::Moved(to) => {
                self.cursor = to;
                Some(MenuPulse::Move)
            }
            StepResult::Boundary => {
                self.bump = Spring {
                    pos: self.bump.pos,
                    vel: -BUMP_V * f64::from(delta.signum()),
                };
                Some(MenuPulse::Boundary)
            }
        }
    }
}

impl ScreenView for HomeScreen {
    /// OK went down: the plate dips under the focused card, verb, or poster.
    fn press(&mut self) {
        match self.shelf.as_mut().filter(|_| self.below) {
            Some(shelf) => shelf.press(),
            None => self.tree.press(),
        }
    }

    /// A finger drag on the games scrolls them. Lifted with them pulled down past their
    /// top, it hands focus back to the row.
    fn pan(&mut self, p: Pointer) -> bool {
        let Some(shelf) = self.shelf.as_mut().filter(|_| self.below) else {
            return false;
        };
        let taken = shelf.pan(p);
        if taken && matches!(p.kind, PointerKind::Fling { .. }) && shelf.pulled_past_top() {
            self.go_up(false);
            self.scrolled_up = true;
        }
        taken
    }

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        self.reconcile(ctx.hosts, offer(ctx).is_some());
        if self.below && !self.shelf_live(ctx.hosts) {
            self.go_up(false);
        }
        if self.below {
            let shelf = self.shelf.as_mut()?;
            let up = ev == MenuEvent::Move(MenuDir::Up) && shelf.at_top();
            if up || ev == MenuEvent::Back {
                self.go_up(up);
                return Some(MenuPulse::Move);
            }
            return shelf.menu(ev, ctx, fx);
        }
        let len = self.keys.len();
        let slot = self.slot(ctx.hosts);
        let on = verbs(&slot, ctx);
        if let Some(i) = self.verb {
            match ev {
                MenuEvent::Move(MenuDir::Left) if i > 0 => {
                    self.verb = Some(i - 1);
                    return Some(MenuPulse::Move);
                }
                MenuEvent::Move(MenuDir::Right) if i + 1 < on.len() => {
                    self.verb = Some(i + 1);
                    return Some(MenuPulse::Move);
                }
                MenuEvent::Move(MenuDir::Left | MenuDir::Right) => {
                    return Some(MenuPulse::Boundary)
                }
                MenuEvent::Move(MenuDir::Up) | MenuEvent::Back => {
                    self.verb = None;
                    return Some(MenuPulse::Move);
                }
                MenuEvent::Move(MenuDir::Down) => return self.go_below(ctx.hosts),
                MenuEvent::Confirm => {
                    if let (Some(&v), Slot::Host(h)) = (on.get(i), slot) {
                        run_verb(v, h, ctx, fx);
                    }
                    return Some(MenuPulse::Confirm);
                }
                // The pad shortcuts act on the card, as they do from it.
                _ => {}
            }
        }
        match ev {
            MenuEvent::Move(dir @ (MenuDir::Left | MenuDir::Right)) => self.travel(dir, len),
            MenuEvent::JumpBack => self.step(-5, len, true),
            MenuEvent::JumpForward => self.step(5, len, true),
            MenuEvent::Confirm => {
                match on_ok(&self.slot(ctx.hosts)) {
                    OnOk::Add => fx.push(Screen::AddHost(
                        crate::screens::add_host::AddHostScreen::new(),
                    )),
                    OnOk::Rescan => {
                        fx.cmds.push(ConsoleCmd::Probe);
                        fx.toast = Some(pf_l10n::client::hosts_scanning().into());
                    }
                    OnOk::Update => {
                        let update = ctx.device.update.as_ref();
                        if let Some(screen) = update.and_then(crate::screens::update::open) {
                            fx.push(screen);
                        }
                    }
                    OnOk::Pair(h) => fx.push(Screen::Pair(crate::screens::pair::PairScreen::new(
                        h,
                        &ctx.device.name,
                        crate::screens::pair::Offer::Any,
                    ))),
                    OnOk::Games => fx.tab = Some(crate::shell::Tab::Games),
                    OnOk::WakeConnect(h) => fx.cmds.push(ConsoleCmd::wake(&h.key, true)),
                    OnOk::Connect(h) => {
                        fx.connect = Some(ConnectIntent::to_host(h, None));
                    }
                }
                Some(MenuPulse::Confirm)
            }
            // The card's menu: Y on a pad, OK held on a remote.
            MenuEvent::Secondary => match self.focused(ctx.hosts) {
                Some(h) => {
                    fx.options(crate::screens::card_menu::CardMenu::for_host(h));
                    Some(MenuPulse::Confirm)
                }
                None => Some(MenuPulse::Boundary),
            },
            // Sector is the ring; this carousel steps on `Move`.
            MenuEvent::Sector(_) | MenuEvent::Menu => None,
            MenuEvent::Tertiary => {
                fx.tab = Some(crate::shell::Tab::Settings);
                Some(MenuPulse::Confirm)
            }
            MenuEvent::Back => {
                fx.pop(); // a root's pop focuses its tab (shell rule)
                None
            }
            // Up is the tab strip's.
            MenuEvent::Move(MenuDir::Up) => Some(MenuPulse::Boundary),
            MenuEvent::Move(MenuDir::Down) if on.is_empty() => self.go_below(ctx.hosts),
            MenuEvent::Move(MenuDir::Down) => {
                self.verb = Some(0);
                Some(MenuPulse::Move)
            }
        }
    }

    /// Only the focused card activates. A press that also connected would start a session
    /// for a host that was merely aimed at. A verb acts on the first press.
    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        self.reconcile(ctx.hosts, offer(ctx).is_some());
        if self.shelf_live(ctx.hosts) && p.hits(self.shelf_rect) {
            let Some(shelf) = self.shelf.as_mut() else {
                return false;
            };
            // A step up from the games' top row is the row's, as Up is on the pad.
            if p.kind == (PointerKind::Scroll { up: true }) && shelf.at_top() {
                if self.below {
                    self.go_up(false);
                    self.scrolled_up = true;
                }
                return true;
            }
            if !self.below && shelf.has_titles() {
                // Once a scroll gave the row focus back, only a press or a scroll takes it.
                if self.scrolled_up
                    && !matches!(p.kind, PointerKind::Press | PointerKind::Scroll { .. })
                {
                    return false;
                }
                self.scrolled_up = false;
                shelf.set_quiet(false);
                self.below = true;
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
            return shelf.pointer(p, ctx, fx);
        }
        if self.below && matches!(p.kind, PointerKind::Move | PointerKind::Press) {
            self.go_up(false);
        }
        if p.kind == PointerKind::Move {
            self.scrolled_up = false;
        }
        let hit = self.tree.hit(p.x as f32, p.y as f32);
        let verb = (0..verbs(&self.slot(ctx.hosts), ctx).len()).find(|&i| hit == Some(verb_id(i)));
        if let Some(i) = verb {
            let moved = self.verb != Some(i);
            self.verb = Some(i);
            return match p.kind {
                PointerKind::Press => {
                    self.menu(MenuEvent::Confirm, ctx, fx);
                    true
                }
                PointerKind::Move => moved,
                _ => false,
            };
        }
        let len = self.keys.len();
        match p.kind {
            PointerKind::Scroll { up } => {
                self.step(if up { -1 } else { 1 }, len, false);
                true
            }
            // Hover focuses, so the press that follows is the one that OPENS the card rather
            // than the one that reaches it. The move-then-press fallback below stays for a
            // pointer that cannot hover: a touchscreen sends Press with no Move before it.
            PointerKind::Move => match self.pick(p, len) {
                Some(i) if i != self.cursor as usize || self.verb.is_some() => {
                    self.cursor = i as i32;
                    self.verb = None;
                    true
                }
                _ => false,
            },
            PointerKind::Press => match self.pick(p, len) {
                Some(i) if i == self.cursor as usize => {
                    self.verb = None;
                    self.menu(MenuEvent::Confirm, ctx, fx);
                    true
                }
                Some(i) => {
                    self.cursor = i as i32;
                    self.verb = None;
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    /// The focused tile as a screen reader speaks it: the name, then what the card draws
    /// round it — the line, the preset, the star and who plays.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        if let Some(shelf) = self.shelf() {
            return shelf.announcement(ctx);
        }
        let hosts = ctx.hosts;
        let verb = self
            .verb
            .and_then(|i| verbs(&self.slot(hosts), ctx).get(i).copied());
        if let (Some(v), Slot::Host(h)) = (verb, self.slot(hosts)) {
            return Some(v.label(h).trim_end_matches('\u{2026}').to_string());
        }
        let say = |(title, sub): (&str, Cow<str>)| format!("{title}, {sub}");
        Some(match self.slot(hosts) {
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
        let word = match on_ok(&self.slot(ctx.hosts)) {
            OnOk::Add => pf_l10n::client::hosts_add(),
            OnOk::Rescan => pf_l10n::client::hosts_rescan(),
            OnOk::Update => pf_l10n::client::appupdate_show(),
            OnOk::Pair(_) => pf_l10n::console::console_card_pair(),
            OnOk::Games => pf_l10n::console::console_verb_games(),
            OnOk::WakeConnect(_) => pf_l10n::console::console_hint_wake_connect(),
            OnOk::Connect(_) => pf_l10n::common::common_connect(),
        };
        let mut hints = vec![Hint::new(HintKey::Confirm, word)];
        if self.focused(ctx.hosts).is_some() {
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
        let ui = ctx.ui;
        self.reconcile(ctx.hosts, offer(ctx).is_some());
        self.anim
            .step(f64::from(self.cursor), SPRING_K, SPRING_C, dt);
        self.anim.settle(f64::from(self.cursor), 0.001, 0.01);
        self.bump.step(0.0, BUMP_K, BUMP_C, dt);
        self.bump.settle(0.0, 0.3, 4.0);
        // Reduced motion drops bump travel, not the chase. Freezing the cursor
        // spring would jump the row; the refusal is already a Boundary haptic.
        if ui.reduce_motion {
            self.bump = Spring::rest(0.0);
        }
        // Origin is the cursor, not 0: a restored selection must assemble in place.
        if !self.entrance_armed {
            self.entrance_armed = true;
            self.entrance = Some(Entrance::new(
                entrances::CARDS,
                self.cursor.max(0) as usize,
                ctx.t,
                ctx.ui.reduce_motion,
            ));
        }
        if self.entrance.is_some_and(|e| e.done(ctx.t)) {
            self.entrance = None;
        }
        if self.below && !self.shelf_live(ctx.hosts) {
            self.go_up(false);
        }

        let w = f64::from(rect.width());
        let margin = ui.edge(k);
        let tile_w = (TILE_W * k).min((w - 2.0 * margin) * 0.8);
        let tile_h = TILE_H * k;
        let pitch = tile_w + space::CARD_GAP * k;
        let len = self.keys.len();
        let slot = self.slot(ctx.hosts);
        let verbs = verbs(&slot, ctx);
        if self.verb.is_some_and(|i| i >= verbs.len()) {
            self.verb = None;
        }

        // With focus in the games, the row, its captions and its verbs slide up out of their
        // way. The games stand under all three.
        let grouping = grouping(ctx.settings);
        let captions = grouping != "none";
        let row_air = (ROW_AIR + if captions { GROUP_AIR } else { 0.0 }) * k;
        let verbs_h = if verbs.is_empty() {
            0.0
        } else {
            (VERB_AIR + Size::Control.h()) * k
        };
        let block = row_air + tile_h + verbs_h;
        let page_to = if self.below { block } else { 0.0 };
        if ui.reduce_motion {
            self.page = Spring::rest(page_to);
        } else {
            self.page
                .step_spec(page_to, crate::anim::springs::FOCUS, dt);
            self.page.settle(page_to, 0.25, 4.0);
        }
        let top = f64::from(rect.top) - self.page.pos;
        // The verbs' words, and their ink, which fades as they slide up.
        let labels: Vec<String> = match &slot {
            Slot::Host(h) => verbs.iter().map(|v| v.label(h)).collect(),
            _ => Vec::new(),
        };
        let fade = (1.0 - self.page.pos / block.max(1.0)).clamp(0.0, 1.0) as f32;
        let leaving = ui.dim(fade);
        let row_y = top + row_air;

        // The focused card rests on the margin until the row's end reaches the screen's.
        let span = (len as f64 - 1.0) * pitch + tile_w;
        let most = ((span - (w - 2.0 * margin)) / pitch).max(0.0);
        let s = self.anim.pos.clamp(0.0, most);
        let bump = self.bump.pos * k;
        let x_of = |i: f64| f64::from(rect.left) + margin + (i - s) * pitch + bump;

        // A scroll the row's spring drives, so the plate rides the row and springs only
        // between cards. The viewport spans three widths: a scaled screen in a push must
        // not show its clip.
        let slack = 2.0 * pitch;
        let offset = (slack + s * pitch - bump) as f32;
        let strip = Id::new("hosts", 0);
        // The verbs' follow glides; the row's offset then overrides whatever the tick moved.
        self.tree.tick(dt as f32);
        self.tree.set_offset(strip, offset);
        let content_w = 2.0 * slack + 3.0 * w + len.saturating_sub(1) as f64 * pitch;
        let viewport = Rect::from_xywh(-w as f32, 0.0, 3.0 * w as f32, rect.height());
        let origin = (rect.left + viewport.left - offset, rect.top);
        let mut row = El::scroll(strip, Axis::Horizontal)
            .group(Group::Row)
            .child(El::column().place(Rect::from_xywh(0.0, 0.0, content_w as f32, 1.0)));
        let default = default_key(ctx.hosts, ctx.settings);
        let offered = offer(ctx).unwrap_or_default();
        for i in 0..len {
            let f = 1.0 - (i as f64 - self.anim.pos).abs().min(1.0);
            let ent = self
                .entrance
                .map_or(EntranceAt::SETTLED, |e| e.at(i, ctx.t));
            let arrive = ENTER_SCALE + (1.0 - ENTER_SCALE) * ent.travel;
            let scale = (1.0 + FOCUS_LIFT * f) * arrive;
            let x = x_of(i as f64);
            let cx = x + tile_w / 2.0;
            let cy = row_y + tile_h / 2.0 + (1.0 - ent.travel) * ENTER_RISE * k;
            let tile = Rect::from_xywh(
                x as f32,
                (cy - tile_h / 2.0) as f32,
                tile_w as f32,
                tile_h as f32,
            );
            // The node is the drawn card, entrance and lift included.
            let drawn = Rect::from_xywh(
                (cx - tile_w * scale / 2.0) as f32,
                (cy - tile_h * scale / 2.0) as f32,
                (tile_w * scale) as f32,
                (tile_h * scale) as f32,
            );
            let off =
                x + tile_w < f64::from(rect.left) - pitch || x > f64::from(rect.right) + pitch;
            let node = if off {
                El::column()
            } else {
                let slot = slot_at(i, ctx.hosts);
                let look = TileLook {
                    tile,
                    center: (cx, cy),
                    scale,
                    fade: ent.fade,
                    k,
                    starred: matches!(slot, Slot::Host(h) if is_default(h, default)),
                    side: match &slot {
                        Slot::Host(h) => playing_side(ctx, h),
                        _ => None,
                    },
                };
                // The first card of each band carries its name above it, fading in with it.
                let caption = match (&slot, i.checked_sub(1).map(|j| slot_at(j, ctx.hosts))) {
                    (Slot::Host(h), prev) if captions => {
                        let here = group_of(h, grouping);
                        let before = match prev {
                            Some(Slot::Host(p)) => group_of(p, grouping),
                            _ => None,
                        };
                        (here != before).then_some(here).flatten()
                    }
                    _ => None,
                };
                El::paint(move |canvas, _| {
                    if let Some(text) = &caption {
                        let (x, y) = (f64::from(tile.left), f64::from(tile.top) - 10.0 * k);
                        let ui = &ui.dim(look.fade as f32);
                        heading::draw(canvas, ui, fonts, Kind::Group, None, text, x, y, k);
                    }
                    look.paint(canvas, ui, fonts, &slot, offered)
                })
            };
            row = row.child(
                node.id(Self::tile_id(&self.keys[i]))
                    .focusable((TILE_CORNER * k * scale) as f32)
                    .place(drawn.with_offset((-origin.0, -origin.1))),
            );
        }

        // The verbs sit under the focused card and follow it along the row: a row of pills
        // in a sideways scroll, which clips them at the band as they slide up.
        let (vx, vy) = (x_of(f64::from(self.cursor)), row_y + tile_h + VERB_AIR * k);
        // The clip reaches left past the margin for the plate's outset.
        let air = (32.0 * k) as f32;
        let corner = (Size::Control.h() * k / 2.0) as f32;
        let pills = labels.iter().enumerate().map(|(i, label)| {
            let pill = Pill::new(Size::Control, Look::Quiet, label);
            pill.el(&leaving, fonts, k).id(verb_id(i)).focusable(corner)
        });
        let (pad_left, pad_top) = (
            (vx - f64::from(rect.left)) as f32 + air,
            vy - f64::from(rect.top),
        );
        let verbs_row = Id::new("verbs", 0);
        let under = El::scroll(verbs_row, Axis::Horizontal)
            .group(Group::Row)
            .gap((space::CONTROL_GAP * k) as f32)
            .style(|s| {
                // taffy takes no padding under 0, which a card far off the screen's left asks for.
                s.padding.left = taffy::LengthPercentage::length(pad_left.max(0.0));
                s.margin.left = taffy::LengthPercentageAuto::length(pad_left.min(0.0));
                s.padding.top = taffy::LengthPercentage::length(pad_top as f32);
            })
            .children(pills)
            .place(Rect::from_xywh(
                -air,
                0.0,
                rect.width() + air,
                rect.height(),
            ));
        let root = El::column().child(row.place(viewport)).child(under);
        let frame = self.tree.layout(root, rect);
        let focused = match self.verb {
            _ if self.below => None,
            Some(i) => Some(verb_id(i)),
            None => (self.keys.get(self.cursor.max(0) as usize)).map(|k| Self::tile_id(k)),
        };
        self.tree.set_focus(focused);
        // A focused verb brings the row along until it stands in the window; with focus off
        // the verbs, the row goes back to its start.
        match self.verb.filter(|_| !self.below) {
            Some(i) => {
                let snap = ui.reduce_motion;
                self.tree
                    .centre_sideways(&frame, verbs_row, verb_id(i), snap);
            }
            None => self.tree.follow(verbs_row, 0.0, ui.reduce_motion),
        }
        // The plate is the focus mark: it lifts the card, so the card draws no halo.
        self.tree.paint_focus(canvas, ui, frame, k as f32, dt);

        self.shelf_rect = Rect::new_empty();
        let games_top = top + block + GAMES_AIR * k;
        if self.shelf_live(ctx.hosts) {
            // To the content's foot, not the screen's: the grid runs on under the band by
            // its own clip, and measures its last row against this edge.
            let games = Rect::from_ltrb(rect.left, games_top as f32, rect.right, rect.bottom);
            if let Some(shelf) = self.shelf.as_mut() {
                shelf.draw(canvas, games, k, dt, fonts, ctx);
            }
            self.shelf_rect = games;
            if self.browse && self.shelf.as_ref().is_some_and(|s| s.has_titles()) {
                self.go_below(ctx.hosts);
            }
        } else {
            let line = if ctx.hosts.is_empty() {
                Some(pf_l10n::client::hosts_empty_body().to_string())
            } else {
                no_games(&slot)
            };
            // The line stands on the margin at the games' top, not centred as a notice.
            if let Some(line) = line {
                fonts.at(Type::VALUE, k).draw_clipped(
                    canvas,
                    &line,
                    f64::from(rect.left) + margin,
                    games_top + 30.0 * k,
                    ui.ink(Tone::SECOND),
                    w - 2.0 * margin,
                );
            }
        }
    }

    fn title(&self) -> String {
        pf_l10n::console::console_home_title().into()
    }
}

#[derive(Clone, Copy)]
struct TileLook {
    tile: Rect,
    center: (f64, f64),
    scale: f64,
    /// Entrance fade.
    fade: f64,
    k: f64,
    /// The default host's card: a star after its name.
    starred: bool,
    /// The other side that plays on the host, by name ([`playing_side`]).
    side: Option<&'static str>,
}

impl TileLook {
    /// `offer` is the version the update tile names.
    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, slot: &Slot<'_>, offer: &str) {
        let TileLook {
            tile,
            center: (cx, cy),
            scale,
            fade,
            k,
            starred,
            side,
        } = *self;
        canvas.save();
        canvas.translate((cx as f32, cy as f32));
        canvas.scale((scale as f32, scale as f32));
        canvas.translate((-cx as f32, -cy as f32));
        // Only the entrance fades a card; a settled one draws straight onto the field.
        let layered = fade < 0.999;
        if layered {
            let bounds = tile.with_outset(((24.0 * k) as f32, (24.0 * k) as f32));
            crate::theme::save_layer_alpha(canvas, bounds, fade as f32);
        }
        match slot {
            Slot::Host(h) => draw_host_tile(canvas, ui, fonts, h, starred, side, tile, k),
            Slot::AddHost => draw_action_tile(canvas, ui, fonts, tile, k, ActionTile::AddHost),
            Slot::Rescan => draw_action_tile(canvas, ui, fonts, tile, k, ActionTile::Rescan),
            Slot::Update => draw_action_tile(canvas, ui, fonts, tile, k, ActionTile::Update(offer)),
        }
        if layered {
            canvas.restore();
        }
        canvas.restore();
    }
}
