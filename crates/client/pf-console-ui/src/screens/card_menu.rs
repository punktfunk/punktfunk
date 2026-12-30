//! A host's page, which "Host details…" opens, and the menu that a hold (OK held on a remote, Y, a
//! long press, a right click) opens on a host card. One screen in three modes;
//! [`CardMenu::actions`] owns the verbs. A title's menu is [`super::title_menu`].
//!
//! The page has all that a saved host offers, in sections: what one comes for first, then what is
//! set once. It stays open while its rows act, and shows its host as that changes. [`page`] is what
//! it says beside its rows.
//!
//! A host card's menu is six rows at most, a pinned card's three, each led by Resume while
//! this device's game runs there; a discovered one's two. It ends with Home rows where it is open
//! from Home. Every row carries an icon; Back leaves any of them. [`view`] is what they look like.

use crate::art::pictures::{stands, Place, Stands, TitleArt};
use crate::art::ArtBudget;
use crate::glyphs::{Hint, HintKey};
use crate::library::LibraryGame;
use crate::model::{ConsoleCmd, HostAction, HostRow};
use crate::screens::library::Customize;
use crate::screens::pair::{Offer, Pair};
use crate::screens::profiles::ProfileBook;
use crate::screens::speed_test::SpeedTest;
use crate::screens::{Ctx, Device, Focus, Outbox, Screen, ScreenState};
use crate::store::{PresetEntry, SettingsStore};
use crate::view::kit::opened_size;
use crate::view::shell::Title;
use crate::view::Hosted;
use pf_client_core::console::OverlayAction;
use pf_client_core::display_targets::{RowKind, ScreenRow};
use pf_client_core::menu_nav::MenuPulse;

mod page;
mod view;

pub(crate) use page::host_mark;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Action {
    /// Stream the host, with no title.
    Connect,
    /// The presets, for one connect.
    ConnectWith,
    /// The Games tab on this card's shelf.
    Browse,
    /// Back into the game this device left running on the host ([`HostRow::resume`]).
    Resume,
    /// Who plays on this host: offered where that is a choice ([`ProfileBook::choice`]).
    SwitchProfile,
    Wake,
    CopyLink,
    /// A launcher file for each title of the host, in one folder. Android off TV only.
    LauncherFiles,
    Details,
    Unpin,
    Pair,
    /// Forget the host's identity and keep the host: the next connect asks for a PIN.
    Unpair,
    /// Save a discovered host.
    AddHost,
    /// Which rows Home shows, and in what order. In a menu that is open from Home.
    HomeRows,
    /// [`Screen::BindPreset`] for the host.
    BindPreset,
    /// Pin or unpin the catalog's preset `i` as a card of its own.
    Pin(usize),
    /// Measure this host's link: a second connect, so it needs a paired host that answers.
    SpeedTest,
    /// Make this device a controller for the host, with no picture. Needs the same host.
    Controller,
    /// Per-host clipboard share. On the host, not in Settings: the other end is this machine.
    Clipboard,
    /// Per-host: dial and probe the saved address alone. Shown where the shell runs the command.
    KeepAddress,
    Edit,
    /// Indexed into [`HostRow::actions`]: this build renders labels it has never heard of.
    Host(usize),
    /// Row `i` of the host's Screen section under the card's preset (`Targets::rows_under`),
    /// streamed from the next connect.
    Screen(usize),
    SendLogs,
    Forget,
    /// Connect once with preset `i`; `None` is the host's own binding.
    Preset(Option<usize>),
}

/// What a row is, apart from its words and its effect.
#[derive(Clone, Copy)]
struct ActionFacts {
    /// The section of a host's page the row sits in; `None` for a row the page never shows.
    section: Option<Section>,
    /// The row only means something for a stream: this device's own host offers none.
    stream_only: bool,
    /// The row loses what the player cannot get back: the first press arms it, the second
    /// fires. A host action arms by the host's word instead.
    destructive: bool,
}

impl Action {
    /// What the row is called in the tree: it keeps its focus while others come and go, as when the
    /// host wakes or lists its profiles.
    fn id(self) -> String {
        format!("{self:?}")
    }

    /// One arm per row and no wildcard: a new row does not build until its facts are written.
    fn facts(self) -> ActionFacts {
        let row = ActionFacts {
            section: None,
            stream_only: false,
            destructive: false,
        };
        let stream = ActionFacts {
            stream_only: true,
            ..row
        };
        let of = |s, of: ActionFacts| ActionFacts {
            section: Some(s),
            ..of
        };
        match self {
            Action::Resume | Action::Connect | Action::ConnectWith => of(Section::Overview, stream),
            Action::Browse => of(Section::Overview, row),
            Action::Preset(_) => stream,
            Action::CopyLink
            | Action::Details
            | Action::Unpin
            | Action::AddHost
            | Action::HomeRows => row,
            Action::BindPreset | Action::Pin(_) | Action::Screen(_) => of(Section::Stream, stream),
            Action::SwitchProfile => of(Section::Stream, row),
            Action::SpeedTest | Action::Controller | Action::Clipboard | Action::LauncherFiles => {
                of(Section::Connection, stream)
            }
            Action::KeepAddress | Action::Edit => of(Section::Connection, row),
            Action::Wake => of(Section::Power, stream),
            Action::Host(_) => of(Section::Power, row),
            Action::Pair | Action::SendLogs => of(Section::Device, row),
            Action::Unpair | Action::Forget => ActionFacts {
                destructive: true,
                ..of(Section::Device, row)
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Menu,
    Details,
    ConnectWith,
}

/// A section of a host's page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section {
    /// What the host runs, what one comes here for, and all that is set, as facts.
    Overview,
    /// How it streams to this device: the preset, who plays, the screen.
    Stream,
    /// How this device reaches it, and what the two share.
    Connection,
    Power,
    /// What the host and this device know of each other: the pairing, the logs, the removal.
    Device,
}

impl Section {
    fn name(self) -> &'static str {
        match self {
            Section::Overview => pf_l10n::console::console_host_overview(),
            Section::Stream => pf_l10n::client::ring_group_session(),
            Section::Connection => pf_l10n::client::hostcard_section_connection(),
            Section::Power => pf_l10n::client::hostcard_section_power(),
            Section::Device => pf_l10n::client::hostcard_status_this_device(),
        }
    }
}

pub(crate) struct CardMenu {
    /// By value: discovery rewrites the carousel while this is up, and an index would
    /// retarget Forget onto whatever slid into the slot. The page takes it anew by its key.
    host: HostRow,
    /// The console lists that host. A page whose host is no longer listed closes.
    listed: bool,
    mode: Mode,
    /// A destructive row armed on the first press fires on the second. `Option<Action>`:
    /// arming Forget must not fire Restart if focus moved.
    armed: Option<Action>,
    /// The section the page shows, by its place.
    tab: usize,
    /// Focus is on the sections, and not in the rows.
    on_tabs: bool,
    /// The row that had focus last in this section.
    on: Option<Action>,
    /// It is open from Home, so it leads to Home's rows too.
    from_home: bool,
    /// The title the host runs, and its picture.
    runs: page::Runs,
    /// Where that picture comes from, and the title as the library of this generation lists it.
    art: Option<Box<Art>>,
}

#[derive(Default)]
struct Art {
    art: TitleArt,
    listed: Option<(u64, Option<LibraryGame>)>,
}

/// What happened to a row or to the sections.
pub(crate) enum Msg {
    On(Action),
    Choose(Action),
    OnTabs,
    /// To the section at this place.
    Tab(usize),
    /// From the sections into the rows.
    Rows,
    /// From the rows to the sections.
    Sections,
    /// The page is about to be drawn at this scale.
    Frame(f64),
}

impl CardMenu {
    pub(crate) fn for_host(host: &HostRow) -> CardMenu {
        CardMenu::on(host.clone(), Mode::Menu)
    }

    /// The presets, for one connect to `host`.
    pub(crate) fn connect_with(host: &HostRow) -> CardMenu {
        CardMenu::on(host.clone(), Mode::ConnectWith)
    }

    /// `host`'s page.
    pub(crate) fn host_details(host: &HostRow) -> CardMenu {
        CardMenu::on(host.clone(), Mode::Details)
    }

    /// This host in another mode, replacing this screen.
    fn to(&self, mode: Mode) -> Screen {
        Screen::CardMenu(Hosted::of(CardMenu::on(self.host.clone(), mode)))
    }

    fn on(host: HostRow, mode: Mode) -> CardMenu {
        CardMenu {
            host,
            listed: false,
            mode,
            armed: None,
            tab: 0,
            on_tabs: false,
            on: None,
            from_home: false,
            runs: page::Runs::default(),
            art: None,
        }
    }

    /// This menu, open from Home.
    pub(crate) fn on_home(self) -> CardMenu {
        CardMenu {
            from_home: true,
            ..self
        }
    }

    /// A host's page, which has sections.
    pub(crate) fn is_page(&self) -> bool {
        self.mode == Mode::Details
    }

    /// The sections of a page that has `rows`, in order, the empty ones dropped. The Overview has
    /// facts in any case.
    fn sections(&self, rows: &[Action]) -> Vec<Section> {
        let mut out: Vec<Section> = Vec::new();
        out.extend(self.host.saved.then_some(Section::Overview));
        for section in rows.iter().map(|a| self.section(*a)) {
            if !out.contains(&section) {
                out.push(section);
            }
        }
        out
    }

    /// Commands address the host, not a pinned card's composite key.
    fn host_key(&self) -> &str {
        self.host.host_key()
    }

    /// The presets this host pins as cards, by id.
    fn pinned(&self, store: &dyn SettingsStore) -> Vec<String> {
        let h = &self.host;
        store
            .known_hosts()
            .resolve(Some(&h.fp_hex), &h.addr, h.port)
            .map(|k| k.pinned_presets.clone())
            .unwrap_or_default()
    }

    /// The rows that show: a menu's, or those of the section the page is on.
    pub(super) fn actions(
        &self,
        store: &dyn SettingsStore,
        book: &ProfileBook,
        device: &Device,
    ) -> Vec<Action> {
        let mut rows = self.every_row(store, book, device);
        if self.is_page() {
            let sections = self.sections(&rows);
            let shown = sections.get(self.tab).or(sections.last()).copied();
            rows.retain(|a| Some(self.section(*a)) == shown);
        }
        rows
    }

    /// The rows this menu or page offers. A TV has no clipboard, so no Copy link; launcher files are
    /// Android's, off TV. Only Android TV's sessions share a clipboard, and this row is what
    /// turns that off there. An Apple TV offers no pad session. This device's own host offers no
    /// stream verb ([`Self::streams`]).
    fn every_row(
        &self,
        store: &dyn SettingsStore,
        book: &ProfileBook,
        device: &Device,
    ) -> Vec<Action> {
        let mut rows = match self.is_page() {
            true => self.details(store, book),
            false => self.menu(store, book),
        };
        rows.extend(self.from_home.then_some(Action::HomeRows));
        let facts = device.platform.facts();
        let local = self.host.local;
        rows.retain(|a| match a {
            _ if local && Self::streams(*a) => false,
            Action::CopyLink => !device.tv,
            Action::Clipboard => facts.clipboard.given(device.tv),
            Action::KeepAddress => facts.keep_address,
            Action::Controller => facts.pad_session.given(device.tv),
            Action::LauncherFiles => facts.launcher_files.given(device.tv),
            _ => true,
        });
        rows
    }

    fn menu(&self, store: &dyn SettingsStore, book: &ProfileBook) -> Vec<Action> {
        let host = &self.host;
        if self.mode == Mode::ConnectWith {
            return std::iter::once(Action::Preset(None))
                .chain((0..store.presets().len()).map(|i| Action::Preset(Some(i))))
                .collect();
        }
        // A host with an invite is only ever joined: no row here asks it anything.
        if let Some(ended) = host.invite_ended {
            return match (&host.pin, ended) {
                (Some(_), _) => vec![Action::Unpin],
                (None, true) => vec![Action::Details],
                (None, false) => vec![Action::ConnectWith, Action::Details],
            };
        }
        // Leads the menu, on a pinned card too: there it streams with the card's preset.
        let mut a: Vec<Action> = self
            .resumes()
            .then_some(Action::Resume)
            .into_iter()
            .collect();
        if host.pin.is_some() {
            a.extend([Action::Browse, Action::CopyLink, Action::Unpin]);
            return a;
        }
        if !host.saved {
            return vec![Action::Pair, Action::AddHost];
        }
        if host.paired {
            a.extend([Action::ConnectWith, Action::Browse]);
            if book.choice(host) {
                a.push(Action::SwitchProfile);
            }
        } else {
            a.push(Action::Pair);
        }
        if self.sleeps() {
            a.push(Action::Wake);
        }
        if host.paired {
            a.push(Action::CopyLink);
        }
        a.push(Action::Details);
        a
    }

    /// Rows that only mean something for a stream: none is offered for this device's own host.
    fn streams(a: Action) -> bool {
        a.facts().stream_only
    }

    /// This device's game runs on the host, which answers.
    fn resumes(&self) -> bool {
        let h = &self.host;
        h.resume.is_some() && h.paired && page::answers(h) == Some(true)
    }

    /// The host does not answer, and a packet can wake it.
    fn sleeps(&self) -> bool {
        self.host.can_wake && page::answers(&self.host) == Some(false)
    }

    /// The rows of the page, section by section. An empty section drops out, as does a stream row
    /// on this device's own host. A found host has none: every row writes to a record it does not
    /// have. A host with an invite is only ever joined, and has no row that asks it anything.
    fn details(&self, store: &dyn SettingsStore, book: &ProfileBook) -> Vec<Action> {
        let host = &self.host;
        if !host.saved {
            return Vec::new();
        }
        let asks = host.invite_ended.is_none();
        let answers = page::answers(host) == Some(true);
        let presets = store.presets().len();
        let mut a = Vec::new();
        let mut row = |given: bool, action| a.extend(given.then_some(action));
        let joins = host.paired && host.invite_ended != Some(true);
        row(self.resumes(), Action::Resume);
        row(joins && !self.resumes(), Action::Connect);
        row(joins, Action::ConnectWith);
        row(joins && asks, Action::Browse);
        row(asks && !host.paired, Action::Pair);

        row(true, Action::BindPreset);
        row(book.choice(host), Action::SwitchProfile);
        (0..presets).for_each(|i| row(true, Action::Pin(i)));
        let screens = host.screens.as_ref().filter(|_| asks && host.paired);
        let screens = screens.map_or(0, |s| s.rows_under(host.screen_preset()).len());
        (0..screens).for_each(|i| row(true, Action::Screen(i)));

        row(asks && host.paired && answers, Action::SpeedTest);
        row(asks && host.paired && answers, Action::Controller);
        row(true, Action::Clipboard);
        row(asks, Action::KeepAddress);
        row(asks, Action::Edit);
        row(asks && host.paired, Action::LauncherFiles);

        row(self.sleeps(), Action::Wake);
        let offered = if asks { host.actions.len() } else { 0 };
        (0..offered).for_each(|i| row(true, Action::Host(i)));

        row(asks && host.paired, Action::Pair);
        row(asks && host.paired, Action::Unpair);
        let sends = pf_client_core::logring::can_send(host.paired, answers);
        row(asks && sends, Action::SendLogs);
        row(true, Action::Forget);
        a
    }

    /// The row that has focus, or is to have it: the one that had it, while it is there.
    fn at(&self, ctx: &Ctx) -> Option<Action> {
        let rows = self.actions(ctx.store, ctx.profiles, ctx.device);
        self.on
            .filter(|a| rows.contains(a))
            .or(rows.first().copied())
    }

    /// The section of the page that row `a` sits in. Pairing comes first on a host that is not
    /// paired. A row the page never shows falls in the last.
    fn section(&self, a: Action) -> Section {
        match a {
            Action::Pair if !self.host.paired => Section::Overview,
            _ => a.facts().section.unwrap_or(Section::Device),
        }
    }

    /// OK on row `a` opens something.
    fn opens(a: Action) -> bool {
        matches!(
            a,
            Action::ConnectWith
                | Action::Browse
                | Action::SwitchProfile
                | Action::LauncherFiles
                | Action::Details
                | Action::Pair
                | Action::HomeRows
                | Action::BindPreset
                | Action::SpeedTest
                | Action::Edit
        )
    }

    fn icon(&self, a: Action) -> &'static str {
        match a {
            Action::Resume | Action::Preset(_) => "play",
            Action::Connect | Action::ConnectWith if self.is_page() => "monitor",
            Action::Connect | Action::ConnectWith => "play",
            Action::HomeRows => "sliders-horizontal",
            Action::Browse => "gamepad-2",
            Action::SwitchProfile => "refresh-cw",
            Action::Wake => "power",
            Action::CopyLink => "link",
            Action::LauncherFiles => "save",
            Action::Clipboard => "copy",
            Action::KeepAddress => "pin",
            Action::Details => "info",
            Action::Unpin | Action::Pin(_) => "pin",
            Action::Pair => "lock",
            Action::Unpair => "log-out",
            Action::AddHost => "plus",
            Action::BindPreset => "settings",
            Action::SpeedTest => "gauge",
            Action::Controller => "gamepad-2",
            Action::Edit => "pencil",
            Action::Host(i) => match self.host.actions.get(i).map(|x| x.id.as_str()) {
                Some("power.sleep") => "moon",
                Some("power.reboot") => "rotate-cw",
                _ => "power",
            },
            Action::Screen(_) => "monitor",
            Action::SendLogs => "scroll-text",
            Action::Forget => "trash-2",
        }
    }

    /// Row `i` of the host's Screen section, read from the host row the menu opened on, under
    /// the preset its card connects with.
    fn screen(&self, i: usize) -> Option<ScreenRow> {
        let h = &self.host;
        let rows = h.screens.as_ref()?.rows_under(h.screen_preset());
        rows.into_iter().nth(i)
    }

    /// Why the host, or the card's preset, decides the screen, when one does.
    fn screen_note(&self) -> Option<String> {
        let h = &self.host;
        h.screens.as_ref()?.note_under(h.screen_preset())
    }

    /// What row `a` says: that a second press does it, once the first one armed it.
    fn label(&self, a: Action, ctx: &Ctx) -> String {
        let name = self.name(a, ctx);
        match a {
            _ if self.armed != Some(a) => name,
            Action::Unpair => pf_l10n::console::console_card_unpair_armed().into(),
            Action::Forget => pf_l10n::console::console_card_remove_armed().into(),
            _ => pf_l10n::client::ring_host_action_confirm(&name),
        }
    }

    fn name(&self, a: Action, ctx: &Ctx) -> String {
        let presets = || ctx.store.presets();
        match a {
            Action::Resume if self.is_page() => pf_l10n::client::lib_resume().into(),
            Action::Resume => (self.host.resume.as_ref())
                .map(|g| pf_l10n::client::lib_resume_title(&g.title))
                .unwrap_or_default(),
            Action::Connect => pf_l10n::client::lib_stream_desktop().into(),
            Action::ConnectWith => pf_l10n::console::console_card_connect_with().into(),
            Action::Browse => pf_l10n::console::console_card_browse_games().into(),
            Action::SwitchProfile => pf_l10n::client::hostcard_switch_profile().into(),
            Action::Wake => pf_l10n::client::hostcard_wake().into(),
            Action::CopyLink => pf_l10n::client::hostcard_copy_link().into(),
            Action::LauncherFiles => pf_l10n::client::link_launcher_files().into(),
            Action::Details => pf_l10n::client::hostcard_details().into(),
            Action::Unpin => pf_l10n::client::hostcard_unpin_card().into(),
            Action::Pair if self.host.paired => pf_l10n::console::console_card_pair_again().into(),
            Action::Pair => pf_l10n::console::console_card_pair().into(),
            Action::Unpair => pf_l10n::console::console_card_unpair().into(),
            Action::AddHost => pf_l10n::console::console_card_add_host().into(),
            Action::HomeRows => pf_l10n::console::console_home_rows().into(),
            Action::BindPreset => pf_l10n::console::console_card_default_preset().into(),
            Action::Pin(i) => (presets().get(i))
                .map(|p| pf_l10n::client::hostcard_pin_preset(&p.name))
                .unwrap_or_default(),
            // The session binary runs the whole check; the other shells measure speed.
            Action::SpeedTest if ctx.device.platform.facts().network_check => {
                pf_l10n::console::console_card_check_network().into()
            }
            Action::SpeedTest => pf_l10n::client::hostcard_speed_test().into(),
            Action::Controller => pf_l10n::client::hostcard_use_as_controller().into(),
            Action::Clipboard => pf_l10n::client::hosts_clipboard().into(),
            Action::KeepAddress => pf_l10n::client::hosts_keep_address().into(),
            Action::Edit => pf_l10n::client::hostcard_edit().into(),
            Action::Host(i) => {
                let act = self.host.actions.get(i);
                act.map(|act| act.label.clone()).unwrap_or_default()
            }
            Action::Screen(i) => self.screen(i).map(|r| r.label).unwrap_or_default(),
            Action::SendLogs => pf_l10n::client::hostcard_send_logs().into(),
            Action::Forget => pf_l10n::client::hostcard_remove().into(),
            Action::Preset(None) => pf_l10n::client::hostcard_default_settings().into(),
            Action::Preset(Some(i)) => presets().get(i).map(|p| p.name.clone()).unwrap_or_default(),
        }
    }

    /// Host-reported verbs and screens can be unavailable. The row stays; activating it says why.
    fn enabled(&self, a: Action) -> bool {
        match a {
            Action::Host(i) => self.host.actions.get(i).is_none_or(|act| act.available),
            Action::Screen(i) => self.screen(i).is_none_or(|r| r.pickable),
            _ => true,
        }
    }

    /// `punktfunk://` from the store at activation, never at open: the row may have left
    /// the store while the menu was up.
    fn link(&self, store: &dyn SettingsStore) -> Option<String> {
        crate::screens::host_link(store, &self.host)
    }

    /// Opens `screen`: over the page, or in the place of the menu.
    fn open(&self, screen: Screen, fx: &mut Outbox) {
        match self.is_page() {
            true => fx.push(screen),
            false => fx.replace(screen),
        }
    }

    /// A row did what it says. The menu closes, and the page stays.
    fn done(&self, fx: &mut Outbox) {
        if !self.is_page() {
            fx.pop();
        }
    }

    /// Does what row `action` says, or arms it.
    fn run(&mut self, action: Action, ctx: &mut Ctx, fx: &mut Outbox) {
        // A destructive row's first press only arms it.
        if action.facts().destructive && self.armed != Some(action) {
            self.armed = Some(action);
            return;
        }
        let store = ctx.store;
        let key = self.host_key().to_string();
        match action {
            Action::ConnectWith => self.open(self.to(Mode::ConnectWith), fx),
            Action::Details => self.open(self.to(Mode::Details), fx),
            Action::HomeRows => {
                self.open(Screen::Customize(Hosted::of(Customize::default())), fx);
            }
            Action::Resume => {
                let host = &self.host;
                fx.connect = (host.resume.as_ref())
                    .map(|g| super::ConnectIntent::to_host(host, Some((&g.id, &g.title))));
                self.done(fx);
            }
            Action::Connect if self.host.wakes_on_ok() => {
                fx.cmds.push(ConsoleCmd::wake(&key, true));
            }
            Action::Connect => {
                fx.connect = Some(super::ConnectIntent::to_host(&self.host, None));
            }
            Action::SwitchProfile => {
                let host = &self.host;
                if let Some(s) = super::profiles::ProfilesScreen::switch(host, ctx.profiles) {
                    let screen = s.opened(host, fx);
                    self.open(screen, fx);
                }
            }
            // The games under the row; the shell falls back to the Games tab. The page can be about
            // another host than the one in use.
            Action::Browse => {
                fx.browse = true;
                fx.shelf = self.is_page().then(|| self.host.clone());
                fx.pop();
            }
            Action::Wake => {
                fx.cmds.push(ConsoleCmd::wake(&key, false));
                self.done(fx);
            }
            Action::Pair => {
                let pair = Pair::new(&self.host, &ctx.device.name, Offer::Any);
                self.open(Screen::Pair(Hosted::of(pair)), fx);
            }
            Action::AddHost => {
                save_host(&self.host, fx);
                fx.pop();
            }
            Action::SendLogs => {
                let host = &self.host;
                fx.cmds.push(ConsoleCmd::SendLogs {
                    addr: host.addr.clone(),
                    mgmt: host.mgmt_port,
                    fp_hex: host.fp_hex.clone(),
                    host_name: host.name.clone(),
                });
                fx.toast = Some(pf_l10n::client::hostcard_sending_logs(&host.name));
                self.done(fx);
            }
            Action::SpeedTest => {
                let page = SpeedTest::open(&self.host, fx);
                self.open(page, fx);
            }
            Action::Controller => {
                fx.cmds.push(ConsoleCmd::pad_session(&self.host));
                self.done(fx);
            }
            Action::CopyLink => {
                match self.link(store) {
                    Some(url) => {
                        fx.copy = Some(url);
                        fx.toast = Some(pf_l10n::client::hostcard_link_copied().into());
                    }
                    None => fx.toast = Some(pf_l10n::client::lib_host_not_saved().into()),
                }
                fx.pop();
            }
            // No toast: the OS's folder picker follows, and the shell reports what it wrote.
            Action::LauncherFiles => {
                match self.link(store) {
                    Some(url) => fx.action = Some(OverlayAction::SaveLauncherFiles { url }),
                    None => fx.toast = Some(pf_l10n::client::lib_host_not_saved().into()),
                }
                self.done(fx);
            }
            Action::Preset(i) => {
                let preset = i.and_then(|i| store.presets().get(i).map(|p| p.id.clone()));
                fx.connect =
                    Some(super::ConnectIntent::to_host(&self.host, None).with_preset(preset));
                fx.pop();
            }
            Action::Edit => {
                let form = super::add_host::AddHost::edit(&self.host);
                self.open(Screen::AddHost(Hosted::of(form)), fx);
            }
            Action::BindPreset => {
                let name = self.host.name.clone();
                let screen = super::bind_preset::BindPreset::new(key, name, store.presets());
                self.open(Screen::BindPreset(Hosted::of(screen)), fx);
            }
            Action::Pin(i) => {
                if let Some(PresetEntry { id, name, .. }) = store.presets().get(i).cloned() {
                    let pin = !self.pinned(store).contains(&id);
                    fx.toast = Some(if pin {
                        pf_l10n::console::console_card_pinned_body(&name)
                    } else {
                        pf_l10n::console::console_card_unpinned(&name)
                    });
                    fx.cmds.push(ConsoleCmd::SetPin {
                        key,
                        preset_id: id,
                        pin,
                    });
                }
            }
            Action::Clipboard => {
                let host = &self.host;
                let on = !host.clipboard_sync;
                fx.toast = Some(if on {
                    pf_l10n::console::console_card_clipboard_shared_body(&host.name)
                } else {
                    pf_l10n::console::console_card_clipboard_unshared_body(&host.name)
                });
                fx.cmds.push(ConsoleCmd::SetClipboard { key, on });
                self.done(fx);
            }
            Action::KeepAddress => {
                let host = &self.host;
                let on = !host.keep_addr;
                fx.toast = Some(if on {
                    pf_l10n::console::console_card_address_kept_body(&host.name)
                } else {
                    pf_l10n::console::console_card_address_released_body(&host.name)
                });
                fx.cmds.push(ConsoleCmd::SetKeepAddress { key, on });
                self.done(fx);
            }
            Action::Unpair => {
                fx.cmds.push(ConsoleCmd::UnpairHost { key });
                fx.toast = Some(pf_l10n::console::console_card_unpaired_body(
                    &self.host.name,
                ));
                self.done(fx);
            }
            Action::Forget => {
                fx.cmds.push(ConsoleCmd::ForgetHost { key });
                fx.toast = Some(pf_l10n::console::console_card_removed(&self.host.name));
                fx.pop();
            }
            Action::Host(i) => {
                let host = &self.host;
                let Some(act) = host.actions.get(i) else {
                    return;
                };
                // The host says no: say why rather than send a request it will refuse.
                if !act.available {
                    fx.toast = Some(refusal(act));
                    self.done(fx);
                    return;
                }
                // `danger` (restart, shut down) arms then fires. Sleep undoes with Wake.
                if act.danger && self.armed != Some(action) {
                    self.armed = Some(action);
                    return;
                }
                fx.cmds.push(ConsoleCmd::HostAction {
                    addr: host.addr.clone(),
                    mgmt: host.mgmt_port,
                    fp_hex: host.fp_hex.clone(),
                    host_name: host.name.clone(),
                    action_id: act.id.clone(),
                    label: act.label.clone(),
                });
                fx.toast = Some(pf_l10n::client::hostcard_action_asking(
                    &act.label, &host.name,
                ));
                self.done(fx);
            }
            // A greyed row says why rather than write a pick the host would not take; the
            // checked row has nothing to write.
            Action::Screen(i) => {
                let host = &self.host;
                let Some(row) = self.screen(i) else {
                    return;
                };
                let Some(pick) = row.pick else {
                    let note = self.screen_note().filter(|_| !row.pickable);
                    fx.toast = row.reason.or(note);
                    return;
                };
                fx.toast = Some(match row.kind {
                    RowKind::Monitor => pf_l10n::client::screen_streams(&row.label),
                    _ => row.label.clone(),
                });
                fx.cmds.push(ConsoleCmd::SetScreen {
                    addr: host.addr.clone(),
                    mgmt: host.mgmt_port,
                    fp_hex: host.fp_hex.clone(),
                    screen: pick.screen,
                    topology: pick.topology,
                    label: row.label,
                    profile: None,
                });
                self.done(fx);
            }
            Action::Unpin => {
                if let Some(p) = &self.host.pin {
                    fx.cmds.push(ConsoleCmd::SetPin {
                        key,
                        preset_id: p.id.clone(),
                        pin: false,
                    });
                    fx.toast = Some(pf_l10n::console::console_card_unpinned(&p.name));
                }
                fx.pop();
            }
        }
    }
}

/// Why the host does not run `act` now.
fn refusal(act: &HostAction) -> String {
    match act.unavailable_reason.is_empty() {
        true => pf_l10n::client::hostcard_action_unavailable_body(&act.label),
        false => act.unavailable_reason.clone(),
    }
}

/// How high the picture of the title that a host runs is, design units.
const RUNS_H: f64 = 200.0;

impl CardMenu {
    /// Takes the host as the console lists it now. A page closes once its host is gone from there.
    fn follow(&mut self, ctx: &Ctx, fx: &mut Outbox) {
        let now = ctx.hosts.iter().find(|h| h.key == self.host.key);
        if now.is_none() && self.listed {
            self.listed = false;
            fx.pop();
        }
        if let Some(now) = now {
            self.listed = true;
            if *now != self.host {
                // An action is armed by its place among them.
                self.armed = self.armed.filter(|_| now.actions == self.host.actions);
                self.host = now.clone();
            }
        }
    }

    /// Asks for the picture of the title that the host runs, and takes it once it is here. Only the
    /// library of the host whose games the console holds lists that title.
    fn picture(&mut self, k: f64, ctx: &Ctx) {
        self.runs.name = match page::answers(&self.host) {
            Some(true) => self.host.running.clone(),
            _ => String::new(),
        };
        if self.runs.name.is_empty() {
            (self.runs, self.art) = (page::Runs::default(), None);
            return;
        }
        let art = self.art.get_or_insert_default();
        let generation = ctx.library.generation();
        if art.listed.as_ref().is_none_or(|(at, _)| *at != generation) {
            let held = ctx.library.snapshot();
            let mine = held.host == self.host.fp_hex;
            let game = held.games.iter().find(|g| g.title == self.runs.name);
            art.listed = Some((generation, game.filter(|_| mine).cloned()));
        }
        let Some((_, Some(game))) = &art.listed else {
            (self.runs.pictured, self.runs.wide) = (false, None);
            return;
        };
        let [size, logo] = opened_size(RUNS_H, k);
        art.art.want_opened(game, size, logo);
        art.art.sync(ctx.library, ArtBudget::of(ctx.device), ctx.t);
        let shows = stands(Place::Opened, |kind| art.art.can(game, kind));
        self.runs.pictured = !matches!(shows, Stands::Cover | Stands::Name);
        self.runs.wide = art.art.opened(game);
    }
}

impl ScreenState for CardMenu {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let first = |s: &CardMenu| {
            let rows = s.actions(ctx.store, ctx.profiles, ctx.device);
            rows.first().map(|a| Focus::On(a.id()))
        };
        match msg {
            // Arming is per row: leaving it must not leave a live trigger on the next one.
            Msg::On(a) => {
                (self.on_tabs, self.on) = (false, Some(a));
                self.armed = self.armed.filter(|armed| *armed == a);
            }
            Msg::OnTabs => (self.on_tabs, self.armed) = (true, None),
            // From its first row, where focus is in the rows.
            Msg::Tab(tab) => {
                (self.tab, self.on, self.armed) = (tab, None, None);
                fx.focus = first(self).filter(|_| !self.on_tabs);
                return Some(MenuPulse::Tab);
            }
            Msg::Rows => fx.focus = first(self),
            Msg::Sections => fx.focus = Some(Focus::On(view::SECTIONS.into())),
            Msg::Choose(a) => {
                self.run(a, ctx, fx);
                return Some(MenuPulse::Confirm);
            }
            Msg::Frame(k) => {
                self.follow(ctx, fx);
                self.picture(k, ctx);
                return None;
            }
        }
        Some(MenuPulse::Move)
    }

    fn title(&self) -> String {
        let h = &self.host;
        let name = match &h.pin {
            Some(p) => format!("{} \u{b7} {}", h.name, p.name),
            None => h.name.clone(),
        };
        match self.mode {
            Mode::Menu | Mode::Details => name,
            Mode::ConnectWith => pf_l10n::console::console_card_connect_with_title(name),
        }
    }

    fn titled(&self, _: &Ctx) -> Title {
        match self.is_page() {
            true => self.head(),
            false => Title {
                mark: Some(host_mark(&self.host)),
                name: self.title(),
                state: Vec::new(),
                online: None,
            },
        }
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if !self.is_page() {
            return vec![
                Hint::new(HintKey::Confirm, pf_l10n::common::common_choose()),
                Hint::new(HintKey::Back, pf_l10n::common::common_close()),
            ];
        }
        let ok = match self.at(ctx) {
            Some(a) if !self.on_tabs => Self::ok_word(a),
            _ => pf_l10n::common::common_select(),
        };
        vec![
            Hint::new(HintKey::Confirm, ok),
            Hint::new(HintKey::Back, pf_l10n::common::common_back()),
        ]
    }
}

/// Save the found host `host` in the store, and say so.
pub(super) fn save_host(host: &HostRow, fx: &mut Outbox) {
    fx.cmds.push(ConsoleCmd::SaveHost {
        name: host.name.clone(),
        addr: host.addr.clone(),
        port: host.port,
    });
    fx.toast = Some(pf_l10n::console::console_card_added(&host.name));
}

#[cfg(test)]
pub(crate) mod tests;
