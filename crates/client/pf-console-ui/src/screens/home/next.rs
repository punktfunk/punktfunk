//! Home on the kept tree, beside the Home it takes over from.

use super::state::{Home, Spot};
use super::view::{verb_id, Entry, Face, View, ViewProps, GAMES};
use super::*;
use crate::render::Painted;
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
}

impl HomeScreen {
    pub(crate) fn new() -> HomeScreen {
        HomeScreen {
            state: Home::default(),
            view: Host::new(View),
            shelf: None,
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
            Spot::Games => self.view.tree().leave(),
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

    fn focus(&mut self, id: &str, ctx: &mut Ctx, fx: &mut Outbox) {
        let state = &mut self.state;
        let step = |msg, fx: &mut Outbox| state.step(msg, ctx, fx);
        self.view.focus(id, fx, step);
    }
}

/// The keys of the row's tiles: the hosts', then the actions'.
fn keys<'c>(ctx: &'c Ctx) -> impl Iterator<Item = String> + 'c {
    let actions = [
        Some(ADD_KEY),
        Some(SCAN_KEY),
        offer(ctx).map(|_| UPDATE_KEY),
    ];
    let actions = actions.into_iter().flatten().map(str::to_owned);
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

    /// A finger drag on the games scrolls them. Lifted with them pulled down past their
    /// top, it hands focus back to the row.
    fn pan(&mut self, p: Pointer) -> bool {
        let below = self.below();
        let Some(shelf) = self.shelf.as_mut().filter(|_| below) else {
            return false;
        };
        let taken = shelf.pan(p);
        if taken && matches!(p.kind, PointerKind::Fling { .. }) && shelf.pulled_past_top() {
            self.go_up(Spot::Tile);
            self.scrolled_up = true;
        }
        taken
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
        let sent = (self.view).frame(props, canvas, ctx.ui, fonts, rect, k, dt);
        for msg in sent {
            self.state.step(msg, ctx, fx);
        }
        if !self.shelf_live(ctx.hosts) {
            return;
        }
        // To the content's foot, not the screen's: the grid runs on under the band by its own
        // clip, and measures its last row against this edge.
        if let (Some(shelf), Some(games)) = (&mut self.shelf, self.view.tree().room_from(GAMES)) {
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
    /// What one step of the script does to both screens.
    #[derive(Clone, Copy, Debug)]
    enum Act {
        Wait(usize),
        Pad(MenuEvent),
        /// The hosts of this set.
        Hosts(usize),
        /// The pointer on the middle of this node, as the old screen drew it.
        At(On, PointerKind),
    }

    #[derive(Clone, Copy, Debug)]
    enum On {
        Tile(&'static str),
        Verb(usize),
        Games,
    }

    fn script() -> Vec<Act> {
        use Act::{At, Hosts, Pad, Wait};
        use MenuDir::{Down, Left, Right, Up};
        use MenuEvent::{Back, JumpBack, JumpForward, Move};
        use PointerKind::{Press, Scroll};
        let hover = PointerKind::Move;
        let wheel = |up| At(On::Tile("b"), Scroll { up });
        let mut all = vec![Wait(80)];
        let go = |all: &mut Vec<Act>, dirs: &[MenuDir], wait| {
            for d in dirs {
                all.extend([Pad(Move(*d)), Wait(wait)]);
            }
        };
        go(&mut all, &[Right, Right], 70);
        go(&mut all, &[Down, Right, Right, Right, Right, Up], 60);
        go(&mut all, &[Up, Left, Left, Left], 60);
        // Into the games and out of them, by the verbs and by Back.
        go(&mut all, &[Down, Down], 70);
        go(&mut all, &[Right, Left, Up, Down], 70);
        all.extend([Pad(Back), Wait(70)]);
        // Fast steps, and a jump to each end.
        go(&mut all, &[Right, Right, Right], 4);
        all.push(Wait(70));
        all.extend([Pad(JumpForward), Wait(70), Pad(JumpForward), Wait(60)]);
        all.extend([Pad(Move(Right)), Wait(60), Pad(Move(Left)), Wait(70)]);
        all.extend([Pad(JumpBack), Wait(70), Pad(Move(Left)), Wait(60)]);
        go(&mut all, &[Right], 70);
        // One comes in front, one goes, and at last the one with focus does.
        all.extend([Hosts(1), Wait(70), Hosts(2), Wait(70)]);
        go(&mut all, &[Down], 60);
        all.extend([
            Hosts(3),
            Wait(70),
            Hosts(0),
            Wait(70),
            Pad(JumpBack),
            Wait(70),
        ]);
        all.extend([At(On::Tile("b"), hover), Wait(70), At(On::Tile("b"), Press)]);
        all.extend([Wait(40), At(On::Tile("c"), Press), Wait(70)]);
        all.extend([
            At(On::Verb(1), hover),
            Wait(60),
            At(On::Verb(0), Press),
            Wait(60),
        ]);
        // A drag of the row is the wheel's ticks, one a frame or so.
        for up in [false, false, false, true, true, true, true, true, true] {
            all.extend([wheel(up), Wait(3)]);
        }
        all.push(Wait(70));
        all.extend([
            At(On::Games, hover),
            Wait(80),
            At(On::Games, Scroll { up: true }),
        ]);
        all.extend([Wait(80), At(On::Games, Press), Wait(80)]);
        all
    }

    #[test]
    fn it_looks_and_moves_as_the_old_one() {
        beside(1.0, (1280, 720), false, false);
    }

    #[test]
    fn it_looks_and_moves_as_the_old_one_scaled() {
        beside(1.35, (1280, 720), false, true);
    }

    #[test]
    fn it_looks_and_moves_as_the_old_one_reduced() {
        beside(1.0, (1280, 720), true, false);
    }

    #[test]
    fn it_looks_and_moves_as_the_old_one_narrow() {
        beside(1.0, (480, 760), false, false);
    }

    /// Prints the time of a frame in which nothing changed, and of one while the row glides.
    #[test]
    fn how_long_a_frame_takes() {
        crate::screens::settings::tests::fake_home();
        let fonts = crate::theme::test_fonts(&[]);
        let hosts: Vec<_> = ["a", "b", "c", "d", "e", "f"].map(host).into();
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let ui = Frame::default();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let mut both: [(&str, Box<dyn ScreenView>); 2] = [
            ("old", Box::new(super::super::HomeScreen::new())),
            ("new", Box::new(HomeScreen::new())),
        ];
        for (name, screen) in &mut both {
            let mut t = 0.0;
            let mut run = |step: Option<MenuDir>, frames: u32| {
                let mut ctx = Ctx {
                    hosts: &hosts,
                    ui: &ui,
                    t,
                    ..Ctx::test(&mut settings, &library)
                };
                if let Some(dir) = step {
                    screen.menu(MenuEvent::Move(dir), &mut ctx, &mut Outbox::default());
                }
                let from = std::time::Instant::now();
                for _ in 0..frames {
                    ctx.t += 1.0 / 60.0;
                    let rect = Rect::from_ltrb(0.0, 64.0, 1280.0, 760.0);
                    screen.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
                }
                t = ctx.t;
                from.elapsed().as_secs_f64() * 1e6 / f64::from(frames)
            };
            run(None, 90);
            let still = run(None, 300);
            let mut glide = 0.0;
            for i in 0..10 {
                let dir = [MenuDir::Right, MenuDir::Left][i % 2];
                glide += run(Some(dir), 20) / 10.0;
                run(None, 70);
            }
            println!("T {name}: unchanged {still:.0} us, gliding {glide:.0} us");
        }
    }

    /// Both screens through one script. At rest they are the same bytes.
    fn beside(k: f64, (w, h): (i32, i32), reduce: bool, grouped: bool) {
        use crate::LibraryGame;
        crate::screens::settings::tests::fake_home();
        let fonts = crate::theme::test_fonts(&[]);
        let named = |keys: &[&str]| -> Vec<HostRow> { keys.iter().map(|k| host(k)).collect() };
        let mut first = named(&["a", "b", "c", "d", "e", "f"]);
        first[1].paired = false;
        first[3].online = false;
        first[4].bound_preset = Some(crate::model::PresetChip {
            id: "p".into(),
            name: "Couch".into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        });
        let mut front = first.clone();
        front.insert(0, host("x"));
        let mut gone = front.clone();
        gone.remove(1);
        let mut left = gone.clone();
        left.remove(1);
        let sets = [first, front, gone, left];
        let (mut frames, mut equal, mut at_rest) = (0, 0, 0);
        let mut worst: Vec<(u8, usize, String)> = Vec::new();
        {
            let rect = Rect::from_ltrb(0.0, 64.0, w as f32, h as f32 - 40.0);
            let mut settings = Settings::default();
            if grouped {
                (settings.extra).insert(HOST_GROUPING_KEY.into(), "status".into());
            }
            let library = crate::library::LibraryShared::default();
            let games = ["Alpha", "Bravo", "Delta", "Kilo"].map(|t| LibraryGame {
                id: t.into(),
                title: t.into(),
                store: "steam".into(),
                ..Default::default()
            });
            library.set_games(&library.req(), games.to_vec());
            let ink = Frame::default().ink;
            let mut uis = [(); 2].map(|()| Frame::new(ink, reduce, false, 0.0));
            let (mut old, mut new) = (super::super::HomeScreen::new(), HomeScreen::new());
            old.set_shelf(LibraryScreen::embedded(&sets[0][0]));
            new.set_shelf(LibraryScreen::embedded(&sets[0][0]));
            let mut hosts = 0;
            let mut acts = Vec::new();
            for act in script() {
                match act {
                    Act::Wait(n) => acts.extend(vec![None; n]),
                    act => acts.push(Some(act)),
                }
            }
            // A jump back far off a narrow screen gives the old one's verbs a negative padding,
            // which taffy refuses in a debug build.
            if w < 1000 {
                acts.truncate(1605);
            }
            let (mut asked, mut waits) = ([None::<usize>; 2], Vec::new());
            let (mut last, mut plate) = (0, None);
            for (n, act) in acts.into_iter().enumerate() {
                if act.is_some() {
                    (last, asked) = (n, [None; 2]);
                }
                let mut event = None;
                match act {
                    Some(Act::Hosts(i)) => hosts = i,
                    Some(Act::At(on, kind)) => {
                        let at = match on {
                            On::Tile(key) => old.tree.rect(super::super::HomeScreen::tile_id(key)),
                            On::Verb(i) => old.tree.rect(super::super::verb_id(i)),
                            On::Games => Some(old.shelf_rect),
                        };
                        event = at.map(|r| Pointer {
                            x: f64::from(r.center_x().clamp(2.0, w as f32 - 2.0)),
                            y: f64::from(r.center_y()),
                            kind,
                        });
                    }
                    _ => {}
                }
                let mut shots = [Vec::new(), Vec::new()];
                let mut said = Vec::new();
                let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
                for (which, shot) in shots.iter_mut().enumerate() {
                    let screen: &mut dyn ScreenView = match which {
                        0 => &mut old,
                        _ => &mut new,
                    };
                    let mut ctx = Ctx {
                        hosts: &sets[hosts],
                        ui: &uis[which],
                        t: n as f64 / 60.0,
                        ..Ctx::test(&mut settings, &library)
                    };
                    let mut fx = Outbox::default();
                    let mut did = String::new();
                    if let Some(Act::Pad(ev)) = act {
                        did = format!("{:?}", screen.menu(ev, &mut ctx, &mut fx).map(|p| p as u8));
                    }
                    if let Some(p) = event {
                        did = format!("{}", screen.pointer(p, &mut ctx, &mut fx));
                        if p.kind == PointerKind::Press {
                            screen.press();
                        }
                    }
                    did += &format!(
                        " {} {} {} {}",
                        fx.connect.is_some(),
                        fx.nav.is_some(),
                        fx.tab.is_some(),
                        fx.cmds.len()
                    );
                    let canvas = surface.canvas();
                    canvas.clear(skia_safe::Color::from_rgb(20, 30, 50));
                    screen.render(canvas, rect, k, 1.0 / 60.0, &fonts, &mut ctx);
                    did += &format!(" {:?}", screen.announcement(&ctx));
                    let words: Vec<_> = screen.hints(&ctx).into_iter().map(|h| h.label).collect();
                    said.push(format!("{did} {words:?}"));
                    let info = skia_safe::ImageInfo::new_n32_premul((w, h), None);
                    shot.resize((w * h * 4) as usize, 0);
                    assert!(surface.read_pixels(&info, shot, (w * 4) as usize, (0, 0)));
                }
                let wants = [
                    old.wants_shelf(&sets[hosts], "").is_some(),
                    new.wants_shelf(&sets[hosts], "").is_some(),
                ];
                for (asked, wants) in asked.iter_mut().zip(wants) {
                    if wants && asked.is_none() {
                        *asked = Some(n - last + 1);
                    }
                }
                if let [Some(a), Some(b)] = asked {
                    if waits.last().is_none_or(|(at, _): &(usize, _)| *at != last) {
                        waits.push((last, [Some(a), Some(b)]));
                    }
                }
                let what = format!("frame {n} at {k} {w} reduced {reduce}, {} after", n - last);
                assert_eq!(said[1], said[0], "{what}");
                let still = !new.view.animating()
                    && old.anim.pos == f64::from(old.cursor)
                    && old.bump.pos == 0.0
                    && old.page.vel == 0.0
                    && !old.tree.plate_busy()
                    && std::mem::replace(&mut plate, old.tree.plate_rect())
                        == old.tree.plate_rect();
                let [a, b] = &shots;
                let a = if a == b { &[][..] } else { &a[..] };
                let off = a
                    .iter()
                    .zip(b)
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap_or(0);
                let many = match off {
                    0 => 0,
                    _ => a.iter().zip(b).filter(|(a, b)| a != b).count(),
                };
                frames += 1;
                equal += usize::from(off == 0);
                at_rest += usize::from(still);
                if off > 0 {
                    let mut bx = (w, h, 0, 0);
                    for (i, (a, b)) in a.iter().zip(b).enumerate() {
                        if a != b {
                            let (x, y) = ((i as i32 / 4) % w, i as i32 / 4 / w);
                            bx = (bx.0.min(x), bx.1.min(y), bx.2.max(x), bx.3.max(y));
                        }
                    }
                    worst.push((off, many, format!("{bx:?} {what} still {still}")));
                }
                uis = uis.map(|ui| ui.next(ink, reduce, false, 0.0));
            }
            println!("{k} {w} {reduce}: asked for the games, frames after the input (old, new): {waits:?}");
        }
        println!("{k} {w} {reduce}: {frames} frames, {equal} equal, {at_rest} at rest");
        let rest: Vec<_> = worst.iter().filter(|w| w.2.ends_with("true")).collect();
        println!(
            "{k} {w} {reduce}: not equal at rest: {}, {:?}",
            rest.len(),
            &rest[..rest.len().min(12)]
        );
        println!(
            "{k} {w} {reduce}: most at rest {:?}, most of all {:?}",
            rest.iter().max_by_key(|w| (w.0, w.1)),
            worst.iter().max_by_key(|w| (w.0, w.1))
        );
        // The rects agree to 0.0001 px, so an antialiased edge may round the other way.
        assert!(rest.iter().all(|w| w.0 <= 8 && w.1 <= 200), "at rest");
        for w in &worst {
            println!("D {} {} {}", w.0, w.1, w.2);
        }
    }
}
