//! The card menu: what a hold (OK held on a remote, Y, a long press, a right click) opens
//! on a host card or a poster, and Host details, where everything else a saved host
//! offers lives in section tabs. One screen in three modes; the subject names the object and
//! [`CardMenu::actions`] owns the verbs.
//!
//! A host card's menu is six rows at most, a pinned card's three, each led by Resume while
//! this device's game runs there; a discovered one's two, a poster's four, plus Hide, its files and
//! End game; a poster's Details is its card, cover and facts beside its verbs. Every row carries an
//! icon; Back leaves any of them. [`view`] is what they look like.

use crate::glyphs::{Hint, HintKey};
use crate::library::LibraryGame;
use crate::model::{ConsoleCmd, HostRow};
use crate::screens::library::LibraryScreen;
use crate::screens::pair::{Offer, Pair};
use crate::screens::profiles::ProfileBook;
use crate::screens::{Ctx, Device, Focus, Outbox, Screen, ScreenState};
use crate::store::{PresetEntry, SettingsStore};
use crate::view::Hosted;
use pf_client_core::console::OverlayAction;
use pf_client_core::display_targets::{RowKind, ScreenRow};
use pf_client_core::library::InstallAction;
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::start;
use std::rc::Rc;

mod view;
pub(crate) use view::Cover;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Action {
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
    /// A home-screen shortcut that opens the title. Android off TV only.
    HomeScreen,
    /// The title's link as a launcher file a frontend opens. Android off TV only.
    LauncherFile,
    /// A launcher file for each title of the host, in one folder. Android off TV only.
    LauncherFiles,
    Details,
    Unpin,
    Pair,
    /// Forget the host's identity and keep the host: the next connect asks for a PIN.
    Unpair,
    /// Save a discovered host.
    AddHost,
    /// The presets, for one launch of this title.
    PlayWith,
    /// Launch the title, or bring back the one the host has up.
    Play,
    /// End the title on the host: only one this device launched and the host still runs.
    EndGame,
    /// Start, resume, pause or remove the title's download: the one its files allow.
    Files(InstallAction),
    /// Mark or unmark the title on this device.
    Favorite,
    /// Take the title off the shelf of the profile this device plays as, where the box lets
    /// it (`pf_client_core::hide::offer`).
    Hide,
    /// The poster's card: cover, facts, and its verbs.
    TitleDetails,
    /// [`Screen::BindPreset`] for the host, or for a library title.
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
    /// Point `Settings::default_host` at this record, or clear it when it already does.
    MakeDefault,
    /// Indexed into [`HostRow::actions`]: this build renders labels it has never heard of.
    Host(usize),
    /// Row `i` of the host's Screen section under the card's preset (`Targets::rows_under`),
    /// streamed from the next connect.
    Screen(usize),
    /// Why the host or the card's preset decides the screen (`Targets::note_under`), under the
    /// pick it leaves.
    ScreenNote,
    SendLogs,
    Forget,
    /// Connect once with preset `i`; `None` is the host's own binding.
    Preset(Option<usize>),
}

/// What a row is, apart from its words and its effect.
#[derive(Clone, Copy)]
struct ActionFacts {
    /// The tab of a host's details the row sits in; `None` for a row details never show.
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
        let tab = |s, of: ActionFacts| ActionFacts {
            section: Some(s),
            ..of
        };
        match self {
            Action::Resume | Action::ConnectWith | Action::PlayWith | Action::Preset(_) => stream,
            Action::Browse
            | Action::SwitchProfile
            | Action::CopyLink
            | Action::HomeScreen
            | Action::LauncherFile
            | Action::Details
            | Action::Unpin
            | Action::AddHost
            | Action::Play
            | Action::Favorite
            | Action::Hide
            | Action::TitleDetails => row,
            // Ending a game can lose unsaved progress; removing a title's files loses the
            // download.
            Action::EndGame => ActionFacts {
                destructive: true,
                ..row
            },
            Action::Files(f) => ActionFacts {
                destructive: f == InstallAction::Remove,
                ..row
            },
            Action::BindPreset | Action::Pin(_) => tab(Section::Presets, stream),
            Action::Screen(_) | Action::ScreenNote => tab(Section::Screen, stream),
            Action::SpeedTest | Action::Controller | Action::Clipboard | Action::LauncherFiles => {
                tab(Section::Connection, stream)
            }
            Action::KeepAddress | Action::Edit | Action::MakeDefault => {
                tab(Section::Connection, row)
            }
            Action::Pair => tab(Section::Pairing, row),
            Action::Unpair => ActionFacts {
                destructive: true,
                ..tab(Section::Pairing, row)
            },
            Action::Wake => tab(Section::Power, stream),
            Action::Host(_) => tab(Section::Power, row),
            Action::SendLogs => tab(Section::Logs, row),
            Action::Forget => ActionFacts {
                destructive: true,
                ..tab(Section::Remove, row)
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

/// A tab of a host's details.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section {
    Presets,
    Screen,
    Connection,
    Pairing,
    Power,
    Logs,
    Remove,
}

impl Section {
    fn name(self) -> &'static str {
        match self {
            Section::Presets => pf_l10n::client::hostcard_section_presets(),
            Section::Screen => pf_l10n::client::hostcard_section_screen(),
            Section::Connection => pf_l10n::client::hostcard_section_connection(),
            Section::Pairing => pf_l10n::client::hostcard_section_pairing(),
            Section::Power => pf_l10n::client::hostcard_section_power(),
            Section::Logs => pf_l10n::client::hostcard_section_logs(),
            Section::Remove => pf_l10n::common::common_remove(),
        }
    }
}

/// What the menu was raised on. A host is boxed: the screen is a variant of one enum.
#[derive(Clone)]
pub(crate) enum Subject {
    /// A host card: saved, pinned (the pin rides in the row) or discovered.
    Host(Box<HostRow>),
    /// A title on a shelf, with the serving host (pin included) so a link off a pinned
    /// card still streams as that card does.
    Game {
        host: Box<HostRow>,
        game: Rc<LibraryGame>,
        cover: Option<Cover>,
    },
}

pub(crate) struct CardMenu {
    /// By value: discovery rewrites the carousel while this is up, and an index would
    /// retarget Forget onto whatever slid into the slot.
    subject: Subject,
    mode: Mode,
    /// A destructive row armed on the first press fires on the second. `Option<Action>`:
    /// arming Forget must not fire Restart if focus moved.
    armed: Option<Action>,
    /// The tab a host's details show, one section each.
    tab: usize,
    /// Focus is on the tabs, and not in the rows.
    on_tabs: bool,
}

/// What happened to a row, called by its place among the rows, or to the tabs.
pub(crate) enum Msg {
    On(usize),
    Choose(usize),
    OnTabs,
    /// To the section at this place.
    Tab(usize),
    /// From the tabs into the rows.
    Rows,
}

impl CardMenu {
    pub(crate) fn for_host(host: &HostRow) -> CardMenu {
        CardMenu::on(Subject::Host(Box::new(host.clone())), Mode::Menu)
    }

    /// The presets, for one connect to `host`.
    pub(crate) fn connect_with(host: &HostRow) -> CardMenu {
        CardMenu::on(Subject::Host(Box::new(host.clone())), Mode::ConnectWith)
    }

    /// `host`'s details, in sections.
    pub(crate) fn host_details(host: &HostRow) -> CardMenu {
        CardMenu::on(Subject::Host(Box::new(host.clone())), Mode::Details)
    }

    pub(crate) fn for_game(host: &HostRow, game: &LibraryGame, cover: Option<Cover>) -> CardMenu {
        CardMenu::on(
            Subject::Game {
                host: Box::new(host.clone()),
                game: Rc::new(game.clone()),
                cover,
            },
            Mode::Menu,
        )
    }

    /// This subject in another mode, replacing this screen.
    fn to(&self, mode: Mode) -> Screen {
        Screen::CardMenu(Hosted::of(CardMenu::on(self.subject.clone(), mode)))
    }

    fn on(subject: Subject, mode: Mode) -> CardMenu {
        CardMenu {
            subject,
            mode,
            armed: None,
            tab: 0,
            on_tabs: false,
        }
    }

    /// A host's details, which sit in section tabs; a title's stay one card.
    fn tabbed(&self) -> bool {
        self.mode == Mode::Details && matches!(self.subject, Subject::Host(_))
    }

    /// The details' sections in order, the empty ones dropped.
    fn sections(&self, store: &dyn SettingsStore) -> Vec<Section> {
        let mut out: Vec<Section> = Vec::new();
        for a in self.details(self.host(), store) {
            if !out.contains(&Self::section(a)) {
                out.push(Self::section(a));
            }
        }
        out
    }

    fn host(&self) -> &HostRow {
        match &self.subject {
            Subject::Host(h) => h,
            Subject::Game { host, .. } => host,
        }
    }

    /// Commands address the host, not a pinned card's composite key.
    fn host_key(&self) -> &str {
        self.host().host_key()
    }

    /// The presets this host pins as cards, by id.
    fn pinned(&self, store: &dyn SettingsStore) -> Vec<String> {
        let h = self.host();
        store
            .known_hosts()
            .resolve(Some(&h.fp_hex), &h.addr, h.port)
            .map(|k| k.pinned_presets.clone())
            .unwrap_or_default()
    }

    /// The rows this menu offers. A TV has no clipboard, so no Copy link; home-screen
    /// shortcuts and launcher files are Android's, off TV. Only Android TV's sessions share a
    /// clipboard, and this row is what turns that off there. An Apple TV offers no pad
    /// session. This device's own host offers no stream verb ([`Self::streams`]).
    pub(super) fn actions(
        &self,
        store: &dyn SettingsStore,
        book: &ProfileBook,
        device: &Device,
    ) -> Vec<Action> {
        let mut rows = self.all_actions(store, book);
        let facts = device.platform.facts();
        let local = self.host().local;
        rows.retain(|a| match a {
            _ if local && Self::streams(*a) => false,
            Action::Hide => device.hides,
            Action::CopyLink => !device.tv,
            Action::Clipboard => facts.clipboard.given(device.tv),
            Action::KeepAddress => facts.keep_address,
            Action::Controller => facts.pad_session.given(device.tv),
            Action::HomeScreen | Action::LauncherFile | Action::LauncherFiles => {
                facts.launcher_files.given(device.tv)
            }
            _ => true,
        });
        rows
    }

    fn all_actions(&self, store: &dyn SettingsStore, book: &ProfileBook) -> Vec<Action> {
        let host = match (&self.subject, self.mode) {
            (_, Mode::ConnectWith) => {
                return std::iter::once(Action::Preset(None))
                    .chain((0..store.presets().len()).map(|i| Action::Preset(Some(i))))
                    .collect();
            }
            // No Play row: the poster's OK launches it. The Mac's four rows, the title's files,
            // and End game while the host runs a launch of this device's.
            (Subject::Game { game, .. }, Mode::Menu) => {
                let mut rows = vec![Action::PlayWith, Action::Favorite];
                rows.extend(self.hide_name(book).map(|_| Action::Hide));
                rows.extend([Action::TitleDetails, Action::CopyLink]);
                rows.extend(
                    game.install
                        .as_ref()
                        .and_then(|f| f.action)
                        .map(Action::Files),
                );
                rows.extend(game.endable.then_some(Action::EndGame));
                return rows;
            }
            (Subject::Game { game, .. }, _) => {
                let mut rows = vec![Action::Play, Action::Favorite];
                rows.extend(self.hide_name(book).map(|_| Action::Hide));
                rows.extend([
                    Action::BindPreset,
                    Action::CopyLink,
                    Action::HomeScreen,
                    Action::LauncherFile,
                ]);
                rows.extend(
                    game.install
                        .as_ref()
                        .and_then(|f| f.action)
                        .map(Action::Files),
                );
                rows.extend(game.endable.then_some(Action::EndGame));
                return rows;
            }
            (Subject::Host(h), _) => h,
        };
        let wake = host.can_wake && !host.online;
        if self.mode == Mode::Details {
            let sections = self.sections(store);
            let Some(&shown) = sections.get(self.tab).or(sections.last()) else {
                return Vec::new();
            };
            let mut rows = self.details(host, store);
            rows.retain(|a| Self::section(*a) == shown);
            return rows;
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
        let resume = host.resume.as_ref().filter(|_| host.paired && host.online);
        let mut a: Vec<Action> = resume.map(|_| Action::Resume).into_iter().collect();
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
        if wake {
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

    /// Host details, section by section; the tab strip takes the sections in this order.
    /// Power leads: sleep and shut down are the rows a player reaches for nightly, the
    /// rest is set once. An empty section drops out, as does a stream row on this device's
    /// own host. A found host has none: every row writes to a record it does not have. A host
    /// with an invite has only the rows that ask the host nothing.
    fn details(&self, host: &HostRow, store: &dyn SettingsStore) -> Vec<Action> {
        if !host.saved {
            return Vec::new();
        }
        let mut a = Vec::new();
        if host.invite_ended.is_some() {
            a.push(Action::BindPreset);
            a.extend((0..store.presets().len()).map(Action::Pin));
            a.extend([Action::Clipboard, Action::Forget]);
            return a;
        }
        if host.can_wake && !host.online {
            a.push(Action::Wake);
        }
        a.extend((0..host.actions.len()).map(Action::Host));
        a.push(Action::BindPreset);
        a.extend((0..store.presets().len()).map(Action::Pin));
        if let Some(s) = host.screens.as_ref().filter(|_| host.paired) {
            let preset = host.screen_preset();
            a.extend((0..s.rows_under(preset).len()).map(Action::Screen));
            a.extend(s.note_under(preset).map(|_| Action::ScreenNote));
        }
        if host.paired && host.online {
            a.extend([Action::Controller, Action::SpeedTest]);
        }
        a.push(Action::Clipboard);
        a.push(Action::KeepAddress);
        a.push(Action::Edit);
        // A record to point at: a discovered row has no id.
        if host.paired && host.id.is_some() {
            a.push(Action::MakeDefault);
        }
        if host.paired {
            a.push(Action::LauncherFiles);
        }
        a.push(Action::Pair);
        if host.paired {
            a.push(Action::Unpair);
        }
        if pf_client_core::logring::can_send(host.paired, host.online) {
            a.push(Action::SendLogs);
        }
        a.push(Action::Forget);
        a.retain(|a| !(host.local && Self::streams(*a)));
        a
    }

    /// The section, and so the tab, a details row sits in. A row details never show falls in
    /// the last.
    fn section(a: Action) -> Section {
        a.facts().section.unwrap_or(Section::Remove)
    }

    fn icon(&self, a: Action) -> &'static str {
        match a {
            Action::Resume
            | Action::ConnectWith
            | Action::PlayWith
            | Action::Play
            | Action::Preset(_) => "play",
            Action::Favorite => "check",
            Action::Hide => "eye-off",
            Action::TitleDetails => "info",
            Action::Browse => "gamepad-2",
            Action::SwitchProfile => "refresh-cw",
            Action::Wake => "power",
            Action::CopyLink => "link",
            Action::HomeScreen => "house",
            Action::LauncherFile | Action::LauncherFiles => "save",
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
            Action::MakeDefault => "house",
            Action::Host(i) => match self.host().actions.get(i).map(|x| x.id.as_str()) {
                Some("power.sleep") => "moon",
                Some("power.reboot") => "rotate-cw",
                _ => "power",
            },
            Action::Screen(i) if self.screen(i).is_some_and(|r| r.checked) => "check",
            Action::Screen(_) => "monitor",
            Action::ScreenNote => "lock",
            Action::SendLogs => "scroll-text",
            Action::Forget => "trash-2",
            Action::EndGame => "x",
            Action::Files(InstallAction::Install | InstallAction::Resume) => "download",
            Action::Files(InstallAction::Pause) => "pause",
            Action::Files(InstallAction::Remove) => "trash-2",
        }
    }

    /// The name of the profile a title here hides for: the one its shelf plays as, where the
    /// box lets this device hide its titles. Never for the desktop tile, which is the host.
    fn hide_name(&self, book: &ProfileBook) -> Option<String> {
        let Subject::Game { host, game, .. } = &self.subject else {
            return None;
        };
        let pick = host.remembered().map(|p| p.id.as_str());
        let row = pf_client_core::hide::offer(book.listed(&host.fp_hex), pick)?;
        (game.id != crate::library::DESKTOP_ID).then(|| row.display_name.clone())
    }

    /// The title is marked on this device.
    fn is_favorite(&self, settings: &pf_client_core::trust::Settings) -> bool {
        match &self.subject {
            Subject::Game { host, game, .. } => {
                crate::library::favorites(settings, &host.fp_hex).contains(&game.id)
            }
            Subject::Host(_) => false,
        }
    }

    /// Row `i` of the host's Screen section, read from the host row the menu opened on, under
    /// the preset its card connects with.
    fn screen(&self, i: usize) -> Option<ScreenRow> {
        let h = self.host();
        let rows = h.screens.as_ref()?.rows_under(h.screen_preset());
        rows.into_iter().nth(i)
    }

    /// Why the host, or the card's preset, decides the screen, when one does.
    fn screen_note(&self) -> Option<String> {
        let h = self.host();
        h.screens.as_ref()?.note_under(h.screen_preset())
    }

    /// `default` (`Settings::default_host`) names this row. A derived default reads as unset.
    fn is_default(&self, default: Option<&str>) -> bool {
        let id = self.host().id.as_deref();
        id.is_some() && default == id
    }

    fn label(&self, a: Action, ctx: &Ctx) -> String {
        let presets = || ctx.store.presets();
        match a {
            Action::Resume => (self.host().resume.as_ref())
                .map(|g| pf_l10n::client::lib_resume_title(&g.title))
                .unwrap_or_default(),
            Action::ConnectWith => pf_l10n::console::console_card_connect_with().into(),
            Action::Browse => pf_l10n::console::console_card_browse_games().into(),
            Action::SwitchProfile => pf_l10n::client::hostcard_switch_profile().into(),
            Action::Wake => pf_l10n::client::hostcard_wake().into(),
            Action::CopyLink => pf_l10n::client::hostcard_copy_link().into(),
            Action::HomeScreen => pf_l10n::client::link_home_screen().into(),
            Action::LauncherFile => pf_l10n::client::link_launcher_file().into(),
            Action::LauncherFiles => pf_l10n::client::link_launcher_files().into(),
            Action::Details => pf_l10n::client::hostcard_details().into(),
            Action::Unpin => pf_l10n::client::hostcard_unpin_card().into(),
            Action::Pair if self.host().paired => {
                pf_l10n::console::console_card_pair_again().into()
            }
            Action::Pair => pf_l10n::console::console_card_pair().into(),
            Action::Unpair if self.armed == Some(Action::Unpair) => {
                pf_l10n::console::console_card_unpair_armed().into()
            }
            Action::Unpair => pf_l10n::console::console_card_unpair().into(),
            Action::AddHost => pf_l10n::console::console_card_add_host().into(),
            Action::PlayWith => match &self.subject {
                Subject::Game { host, game, .. } if LibraryScreen::on_desk(host, game) => {
                    pf_l10n::console::console_card_connect_with().into()
                }
                Subject::Game { game, .. } if game.running => {
                    pf_l10n::client::lib_resume_with_preset().into()
                }
                _ => pf_l10n::client::lib_play_with_preset().into(),
            },
            Action::Play => match &self.subject {
                Subject::Game { host, game, .. } if game.running => {
                    LibraryScreen::ok_word(host, game).into()
                }
                _ => pf_l10n::common::common_play().into(),
            },
            Action::EndGame if self.armed == Some(Action::EndGame) => {
                pf_l10n::client::lib_end_game_armed().into()
            }
            Action::EndGame => pf_l10n::client::lib_end_game().into(),
            Action::Files(InstallAction::Remove) if self.armed == Some(a) => {
                pf_l10n::client::lib_download_remove_armed().into()
            }
            Action::Files(f) => match &self.subject {
                Subject::Game { game, .. } => f.label(game.install.as_ref().map(|i| &i.install)),
                Subject::Host(_) => String::new(),
            },
            Action::Favorite if self.is_favorite(ctx.settings) => {
                pf_l10n::client::lib_favorite_remove().into()
            }
            Action::Favorite => pf_l10n::client::lib_favorite_add().into(),
            Action::Hide => {
                pf_l10n::client::lib_hide_for(self.hide_name(ctx.profiles).unwrap_or_default())
            }
            Action::TitleDetails => pf_l10n::client::lib_title_details().into(),
            Action::BindPreset => match self.subject {
                Subject::Game { .. } => pf_l10n::client::lib_title_preset().into(),
                Subject::Host(_) => pf_l10n::console::console_card_default_preset().into(),
            },
            Action::Pin(i) => {
                let Some(PresetEntry { id, name, .. }) = presets().get(i).cloned() else {
                    return String::new();
                };
                match self.pinned(ctx.store).contains(&id) {
                    true => pf_l10n::console::console_card_pin_on(name),
                    false => pf_l10n::console::console_card_pin_off(name),
                }
            }
            // The session binary runs the whole check; the other shells measure speed.
            Action::SpeedTest if ctx.device.platform.facts().network_check => {
                pf_l10n::console::console_card_check_network().into()
            }
            Action::SpeedTest => pf_l10n::client::hostcard_speed_test().into(),
            Action::Controller => pf_l10n::client::hostcard_use_as_controller().into(),
            Action::Clipboard if self.host().clipboard_sync => {
                pf_l10n::console::console_card_clipboard_on().into()
            }
            Action::Clipboard => pf_l10n::console::console_card_clipboard_off().into(),
            Action::KeepAddress if self.host().keep_addr => {
                pf_l10n::console::console_card_keep_address_on().into()
            }
            Action::KeepAddress => pf_l10n::console::console_card_keep_address_off().into(),
            Action::Edit => pf_l10n::client::hostcard_edit().into(),
            // Geist carries no U+2713, so a check mark here draws as a missing glyph.
            Action::MakeDefault if self.is_default(ctx.settings.default_host.as_deref()) => {
                pf_l10n::console::console_card_default_host_on().into()
            }
            Action::MakeDefault => pf_l10n::console::console_card_default_host_off().into(),
            Action::Host(i) => match self.host().actions.get(i) {
                Some(act) if self.armed == Some(a) => {
                    pf_l10n::client::ring_host_action_confirm(&act.label)
                }
                Some(act) => act.label.clone(),
                None => String::new(),
            },
            Action::Screen(i) => self.screen(i).map(|r| r.label).unwrap_or_default(),
            Action::ScreenNote => self.screen_note().unwrap_or_default(),
            Action::SendLogs => pf_l10n::client::hostcard_send_logs().into(),
            Action::Forget if self.armed == Some(Action::Forget) => {
                pf_l10n::console::console_card_remove_armed().into()
            }
            Action::Forget => pf_l10n::client::hostcard_remove().into(),
            Action::Preset(None) => pf_l10n::client::hostcard_default_settings().into(),
            Action::Preset(Some(i)) => presets().get(i).map(|p| p.name.clone()).unwrap_or_default(),
        }
    }

    /// Host-reported verbs and screens can be unavailable. The row stays; activating it says why.
    fn enabled(&self, a: Action) -> bool {
        match a {
            Action::Host(i) => self.host().actions.get(i).is_none_or(|act| act.available),
            Action::Screen(i) => self.screen(i).is_none_or(|r| r.pickable),
            Action::ScreenNote => false,
            _ => true,
        }
    }

    /// `punktfunk://` from the store at activation, never at open: the row may have left
    /// the store while the menu was up.
    fn link(&self, store: &dyn SettingsStore) -> Option<String> {
        match &self.subject {
            Subject::Host(h) => crate::screens::host_link(store, h),
            Subject::Game { host, game, .. } => crate::screens::saved_host_link(
                store,
                &host.fp_hex,
                &host.addr,
                host.port,
                host.pin.as_ref().map(|p| p.id.as_str()),
                Some(game.id.as_str()),
            ),
        }
    }

    /// What a shortcut or launcher file is called: the title, or the host for its desktop.
    fn link_title(&self) -> String {
        match &self.subject {
            Subject::Game { game, .. } if game.id != crate::library::DESKTOP_ID => {
                game.title.clone()
            }
            Subject::Game { host, .. } | Subject::Host(host) => host.name.clone(),
        }
    }

    /// A connect with `preset`: a card's is the host alone. A poster's does what Play does:
    /// the preset is the stream's, not the title's.
    fn connect(&self, preset: Option<String>) -> super::ConnectIntent {
        let intent = match &self.subject {
            Subject::Game { host, game, .. } => LibraryScreen::launch_on(host, game),
            Subject::Host(host) => super::ConnectIntent::to_host(host, None),
        };
        intent.with_preset(preset)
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
            Action::ConnectWith | Action::PlayWith => fx.replace(self.to(Mode::ConnectWith)),
            Action::Details | Action::TitleDetails => fx.replace(self.to(Mode::Details)),
            // What OK on the poster does.
            Action::Play => {
                if let Subject::Game { host, game, .. } = &self.subject {
                    fx.connect = Some(LibraryScreen::launch_on(host, game));
                }
                fx.pop();
            }
            Action::Resume => {
                let host = self.host();
                fx.connect = (host.resume.as_ref())
                    .map(|g| super::ConnectIntent::to_host(host, Some((&g.id, &g.title))));
                fx.pop();
            }
            Action::Favorite => {
                let Subject::Game { host, game, .. } = &self.subject else {
                    return;
                };
                let mut on = false;
                ctx.write(|c| {
                    on = crate::library::toggle_favorite(c.settings, &host.fp_hex, &game.id);
                    true
                });
                fx.toast = Some(if on {
                    pf_l10n::client::lib_favorite_added(&game.title)
                } else {
                    pf_l10n::client::lib_favorite_removed(&game.title)
                });
                if self.mode == Mode::Menu {
                    fx.pop();
                }
            }
            // The title leaves the shelf when the host says it took it; its answer is the toast.
            Action::Hide => {
                let (Subject::Game { host, game, .. }, Some(name)) =
                    (&self.subject, self.hide_name(ctx.profiles))
                else {
                    return;
                };
                let Some(profile) = host.remembered() else {
                    return;
                };
                fx.cmds.push(ConsoleCmd::SetHidden {
                    addr: host.addr.clone(),
                    mgmt: host.mgmt_port,
                    fp_hex: host.fp_hex.clone(),
                    profile: profile.id.clone(),
                    name,
                    app_id: game.id.clone(),
                    title: game.title.clone(),
                    hidden: true,
                });
                fx.pop();
            }
            Action::SwitchProfile => {
                let host = self.host();
                if let Some(s) = super::profiles::ProfilesScreen::switch(host, ctx.profiles) {
                    let screen = s.opened(host, fx);
                    fx.replace(screen);
                }
            }
            // The games under the row; the shell falls back to the Games tab.
            Action::Browse => {
                fx.browse = true;
                fx.pop();
            }
            Action::Wake => {
                fx.cmds.push(ConsoleCmd::wake(&key, false));
                fx.pop();
            }
            Action::Pair => {
                let pair = Pair::new(self.host(), &ctx.device.name, Offer::Any);
                fx.replace(Screen::Pair(Hosted::of(pair)));
            }
            Action::AddHost => {
                save_host(self.host(), fx);
                fx.pop();
            }
            // Toggles what the row showed, not what the rebase reads.
            Action::MakeDefault => {
                let on = !self.is_default(ctx.settings.default_host.as_deref());
                let name = self.host().name.clone();
                let id = self.host().id.clone();
                ctx.write(|c| {
                    c.settings.default_host = on.then_some(id).flatten();
                    true
                });
                let opens = start::StartIn::parse(&ctx.settings.start_in) != start::StartIn::Hosts;
                fx.toast = Some(match (on, opens) {
                    (true, true) => pf_l10n::console::console_card_opens_on_launch(&name),
                    (true, false) => pf_l10n::console::console_card_is_default_body(&name),
                    (false, _) => pf_l10n::console::console_card_not_default_body(&name),
                });
            }
            Action::SendLogs => {
                let host = self.host();
                fx.cmds.push(ConsoleCmd::SendLogs {
                    addr: host.addr.clone(),
                    mgmt: host.mgmt_port,
                    fp_hex: host.fp_hex.clone(),
                    host_name: host.name.clone(),
                });
                fx.toast = Some(pf_l10n::client::hostcard_sending_logs(&host.name));
                fx.pop();
            }
            Action::SpeedTest => {
                let host = self.host();
                fx.cmds.push(ConsoleCmd::SpeedTest {
                    key,
                    addr: host.addr.clone(),
                    port: host.port,
                    fp_hex: host.fp_hex.clone(),
                    host_name: host.name.clone(),
                });
                // No toast: the takeover the service raises is the feedback.
                fx.pop();
            }
            Action::Controller => {
                fx.cmds.push(ConsoleCmd::pad_session(self.host()));
                fx.pop();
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
            // No toast: the OS's own confirmation or save dialog follows.
            Action::HomeScreen | Action::LauncherFile => {
                match self.link(store) {
                    Some(url) => {
                        let title = self.link_title();
                        fx.action = Some(match action {
                            Action::HomeScreen => OverlayAction::PinShortcut { url, title },
                            _ => OverlayAction::SaveLauncherFile { url, title },
                        });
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
                fx.pop();
            }
            Action::Preset(i) => {
                let preset = i.and_then(|i| store.presets().get(i).map(|p| p.id.clone()));
                fx.connect = Some(self.connect(preset));
                fx.pop();
            }
            Action::Edit => {
                let form = super::add_host::AddHost::edit(self.host());
                fx.replace(Screen::AddHost(Hosted::of(form)));
            }
            // Same screen either way; the subject decides which binding it writes.
            Action::BindPreset => {
                let host_name = self.host().name.clone();
                let screen = match &self.subject {
                    Subject::Game { game, .. } => super::bind_preset::BindPreset::for_game(
                        key,
                        host_name,
                        super::bind_preset::GameSubject {
                            id: game.id.clone(),
                            title: game.title.clone(),
                        },
                        store.presets(),
                    ),
                    Subject::Host(_) => {
                        super::bind_preset::BindPreset::new(key, host_name, store.presets())
                    }
                };
                fx.replace(Screen::BindPreset(Hosted::of(screen)));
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
                let host = self.host();
                let on = !host.clipboard_sync;
                fx.toast = Some(if on {
                    pf_l10n::console::console_card_clipboard_shared_body(&host.name)
                } else {
                    pf_l10n::console::console_card_clipboard_unshared_body(&host.name)
                });
                fx.cmds.push(ConsoleCmd::SetClipboard { key, on });
                fx.pop();
            }
            Action::KeepAddress => {
                let host = self.host();
                let on = !host.keep_addr;
                fx.toast = Some(if on {
                    pf_l10n::console::console_card_address_kept_body(&host.name)
                } else {
                    pf_l10n::console::console_card_address_released_body(&host.name)
                });
                fx.cmds.push(ConsoleCmd::SetKeepAddress { key, on });
                fx.pop();
            }
            Action::Unpair => {
                fx.cmds.push(ConsoleCmd::UnpairHost { key });
                fx.toast = Some(pf_l10n::console::console_card_unpaired_body(
                    &self.host().name,
                ));
                fx.pop();
            }
            Action::EndGame => {
                let Subject::Game { host, game, .. } = &self.subject else {
                    return;
                };
                fx.cmds.push(ConsoleCmd::EndGame {
                    addr: host.addr.clone(),
                    mgmt: host.mgmt_port,
                    fp_hex: host.fp_hex.clone(),
                    app_id: game.id.clone(),
                    title: game.title.clone(),
                    profile: None,
                });
                fx.toast = Some(pf_l10n::client::lib_end_game_ending(&game.title));
                fx.pop();
            }
            Action::Files(f) => {
                let Subject::Game { host, game, .. } = &self.subject else {
                    return;
                };
                fx.cmds.push(ConsoleCmd::Install {
                    addr: host.addr.clone(),
                    mgmt: host.mgmt_port,
                    fp_hex: host.fp_hex.clone(),
                    app_id: game.id.clone(),
                    title: game.title.clone(),
                    action: f,
                });
                fx.toast = Some(match f {
                    InstallAction::Install | InstallAction::Resume => {
                        pf_l10n::client::lib_install_starting(&game.title)
                    }
                    InstallAction::Pause => pf_l10n::client::lib_download_pausing(&game.title),
                    InstallAction::Remove => pf_l10n::client::lib_removing(&game.title),
                });
                fx.pop();
            }
            Action::Forget => {
                fx.cmds.push(ConsoleCmd::ForgetHost { key });
                fx.toast = Some(pf_l10n::console::console_card_removed(&self.host().name));
                fx.pop();
            }
            Action::Host(i) => {
                let host = self.host();
                let Some(act) = host.actions.get(i) else {
                    return;
                };
                // The host says no: say why rather than send a request it will refuse.
                if !act.available {
                    let why = act.unavailable_reason.clone();
                    fx.toast = Some(if why.is_empty() {
                        pf_l10n::client::hostcard_action_unavailable_body(&act.label)
                    } else {
                        why
                    });
                    fx.pop();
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
                fx.pop();
            }
            // A greyed row says why rather than write a pick the host would not take; the
            // checked row has nothing to write.
            Action::Screen(i) => {
                let host = self.host();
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
                fx.pop();
            }
            Action::ScreenNote => {
                fx.toast = self.screen_note();
            }
            Action::Unpin => {
                if let Some(p) = &self.host().pin {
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

impl ScreenState for CardMenu {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let rows = |s: &CardMenu| s.actions(ctx.store, ctx.profiles, ctx.device);
        let first = |s: &CardMenu| rows(s).first().map(|a| Focus::On(a.id()));
        match msg {
            // Arming is per row: leaving it must not leave a live trigger on the next one.
            Msg::On(i) => {
                self.on_tabs = false;
                self.armed = self.armed.filter(|a| rows(self).get(i) == Some(a));
            }
            Msg::OnTabs => (self.on_tabs, self.armed) = (true, None),
            // From its first row, where focus is in the rows.
            Msg::Tab(tab) => {
                (self.tab, self.armed) = (tab, None);
                fx.focus = first(self).filter(|_| !self.on_tabs);
                return Some(MenuPulse::Tab);
            }
            Msg::Rows => fx.focus = first(self),
            Msg::Choose(i) => {
                if let Some(action) = rows(self).get(i).copied() {
                    self.run(action, ctx, fx);
                }
                return Some(MenuPulse::Confirm);
            }
        }
        Some(MenuPulse::Move)
    }

    fn title(&self) -> String {
        let name = match &self.subject {
            Subject::Host(h) => match &h.pin {
                Some(p) => format!("{} \u{b7} {}", h.name, p.name),
                None => h.name.clone(),
            },
            Subject::Game { game, .. } => game.title.clone(),
        };
        match (self.mode, &self.subject) {
            (Mode::Details, Subject::Game { .. }) | (Mode::Menu, _) => name,
            (Mode::Details, _) => pf_l10n::console::console_card_details_title(name),
            (Mode::ConnectWith, Subject::Game { host, game, .. })
                if LibraryScreen::on_desk(host, game) =>
            {
                pf_l10n::console::console_card_connect_with_title(&host.name)
            }
            (Mode::ConnectWith, Subject::Game { game, .. }) if game.running => {
                pf_l10n::client::lib_resume_with_title(name)
            }
            (Mode::ConnectWith, Subject::Game { .. }) => pf_l10n::client::lib_play_with_title(name),
            (Mode::ConnectWith, _) => pf_l10n::console::console_card_connect_with_title(name),
        }
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_choose()),
            Hint::new(HintKey::Back, pf_l10n::common::common_close()),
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
mod tests;
