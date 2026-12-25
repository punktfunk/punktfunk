//! The card menu: what a hold (OK held on a remote, Y, a long press, a right click) opens
//! on a host card or a poster, and Host details, where everything else a saved host
//! offers lives in section tabs. One screen in three modes; the subject names the object and
//! [`CardMenu::actions`] owns the verbs.
//!
//! A host card's menu is six rows at most, a pinned card's three, each led by Resume while
//! this device's game runs there; a discovered one's two, a poster's four, plus Hide, its files and End game; a poster's Details is its card, cover
//! and facts beside its verbs. Every
//! row carries an icon; Back leaves any of them. Tests in this module pin each menu's rows
//! and the arm-then-fire rule (`console-ui-redesign.md` §2), and the host-key NUL split.

use crate::glyphs::{Hint, HintKey};
use crate::library::LibraryGame;
use crate::model::{ConsoleCmd, HostRow};
use crate::pointer::Pointer;
use crate::screens::library::LibraryScreen;
use crate::screens::profiles::ProfileBook;
use crate::screens::{Ctx, Device, Outbox, Screen, ScreenView};
use crate::store::{PresetEntry, SettingsStore};
use crate::theme::{corner, Fonts, Frame, Tone, Type, HALF_CAP};
use crate::widgets::cover::{crop, draw_poster_placeholder};
use crate::widgets::{blurb, ListMsg, MenuList, RowSpec, TabStrip, LIST_FLOOR, TAB_STRIP_H};
use pf_client_core::console::OverlayAction;
use pf_client_core::display_targets::{RowKind, ScreenRow};
use pf_client_core::library::InstallAction;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use pf_client_core::start;
use skia_safe::{Canvas, Image, Rect};

/// Under this width, in dp, the title card stands its facts under the cover, not beside it.
const TITLE_STACKS_BELOW: f64 = 600.0;
/// The share of the card's height a stacked cover takes: the rest holds the facts and verbs.
const STACKED_COVER: f64 = 0.4;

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
            Action::SpeedTest | Action::Clipboard | Action::LauncherFiles => {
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

/// What the menu was raised on.
#[derive(Clone)]
pub(crate) enum Subject {
    /// A host card: saved, pinned (the pin rides in the row) or discovered.
    Host(HostRow),
    /// A title on a shelf, with the serving host (pin included) so a link off a pinned
    /// card still streams as that card does.
    Game {
        host: HostRow,
        game: Box<LibraryGame>,
        cover: Option<Image>,
    },
}

pub(crate) struct CardMenu {
    /// By value: discovery rewrites the carousel while this is up, and an index would
    /// retarget Forget onto whatever slid into the slot.
    subject: Subject,
    mode: Mode,
    list: MenuList,
    /// A destructive row armed on the first press fires on the second. `Option<Action>`:
    /// arming Forget must not fire Restart if the cursor moved.
    armed: Option<Action>,
    /// A host's details, one section per tab: the tab shown, its strip, and whether the
    /// D-pad stands on the strip rather than the rows. Boxed: the screen is a variant of
    /// one enum.
    tab: usize,
    strip: Box<TabStrip>,
    strip_focus: bool,
}

impl CardMenu {
    pub(crate) fn for_host(host: &HostRow) -> CardMenu {
        CardMenu::on(Subject::Host(host.clone()), Mode::Menu)
    }

    /// The presets, for one connect to `host`.
    pub(crate) fn connect_with(host: &HostRow) -> CardMenu {
        CardMenu::on(Subject::Host(host.clone()), Mode::ConnectWith)
    }

    /// `host`'s details, in sections.
    pub(crate) fn host_details(host: &HostRow) -> CardMenu {
        CardMenu::on(Subject::Host(host.clone()), Mode::Details)
    }

    pub(crate) fn for_game(host: &HostRow, game: &LibraryGame, cover: Option<Image>) -> CardMenu {
        CardMenu::on(
            Subject::Game {
                host: host.clone(),
                game: Box::new(game.clone()),
                cover,
            },
            Mode::Menu,
        )
    }

    /// This subject in another mode, replacing this screen.
    fn to(&self, mode: Mode) -> Screen {
        Screen::CardMenu(CardMenu::on(self.subject.clone(), mode))
    }

    fn on(subject: Subject, mode: Mode) -> CardMenu {
        CardMenu {
            subject,
            mode,
            list: MenuList::new(),
            armed: None,
            tab: 0,
            strip: Box::new(TabStrip::new()),
            strip_focus: false,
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

    /// Show section `tab` of `n`, wrapping, from its first row.
    fn show_tab(&mut self, tab: i32, n: usize) -> Option<MenuPulse> {
        self.tab = tab.rem_euclid(n.max(1) as i32) as usize;
        self.list.jump_to(0);
        self.armed = None;
        Some(MenuPulse::Tab)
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
    /// clipboard, and this row is what turns that off there. This device's own host offers
    /// no stream verb ([`Self::streams`]).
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
            a.push(Action::SpeedTest);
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

    fn dispatch(
        &mut self,
        msg: ListMsg,
        pulse: Option<MenuPulse>,
        actions: &[Action],
        ctx: &mut Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        let Some(action) = actions.get(self.list.cursor).copied() else {
            return pulse;
        };
        // Arming is per row: leaving it must not leave a live trigger on the next one.
        if !matches!(msg, ListMsg::Activate) && self.armed != Some(action) {
            self.armed = None;
        }
        match msg {
            ListMsg::Adjust(_) => Some(MenuPulse::Boundary),
            ListMsg::None => pulse,
            ListMsg::Activate => {
                self.run(action, ctx, fx);
                pulse
            }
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
            Action::Pair => fx.replace(Screen::Pair(super::pair::PairScreen::new(
                self.host(),
                &ctx.device.name,
                super::pair::Offer::Any,
            ))),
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
            Action::Edit => fx.replace(Screen::AddHost(super::add_host::AddHostScreen::edit(
                self.host(),
            ))),
            // Same screen either way; the subject decides which binding it writes.
            Action::BindPreset => {
                let host_name = self.host().name.clone();
                let screen = match &self.subject {
                    Subject::Game { game, .. } => super::bind_preset::BindPresetScreen::for_game(
                        key,
                        host_name,
                        super::bind_preset::GameSubject {
                            id: game.id.clone(),
                            title: game.title.clone(),
                        },
                        store.presets(),
                    ),
                    Subject::Host(_) => {
                        super::bind_preset::BindPresetScreen::new(key, host_name, store.presets())
                    }
                };
                fx.replace(Screen::BindPreset(screen));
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
                    return; // row list changed under the cursor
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
                    return; // row list changed under the cursor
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

    /// Row `a` as drawn. A destructive row stands in the error tone. The address sits on the
    /// row that edits it; the pick on the row that changes it. A Screen row shows a monitor's
    /// mode as its value and why it is greyed, else the role's hint, under it.
    fn row(&self, a: Action, ctx: &Ctx) -> RowSpec {
        let row = RowSpec {
            danger: a.facts().destructive,
            ..RowSpec::action(self.label(a, ctx), self.enabled(a)).with_icon(self.icon(a))
        };
        match (a, &self.subject) {
            (Action::Edit, Subject::Host(h)) => RowSpec {
                value: Some(format!("{}:{}", h.addr, h.port)),
                ..row
            },
            (Action::SwitchProfile, Subject::Host(h)) => RowSpec {
                value: h.profile.as_ref().map(|p| p.display_name.clone()),
                ..row
            },
            (Action::Screen(i), _) => match self.screen(i) {
                Some(s) => RowSpec {
                    value: Some(s.detail).filter(|d| !d.is_empty()),
                    note: s.reason.or(s.hint.map(String::from)),
                    header: s.header,
                    ..row
                },
                None => row,
            },
            _ => row,
        }
    }

    fn blurb(&self) -> String {
        match (&self.subject, self.mode) {
            (_, Mode::ConnectWith) => pf_l10n::console::console_card_connect_with_body().into(),
            (Subject::Host(h), _) if h.pin.is_some() => {
                pf_l10n::console::console_card_pinned_card_body().into()
            }
            (Subject::Host(h), _) if !h.saved => pf_l10n::console::console_card_found_body().into(),
            (Subject::Host(_), _) => String::new(),
            (Subject::Game { .. }, Mode::Details) => String::new(),
            (Subject::Game { host, .. }, _) => pf_l10n::client::lib_title_on_host(&host.name),
        }
    }
}

impl ScreenView for CardMenu {
    /// OK went down: the plate under the focused tab or row dips.
    fn press(&mut self) {
        if self.strip_focus {
            self.strip.press();
        } else {
            self.list.dip();
        }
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

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if ev == MenuEvent::Back {
            fx.pop();
            return None;
        }
        if self.tabbed() {
            // Up from the first row stands on the section tabs; there Left and Right walk
            // them and Down or OK returns. L1/R1 walk them from anywhere.
            let n = self.sections(ctx.store).len();
            let tab = self.tab as i32;
            match (ev, self.strip_focus) {
                (MenuEvent::JumpBack, _) => return self.show_tab(tab - 1, n),
                (MenuEvent::JumpForward, _) => return self.show_tab(tab + 1, n),
                (MenuEvent::Move(MenuDir::Up), false) if self.list.cursor == 0 => {
                    self.strip_focus = true;
                    return Some(MenuPulse::Move);
                }
                (MenuEvent::Move(MenuDir::Left), true) => return self.show_tab(tab - 1, n),
                (MenuEvent::Move(MenuDir::Right), true) => return self.show_tab(tab + 1, n),
                (MenuEvent::Move(MenuDir::Down) | MenuEvent::Confirm, true) => {
                    self.strip_focus = false;
                    return Some(MenuPulse::Move);
                }
                (MenuEvent::Move(_), true) => return Some(MenuPulse::Boundary),
                (_, true) => return None,
                _ => {}
            }
        }
        let actions = self.actions(ctx.store, ctx.profiles, ctx.device);
        let (msg, pulse) = self.list.menu(ev, actions.len());
        self.dispatch(msg, pulse, &actions, ctx, fx)
    }

    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        if self.tabbed() {
            if let Some(tab) = self.strip.pointer(p) {
                if p.press() {
                    fx.cue = self.show_tab(tab as i32, self.sections(ctx.store).len());
                }
                return true;
            }
            if p.press() {
                self.strip_focus = false;
            }
        }
        let actions = self.actions(ctx.store, ctx.profiles, ctx.device);
        let Some((msg, pulse)) = self.list.taken(p, actions.len()) else {
            return false;
        };
        fx.cue = self.dispatch(msg, pulse, &actions, ctx, fx);
        true
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_choose()),
            Hint::new(HintKey::Back, pf_l10n::common::common_close()),
        ]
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
        let mut list_rect = blurb(canvas, ui, fonts, &self.blurb(), rect, k);
        if let (Subject::Game { game, cover, .. }, Mode::Details) = (&self.subject, self.mode) {
            list_rect = title_card(canvas, ui, fonts, game, cover.as_ref(), rect, k);
        }
        let sections = if self.tabbed() {
            self.sections(ctx.store)
        } else {
            Vec::new()
        };
        self.tab = self.tab.min(sections.len().saturating_sub(1));
        let strip_h = if sections.is_empty() {
            0.0
        } else {
            TAB_STRIP_H * k
        };
        let strip_top = list_rect.top;
        list_rect.top += strip_h as f32;
        let actions = self.actions(ctx.store, ctx.profiles, ctx.device);
        // A verb comes or goes as the host wakes or lists its profiles: its action is its id.
        let rows: Vec<RowSpec> = (actions.iter())
            .map(|&a| RowSpec {
                id: Some(format!("{a:?}")),
                ..self.row(a, ctx)
            })
            .collect();
        let active = !self.strip_focus;
        self.list
            .render(canvas, ui, list_rect, &rows, fonts, k, dt, active);
        if !sections.is_empty() {
            // The tabs on the screen's margin, under the title, as Settings' sections sit.
            let bottom = strip_top + strip_h as f32;
            let r = Rect::from_ltrb(rect.left, strip_top, rect.right, bottom);
            let (tab, focused) = (self.tab, self.strip_focus);
            let names: Vec<&str> = sections.iter().map(|s| s.name()).collect();
            self.strip
                .render(canvas, ui, r, &names, tab, focused, fonts, k, dt);
        }
    }

    fn list(&self) -> Option<&MenuList> {
        Some(&self.list)
    }
}

/// A poster's card: the cover at the left, cropped to 2:3 as the shelf crops it and drawn at
/// the frame's opacity, the facts beside it. Under [`TITLE_STACKS_BELOW`] the cover shrinks
/// to [`STACKED_COVER`] of the height and the facts stand under it, where that leaves the
/// verbs two rows ([`LIST_FLOOR`]); a short side keeps them beside. Returns where its verbs go.
fn title_card(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    game: &LibraryGame,
    cover: Option<&Image>,
    rect: Rect,
    k: f64,
) -> Rect {
    let pad = ui.edge(k);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let store = [Some(game.store.clone()), game.platform.clone()]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
    let facts = [
        Some(store),
        game.developer.clone(),
        game.year.map(|y| y.to_string()),
        (!game.genres.is_empty()).then(|| game.genres.join(", ")),
        game.stats
            .as_ref()
            .and_then(|s| crate::library::stats_line(s, now)),
    ];
    let facts: Vec<String> = facts
        .into_iter()
        .flatten()
        .filter(|l| !l.is_empty())
        .collect();
    let title = fonts.at(Type::SECTION, k);
    let room = f64::from(rect.height()) - 24.0 * k;
    // Under a stacked cover: the title's cap 24 below it, a line per fact, 24 to the verbs.
    let under = 24.0 * k + 2.0 * HALF_CAP * title.size() + (facts.len() + 1) as f64 * 24.0 * k;
    let stacked = f64::from(rect.width()) < TITLE_STACKS_BELOW * k
        && room * (1.0 - STACKED_COVER) - under >= LIST_FLOOR * k;
    let ch = (room * if stacked { STACKED_COVER } else { 1.0 }).min(420.0 * k);
    let cw = ch * 2.0 / 3.0;
    let art = Rect::from_xywh(
        (f64::from(rect.left) + pad) as f32,
        (f64::from(rect.top) + 8.0 * k) as f32,
        cw as f32,
        ch as f32,
    );
    let round = (corner::BLOCK * k) as f32;
    let rr = skia_safe::RRect::new_rect_xy(art, round, round);
    canvas.save();
    canvas.clip_rrect(rr, None, true);
    match cover {
        Some(img) => {
            let src = crop(img, art);
            canvas.draw_image_rect_with_sampling_options(
                img,
                Some((&src, skia_safe::canvas::SrcRectConstraint::Fast)),
                art,
                crate::theme::art_sampling(),
                &crate::theme::fill(ui.ink(Tone::FULL)),
            );
        }
        None => draw_poster_placeholder(canvas, ui, fonts, Some(game), art, k, 1.0),
    }
    canvas.restore();
    // Under the cover the title's cap stands 24 below it.
    let (x, mut y) = match stacked {
        true => (
            f64::from(art.left),
            f64::from(art.bottom) + 24.0 * k + 2.0 * HALF_CAP * title.size(),
        ),
        false => (
            f64::from(art.right) + 28.0 * k,
            f64::from(art.top) + 26.0 * k,
        ),
    };
    let w = f64::from(rect.right) - x - pad;
    title.draw_clipped(canvas, &game.title, x, y, ui.ink(Tone::FULL), w);
    let fact = fonts.at(Type::BODY, k);
    for line in &facts {
        y += 24.0 * k;
        fact.draw_clipped(canvas, line, x, y, ui.ink(Tone::SECOND), w);
    }
    // Stacked, the verbs take the screen's width, as every menu's do.
    let left = if stacked {
        f64::from(rect.left)
    } else {
        x - 24.0 * k
    };
    Rect::from_ltrb(left as f32, (y + 24.0 * k) as f32, rect.right, rect.bottom)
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
mod tests {
    use super::*;
    use crate::model::PresetChip;
    use crate::platform::Platform;
    use crate::screens::settings::tests::fake_home;
    use crate::screens::Nav;
    use pf_client_core::display_targets::{DisplayTarget, Role, RoleInfo, Target, Targets};

    fn with_ctx<R>(f: impl FnOnce(&mut Ctx) -> R) -> R {
        fake_home();
        let mut settings = crate::store::file_store().load();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        f(&mut ctx)
    }

    /// Drive `run` over a scratch config dir. Settings come from the store, so a row that
    /// writes one reads its own last write.
    fn run_action(s: &mut CardMenu, action: Action, fx: &mut Outbox) {
        with_ctx(|ctx| s.run(action, ctx, fx));
    }

    fn rows(s: &CardMenu) -> Vec<Action> {
        rows_on(s, &Device::test())
    }

    fn rows_on(s: &CardMenu, device: &Device) -> Vec<Action> {
        s.actions(
            crate::store::file_store(),
            &crate::screens::profiles::NO_PROFILES,
            device,
        )
    }

    fn label(s: &CardMenu, a: Action) -> String {
        with_ctx(|ctx| s.label(a, ctx))
    }

    fn details(h: &HostRow) -> CardMenu {
        CardMenu::on(Subject::Host(h.clone()), Mode::Details)
    }

    /// `h`'s details tab by tab, as the D-pad meets them.
    fn tabs(h: &HostRow) -> Vec<Vec<Action>> {
        let n = details(h).sections(crate::store::file_store()).len();
        (0..n)
            .map(|tab| rows(&CardMenu { tab, ..details(h) }))
            .collect()
    }

    fn all_rows(h: &HostRow) -> Vec<Action> {
        tabs(h).concat()
    }

    fn host() -> HostRow {
        HostRow {
            addr: "10.0.0.5".into(),
            mgmt_port: 9778,
            ..HostRow::fixture("aa", "Desk")
        }
    }

    fn powered() -> HostRow {
        let act = |id: &str, label: &str, danger: bool, available: bool| crate::model::HostAction {
            id: id.into(),
            label: label.into(),
            danger,
            available,
            unavailable_reason: if available {
                String::new()
            } else {
                "this machine does not support sleep".into()
            },
        };
        HostRow {
            actions: vec![
                act("power.sleep", "Sleep host", false, true),
                act("power.reboot", "Restart host", true, true),
                act("power.shutdown", "Shut down host", true, true),
            ],
            ..host()
        }
    }

    /// An older host, without roles: its own screen, the TV this device picked, a head another
    /// device streams and one that is off.
    fn screened(locked: bool) -> HostRow {
        let head = |id: &str, label: &str| Target {
            id: id.into(),
            label: label.into(),
            connector: Some(id.into()),
            mode: Some("3840x2160@60".into()),
            ..Target::default()
        };
        HostRow {
            screens: Some(Targets {
                locked,
                host_default: DisplayTarget::Own,
                yours: Some(DisplayTarget::Monitor("HDMI-A-1".into())),
                targets: vec![
                    Target {
                        id: "own".into(),
                        label: "Own screen".into(),
                        ..Target::default()
                    },
                    head("HDMI-A-1", "LG TV"),
                    Target {
                        in_use_by: Some("Ben's Apple TV".into()),
                        ..head("DP-1", "DELL U2723QE")
                    },
                    Target {
                        enabled: false,
                        ..head("DP-2", "Samsung Odyssey")
                    },
                ],
                ..Targets::default()
            }),
            ..host()
        }
    }

    /// [`screened`] on a host that offers the three roles, this device a second screen.
    fn roled(may_choose: bool) -> HostRow {
        let mut h = screened(false);
        let t = h.screens.as_mut().unwrap();
        t.yours = Some(DisplayTarget::Own);
        t.may_choose = may_choose;
        t.role = Some(RoleInfo {
            yours: Some(Role::Second),
            host_default: Role::Only,
            offered: Role::ALL.to_vec(),
        });
        h
    }

    /// `h`'s Screen tab, and its rows.
    fn screen_tab(h: &HostRow) -> (CardMenu, Vec<Action>) {
        let d = details(h);
        let sections = d.sections(crate::store::file_store());
        let tab = sections.iter().position(|s| *s == Section::Screen);
        let s = CardMenu {
            tab: tab.expect("a Screen tab"),
            ..d
        };
        let rows = rows(&s);
        (s, rows)
    }

    fn pinned() -> HostRow {
        HostRow {
            key: "aa\u{0}prof-1".into(),
            pin: Some(PresetChip {
                id: "prof-1".into(),
                name: "4K".into(),
                accent: None,
                bitrate_kbps: None,
                host_screen: None,
            }),
            ..host()
        }
    }

    fn game() -> LibraryGame {
        LibraryGame {
            id: "steam:367520".into(),
            title: "Hollow Knight".into(),
            store: "steam".into(),
            icon: "steam".into(),
            ..Default::default()
        }
    }

    /// Under 600 dp of width the title card stacks its facts under the cover, and its verbs
    /// take the screen's width as every menu's do. Wider, both stand beside the cover.
    #[test]
    fn a_narrow_title_card_stacks_its_facts_under_the_cover() {
        let ui = crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 1500)).unwrap();
        let canvas = surface.canvas();
        let card = |w: f32, h: f32, k: f64| {
            title_card(canvas, &ui, &fonts, &game(), None, Rect::from_wh(w, h), k)
        };
        assert_eq!(
            card(780.0, 1500.0, 2.0).left,
            0.0,
            "the verbs beside a phone's cover"
        );
        let cover_right = ui.edge(1.0) + 420.0 * 2.0 / 3.0;
        let desk = card(1280.0, 800.0, 1.0);
        assert_eq!(
            f64::from(desk.left),
            cover_right + 4.0,
            "the verbs left the cover's side"
        );
    }

    /// A cover that is not 2:3 fills the title card's poster as every other cover does,
    /// cropped about its centre: a wide cover's outer thirds stay off the card.
    #[test]
    fn the_title_card_crops_a_wide_cover() {
        let mut art = skia_safe::surfaces::raster_n32_premul((900, 300)).unwrap();
        let thirds = [(1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)];
        for (i, (r, g, b)) in thirds.into_iter().enumerate() {
            let third = Rect::from_xywh(300.0 * i as f32, 0.0, 300.0, 300.0);
            let ink = skia_safe::Color4f::new(r, g, b, 1.0);
            art.canvas().draw_rect(third, &crate::theme::fill(ink));
        }
        let cover = art.image_snapshot();
        let ui = crate::theme::Frame::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        surface.canvas().clear(skia_safe::Color::BLACK);
        let rect = Rect::from_wh(1280.0, 800.0);
        title_card(
            surface.canvas(),
            &ui,
            &fonts,
            &game(),
            Some(&cover),
            rect,
            1.0,
        );
        // The row through the poster's middle: it stands 8 down and is 420 tall at k = 1.
        let info = skia_safe::ImageInfo::new(
            (1280, 1),
            skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Premul,
            None,
        );
        let mut row = vec![0u8; 1280 * 4];
        assert!(surface.read_pixels(&info, &mut row, 1280 * 4, (0, 8 + 210)));
        let count = |rgb: fn(&[u8]) -> bool| row.chunks(4).filter(|p| rgb(p)).count();
        let red = count(|p| p[0] > 200 && p[1] < 60 && p[2] < 60);
        let green = count(|p| p[1] > 200 && p[0] < 60 && p[2] < 60);
        let blue = count(|p| p[2] > 200 && p[0] < 60 && p[1] < 60);
        assert!(
            green > 200,
            "the cover's middle fills the poster: {green} px"
        );
        assert_eq!(
            (red, blue),
            (0, 0),
            "the cover's outer thirds reached the card"
        );
    }

    /// A row that loses what the player cannot get back stands in the error tone: Forget,
    /// Unpair, End game and Remove files, by their action. Every other row keeps its ink.
    #[test]
    fn a_destructive_row_takes_the_error_tone() {
        use Action::*;
        let host_menu = details(&host());
        let game_menu = CardMenu::for_game(&host(), &game(), None);
        with_ctx(|ctx| {
            let danger = |s: &CardMenu, a: Action| s.row(a, ctx).danger;
            for a in [Forget, Unpair] {
                assert!(danger(&host_menu, a), "{a:?}");
            }
            for a in [EndGame, Files(InstallAction::Remove)] {
                assert!(danger(&game_menu, a), "{a:?}");
            }
            for a in [Pair, Details, SendLogs, Wake] {
                assert!(!danger(&host_menu, a), "{a:?}");
            }
            for a in [Play, Favorite, Files(InstallAction::Install)] {
                assert!(!danger(&game_menu, a), "{a:?}");
            }
        });
    }

    /// This device's own host offers no stream verb: no Connect with, presets, screen, speed
    /// test, clipboard or wake. The library, End game, links, power, logs and Forget stay.
    #[test]
    fn this_devices_host_offers_no_stream_verb() {
        use Action::*;
        let device = Device::test();
        let here = HostRow {
            local: true,
            actions: powered().actions,
            screens: screened(false).screens,
            ..host()
        };
        assert_eq!(
            rows_on(&CardMenu::for_host(&here), &device),
            vec![Browse, CopyLink, Details]
        );
        let all = all_rows(&here);
        assert!(all.iter().all(|a| !CardMenu::streams(*a)), "{all:?}");
        assert!([Host(0), SendLogs, Forget].iter().all(|a| all.contains(a)));
        let sections = details(&here).sections(crate::store::file_store());
        assert!(!sections.contains(&Section::Presets) && !sections.contains(&Section::Screen));
        let ended = LibraryGame {
            endable: true,
            ..game()
        };
        assert_eq!(
            rows_on(&CardMenu::for_game(&here, &ended, None), &device),
            vec![Favorite, TitleDetails, CopyLink, EndGame]
        );
        let card = CardMenu::on(
            Subject::Game {
                host: here.clone(),
                game: Box::new(ended),
                cover: None,
            },
            Mode::Details,
        );
        let titles = rows_on(&card, &device);
        assert!(
            titles.contains(&Play) && !titles.contains(&BindPreset),
            "{titles:?}"
        );
        // The same rows on a host this device streams.
        assert!(all_rows(&HostRow {
            local: false,
            ..here
        })
        .contains(&SpeedTest));
    }

    /// The design's three card menus: six rows at most, three on a pin, two on a find.
    #[test]
    fn each_card_gets_its_own_short_menu() {
        use Action::*;
        let asleep = HostRow {
            can_wake: true,
            online: false,
            ..host()
        };
        assert_eq!(
            rows(&CardMenu::for_host(&asleep)),
            vec![ConnectWith, Browse, Wake, CopyLink, Details]
        );
        let pick = |remember| {
            Some(pf_client_core::profiles::ProfilePick {
                id: "kid".into(),
                display_name: "Kid".into(),
                remember,
                ..Default::default()
            })
        };
        let picked = HostRow {
            profile: pick(true),
            ..asleep.clone()
        };
        assert_eq!(
            rows(&CardMenu::for_host(&picked)),
            vec![ConnectWith, Browse, SwitchProfile, Wake, CopyLink, Details],
            "a remembered pick is one press away from changing"
        );
        let asked = HostRow {
            profile: pick(false),
            ..asleep.clone()
        };
        assert_eq!(
            rows(&CardMenu::for_host(&asked)),
            vec![ConnectWith, Browse, Wake, CopyLink, Details],
            "a pick never remembered offers nothing until the host lists its profiles"
        );
        let profile = |id: &str| pf_client_core::profiles::ListedProfile {
            id: id.into(),
            display_name: id.into(),
            ..Default::default()
        };
        let book =
            crate::screens::profiles::ProfileBook::with("aa", vec![profile("own"), profile("kid")]);
        assert_eq!(
            CardMenu::for_host(&asked).actions(crate::store::file_store(), &book, &Device::test()),
            vec![ConnectWith, Browse, SwitchProfile, Wake, CopyLink, Details],
            "two listed profiles are a choice"
        );
        assert_eq!(
            rows(&CardMenu::for_host(&host())),
            vec![ConnectWith, Browse, CopyLink, Details],
            "an awake host is not offered a wake"
        );
        assert_eq!(
            rows(&CardMenu::for_host(&pinned())),
            vec![Browse, CopyLink, Unpin]
        );
        let found = HostRow {
            saved: false,
            paired: false,
            ..host()
        };
        assert_eq!(rows(&CardMenu::for_host(&found)), vec![Pair, AddHost]);
        let unpaired = HostRow {
            paired: false,
            ..host()
        };
        assert_eq!(rows(&CardMenu::for_host(&unpaired)), vec![Pair, Details]);
        // Commands address the host, not the pin's composite key.
        assert_eq!(CardMenu::for_host(&pinned()).host_key(), "aa");
    }

    /// Switch profile opens the picker over the menu's place and asks the host for its list.
    #[test]
    fn switch_profile_asks_for_the_list() {
        let h = HostRow {
            profile: Some(pf_client_core::profiles::ProfilePick {
                id: "kid".into(),
                display_name: "Kid".into(),
                remember: true,
                ..Default::default()
            }),
            ..host()
        };
        let mut s = CardMenu::for_host(&h);
        let mut fx = Outbox::default();
        run_action(&mut s, Action::SwitchProfile, &mut fx);
        assert!(matches!(
            fx.nav,
            Some(Nav::Replace(ref sc)) if matches!(**sc, Screen::Profiles(_))
        ));
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::FetchProfiles {
                addr: "10.0.0.5".into(),
                mgmt: 9778,
                fp_hex: "aa".into(),
            }]
        );
        assert_eq!(label(&s, Action::SwitchProfile), "Switch profile\u{2026}");
    }

    #[test]
    fn browse_closes_the_menu_onto_the_games_below() {
        let mut s = CardMenu::for_host(&host());
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Browse, &mut fx);
        assert!(fx.browse && fx.tab.is_none());
        assert!(matches!(fx.nav, Some(Nav::Pop)));
    }

    #[test]
    fn details_and_connect_with_replace_the_menu() {
        for action in [Action::Details, Action::ConnectWith] {
            let mut s = CardMenu::for_host(&host());
            let mut fx = Outbox::default();
            run_action(&mut s, action, &mut fx);
            assert!(
                matches!(fx.nav, Some(Nav::Replace(ref sc)) if matches!(**sc, Screen::CardMenu(_)))
            );
        }
    }

    /// Connect with… connects once; the default row leaves the preset to the binding.
    #[test]
    fn connect_with_default_settings_names_no_preset() {
        let mut s = CardMenu::on(Subject::Host(host()), Mode::ConnectWith);
        assert_eq!(rows(&s).first(), Some(&Action::Preset(None)));
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Preset(None), &mut fx);
        let intent = fx.connect.expect("a connect");
        assert_eq!(intent.preset, None);
        assert_eq!(intent.launch, None);
        assert!(matches!(fx.nav, Some(Nav::Pop)));
    }

    #[test]
    fn a_discovered_card_adds_the_host() {
        let found = HostRow {
            saved: false,
            paired: false,
            ..host()
        };
        let mut s = CardMenu::for_host(&found);
        let mut fx = Outbox::default();
        run_action(&mut s, Action::AddHost, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::SaveHost {
                name: "Desk".into(),
                addr: "10.0.0.5".into(),
                port: 9777,
            }]
        );
    }

    /// A found host's details hold no row, whatever opens them: each row writes to a record
    /// the host does not have.
    #[test]
    fn a_found_host_has_no_details() {
        let found = HostRow {
            saved: false,
            paired: false,
            ..host()
        };
        assert_eq!(all_rows(&found), Vec::new());
        assert_eq!(rows(&details(&found)), Vec::new());
    }

    /// The details of a host joined through an invite, before and after the invite ended, hold
    /// what this device keeps for it and its removal.
    #[test]
    fn an_invited_hosts_details_ask_it_nothing() {
        for ended in [false, true] {
            let h = HostRow {
                invite_ended: Some(ended),
                online: false,
                ..host()
            };
            let mut rows = all_rows(&h);
            rows.retain(|a| !matches!(a, Action::Pin(_)));
            assert_eq!(
                rows,
                [Action::BindPreset, Action::Clipboard, Action::Forget]
            );
        }
    }

    /// Details holds the rest, one section per tab: the speed test, logs and wake need what
    /// they always needed, and removal is the last tab.
    #[test]
    fn details_holds_everything_else_in_section_tabs() {
        let h = HostRow {
            id: Some("rec-1".into()),
            ..host()
        };
        for tab in tabs(&h) {
            let sections: Vec<Section> = tab.iter().map(|a| CardMenu::section(*a)).collect();
            assert!(
                sections.windows(2).all(|w| w[0] == w[1]),
                "one per tab: {sections:?}"
            );
        }
        let r = all_rows(&h);
        for a in [
            Action::BindPreset,
            Action::SpeedTest,
            Action::Clipboard,
            Action::KeepAddress,
            Action::Edit,
            Action::MakeDefault,
            Action::Pair,
            Action::SendLogs,
        ] {
            assert!(r.contains(&a), "{a:?} missing");
        }
        assert_eq!(r.last(), Some(&Action::Forget));

        let offline = all_rows(&HostRow {
            online: false,
            can_wake: true,
            ..host()
        });
        assert!(offline.contains(&Action::Wake));
        assert!(!offline.contains(&Action::SpeedTest) && !offline.contains(&Action::SendLogs));
        let unpaired = all_rows(&HostRow {
            paired: false,
            id: Some("rec-1".into()),
            ..host()
        });
        assert!(!unpaired.contains(&Action::MakeDefault));
    }

    /// Up from a tab's first row stands on the tabs, Right shows the next section from its
    /// top, and Down goes back to the rows.
    #[test]
    fn the_details_tabs_walk_by_dpad() {
        let mut s = details(&host());
        with_ctx(|ctx| {
            let mut fx = Outbox::default();
            let mut go = |s: &mut CardMenu, ev| s.menu(ev, ctx, &mut fx);
            let up = go(&mut s, MenuEvent::Move(MenuDir::Up));
            assert!(matches!(up, Some(MenuPulse::Move)));
            assert!(s.strip_focus);
            go(&mut s, MenuEvent::Move(MenuDir::Right));
            assert_eq!((s.tab, s.list.cursor), (1, 0));
            go(&mut s, MenuEvent::Move(MenuDir::Down));
            assert!(!s.strip_focus);
            go(&mut s, MenuEvent::JumpBack);
            assert_eq!(s.tab, 0, "L1 walks back from the rows");
        });
    }

    /// Power is the first tab when the host offers it: sleep is a nightly row, presets are
    /// set once. A host with nothing to offer opens on Presets.
    #[test]
    fn power_leads_the_details_when_the_host_offers_it() {
        let first = |h: &HostRow| details(h).sections(crate::store::file_store())[0];
        assert_eq!(first(&powered()), Section::Power);
        assert_eq!(first(&host()), Section::Presets);
        let asleep = HostRow {
            online: false,
            can_wake: true,
            ..host()
        };
        assert_eq!(first(&asleep), Section::Power);
    }

    #[test]
    fn host_actions_appear_only_when_the_host_offered_them() {
        assert!(!all_rows(&host())
            .iter()
            .any(|a| matches!(a, Action::Host(_))));
        let s = details(&powered());
        assert_eq!(
            all_rows(&powered())
                .iter()
                .filter(|a| matches!(a, Action::Host(_)))
                .count(),
            3
        );
        assert_eq!(label(&s, Action::Host(0)), "Sleep host");
        assert_eq!(s.icon(Action::Host(0)), "moon");
    }

    /// Sleep fires on one press. Restart and shut down arm; arming one must not leave the
    /// other live.
    #[test]
    fn destructive_host_actions_arm_before_they_fire() {
        let mut s = details(&powered());
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Host(0), &mut fx);
        assert!(matches!(
            fx.cmds.first(),
            Some(ConsoleCmd::HostAction { action_id, .. }) if action_id == "power.sleep"
        ));

        let mut s = details(&powered());
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Host(2), &mut fx);
        assert!(fx.cmds.is_empty(), "the first press only arms");
        assert_eq!(
            label(&s, Action::Host(2)),
            "Shut down host \u{2014} press again"
        );
        assert_eq!(label(&s, Action::Host(1)), "Restart host");
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Host(1), &mut fx);
        assert!(
            fx.cmds.is_empty(),
            "arming shut down must not leave restart armed"
        );
        let mut s = details(&powered());
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Host(2), &mut fx);
        run_action(&mut s, Action::Host(2), &mut fx);
        assert!(matches!(
            fx.cmds.first(),
            Some(ConsoleCmd::HostAction { action_id, .. }) if action_id == "power.shutdown"
        ));
    }

    #[test]
    fn an_unavailable_action_explains_itself_instead_of_firing() {
        let mut s = details(&HostRow {
            actions: vec![crate::model::HostAction {
                id: "power.sleep".into(),
                label: "Sleep host".into(),
                danger: false,
                available: false,
                unavailable_reason: "this machine does not support sleep".into(),
            }],
            ..host()
        });
        assert!(!s.enabled(Action::Host(0)));
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Host(0), &mut fx);
        assert!(fx.cmds.is_empty(), "no request the host would refuse");
        assert_eq!(
            fx.toast.as_deref(),
            Some("this machine does not support sleep")
        );
    }

    #[test]
    fn default_preset_opens_the_chooser_on_the_hosts_plain_key() {
        let mut s = details(&host());
        let mut fx = Outbox::default();
        run_action(&mut s, Action::BindPreset, &mut fx);
        match fx.nav {
            Some(Nav::Replace(screen)) => match *screen {
                Screen::BindPreset(b) => assert_eq!(b.host_name(), "Desk"),
                _ => panic!("expected the bind-preset chooser"),
            },
            _ => panic!("expected a replace"),
        }
    }

    #[test]
    fn the_clipboard_toggle_flips_the_stored_state() {
        let mut s = details(&host());
        assert!(label(&s, Action::Clipboard).ends_with("Off"));
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Clipboard, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::SetClipboard {
                key: "aa".into(),
                on: true,
            }]
        );
        let mut s = details(&HostRow {
            clipboard_sync: true,
            ..host()
        });
        assert!(label(&s, Action::Clipboard).ends_with("On"));
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Clipboard, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::SetClipboard {
                key: "aa".into(),
                on: false,
            }]
        );
    }

    #[test]
    fn the_keep_address_toggle_flips_the_stored_state() {
        let mut s = details(&host());
        assert!(label(&s, Action::KeepAddress).ends_with("Off"));
        let mut fx = Outbox::default();
        run_action(&mut s, Action::KeepAddress, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::SetKeepAddress {
                key: "aa".into(),
                on: true,
            }]
        );
        let mut s = details(&HostRow {
            keep_addr: true,
            ..host()
        });
        assert!(label(&s, Action::KeepAddress).ends_with("On"));
        let mut fx = Outbox::default();
        run_action(&mut s, Action::KeepAddress, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::SetKeepAddress {
                key: "aa".into(),
                on: false,
            }]
        );
    }

    #[test]
    fn remove_needs_two_presses() {
        let mut s = details(&host());
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Forget, &mut fx);
        assert!(fx.cmds.is_empty(), "the first press only arms");
        assert!(label(&s, Action::Forget).contains("press again"));
        run_action(&mut s, Action::Forget, &mut fx);
        assert_eq!(fx.cmds, vec![ConsoleCmd::ForgetHost { key: "aa".into() }]);
    }

    #[test]
    fn leaving_the_remove_row_disarms_it() {
        let mut s = details(&host());
        let actions = rows(&s);
        s.armed = Some(Action::Forget);
        s.list.cursor = 0;
        let mut fx = Outbox::default();
        with_ctx(|ctx| s.dispatch(ListMsg::None, None, &actions, ctx, &mut fx));
        assert_eq!(
            s.armed, None,
            "a cursor move off the row cancels the arming"
        );
    }

    /// The Mac's four rows: nothing the poster's own OK already does.
    #[test]
    fn a_poster_menu_is_the_macs_four_rows() {
        let s = CardMenu::for_game(&host(), &game(), None);
        assert_eq!(
            rows(&s),
            vec![
                Action::PlayWith,
                Action::Favorite,
                Action::TitleDetails,
                Action::CopyLink
            ]
        );
        assert_eq!(s.title(), "Hollow Knight");
        let details = CardMenu::on(s.subject.clone(), Mode::Details);
        assert_eq!(
            rows(&details),
            vec![
                Action::Play,
                Action::Favorite,
                Action::BindPreset,
                Action::CopyLink
            ]
        );
        assert_eq!(
            label(&details, Action::BindPreset),
            "Settings preset\u{2026}"
        );
    }

    /// End game shows only on a title this device launched and the host still runs, and
    /// it arms before it asks the host.
    #[test]
    fn end_game_is_offered_on_this_devices_running_launch_and_arms_first() {
        let mut running = game();
        running.running = true;
        assert!(!rows(&CardMenu::for_game(&host(), &running, None)).contains(&Action::EndGame));
        running.endable = true;
        let mut s = CardMenu::for_game(&host(), &running, None);
        assert_eq!(rows(&s).last(), Some(&Action::EndGame));
        let details = CardMenu::on(s.subject.clone(), Mode::Details);
        assert_eq!(rows(&details).last(), Some(&Action::EndGame));
        let mut fx = Outbox::default();
        run_action(&mut s, Action::EndGame, &mut fx);
        assert!(fx.cmds.is_empty(), "the first press only arms");
        assert!(label(&s, Action::EndGame).contains("press again"));
        run_action(&mut s, Action::EndGame, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::EndGame {
                addr: "10.0.0.5".into(),
                mgmt: 9778,
                fp_hex: "aa".into(),
                app_id: "steam:367520".into(),
                title: "Hollow Knight".into(),
                profile: None,
            }]
        );
    }

    /// A title's files row is the one its store state allows, and Remove arms first.
    #[test]
    fn a_titles_files_row_follows_its_install_and_remove_arms_first() {
        let installed = |action| {
            let mut g = game();
            g.install = Some(crate::library::TitleFiles {
                install: pf_client_core::library::TitleInstall {
                    state: "installed".into(),
                    size_bytes: Some(26_000_000_000),
                    free_bytes: None,
                },
                download: None,
                action,
            });
            g
        };
        assert!(!rows(&CardMenu::for_game(&host(), &installed(None), None))
            .iter()
            .any(|a| matches!(a, Action::Files(_))));
        let remove = Action::Files(InstallAction::Remove);
        let mut s = CardMenu::for_game(&host(), &installed(Some(InstallAction::Remove)), None);
        assert!(rows(&s).contains(&remove));
        assert_eq!(label(&s, remove), "Remove download \u{b7} 26 GB");
        let mut fx = Outbox::default();
        run_action(&mut s, remove, &mut fx);
        assert!(fx.cmds.is_empty(), "the first press only arms");
        run_action(&mut s, remove, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::Install {
                addr: "10.0.0.5".into(),
                mgmt: 9778,
                fp_hex: "aa".into(),
                app_id: "steam:367520".into(),
                title: "Hollow Knight".into(),
                action: InstallAction::Remove,
            }]
        );
    }

    #[test]
    fn a_posters_menu_keeps_the_shelfs_whole_host_so_a_pinned_cards_preset_survives() {
        let mut s = CardMenu::for_game(&pinned(), &game(), None);
        assert_eq!(s.host_key(), "aa");
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Preset(None), &mut fx);
        let intent = fx.connect.expect("a launch");
        assert_eq!(intent.launch.as_deref(), Some("steam:367520"));
        assert_eq!(intent.preset, None, "Default settings names no preset");
        let mut s = CardMenu::on(s.subject.clone(), Mode::Details);
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Play, &mut fx);
        let intent = fx.connect.expect("a launch");
        assert_eq!(
            intent.preset.as_deref(),
            Some("prof-1"),
            "the card's preset"
        );
        assert_eq!(intent.title, "Hollow Knight \u{b7} 4K");
    }

    /// The shelf's title on `host` in each state that changes what a press does: idle, left
    /// running by this device, run by another one, and run on this device's own host.
    fn title_states() -> [(HostRow, LibraryGame, &'static str, bool); 4] {
        let up = LibraryGame {
            running: true,
            ..game()
        };
        let own = LibraryGame {
            resumable: true,
            ..up.clone()
        };
        let here = HostRow {
            local: true,
            ..host()
        };
        [
            (host(), game(), "Play", true),
            (host(), own, "Resume", true),
            (host(), up.clone(), "Stream", false),
            (here, up, "Resume", true),
        ]
    }

    /// Play names the title, and the host gives this device its running copy back. Another
    /// device's title would start twice, so there Play streams the desktop and says so.
    #[test]
    fn play_resumes_a_running_title_as_its_poster_does() {
        for (h, g, word, launches) in title_states() {
            let launch = launches.then_some("steam:367520");
            let mut s = CardMenu::on(
                Subject::Game {
                    host: h,
                    game: Box::new(g),
                    cover: None,
                },
                Mode::Details,
            );
            assert_eq!(label(&s, Action::Play), word);
            let mut fx = Outbox::default();
            run_action(&mut s, Action::Play, &mut fx);
            let intent = fx.connect.expect("a connect");
            assert_eq!(intent.launch.as_deref(), launch);
            assert!(matches!(fx.nav, Some(Nav::Pop)));
        }
    }

    /// A preset picked for a title connects as Play does: the preset is the stream's.
    #[test]
    fn a_preset_resumes_a_running_title_as_play_does() {
        for (h, g, word, launches) in title_states() {
            let launch = launches.then_some("steam:367520");
            let name = if launches { "Hollow Knight" } else { "Desk" };
            let mut s = CardMenu::on(
                Subject::Game {
                    host: h,
                    game: Box::new(g),
                    cover: None,
                },
                Mode::ConnectWith,
            );
            let title = match word {
                "Stream" => "Connect to Desk with".to_string(),
                _ => format!("{word} Hollow Knight with"),
            };
            assert_eq!(s.title(), title);
            let mut fx = Outbox::default();
            run_action(&mut s, Action::Preset(None), &mut fx);
            let intent = fx.connect.expect("a connect");
            assert_eq!(intent.launch.as_deref(), launch);
            assert_eq!(intent.title, name);
        }
    }

    /// Resume leads a host card's menu while this device's game runs there, launches it by id
    /// and keeps a pinned card's preset. Another device's game offers none.
    #[test]
    fn a_host_cards_resume_launches_this_devices_game() {
        let up = |h: HostRow| HostRow {
            running: "Hades".into(),
            resume: Some(pf_client_core::library::ResumeGame {
                id: "steam:1145360".into(),
                title: "Hades".into(),
            }),
            ..h
        };
        for (h, preset) in [(host(), None), (pinned(), Some("prof-1"))] {
            let mut s = CardMenu::for_host(&up(h));
            assert_eq!(rows(&s)[0], Action::Resume);
            assert_eq!(label(&s, Action::Resume), "Resume Hades");
            let mut fx = Outbox::default();
            run_action(&mut s, Action::Resume, &mut fx);
            let intent = fx.connect.expect("a connect");
            assert_eq!(intent.launch.as_deref(), Some("steam:1145360"));
            assert_eq!(intent.preset.as_deref(), preset);
            assert!(matches!(fx.nav, Some(Nav::Pop)));
        }
        let asleep = HostRow {
            online: false,
            ..up(host())
        };
        let other = HostRow {
            resume: None,
            ..up(host())
        };
        for h in [asleep, other] {
            assert!(!rows(&CardMenu::for_host(&h)).contains(&Action::Resume));
        }
    }

    #[test]
    fn copy_link_always_closes_the_menu_and_says_what_happened() {
        for mut s in [
            CardMenu::for_host(&host()),
            CardMenu::for_game(&host(), &game(), None),
        ] {
            let mut fx = Outbox::default();
            run_action(&mut s, Action::CopyLink, &mut fx);
            assert!(matches!(fx.nav, Some(Nav::Pop)));
            assert!(fx.toast.is_some());
        }
    }

    /// Favorites are this device's, per host, in the settings document; the label follows.
    #[test]
    fn favorite_marks_the_title_on_this_host() {
        let mut s = CardMenu::on(
            CardMenu::for_game(&host(), &game(), None).subject,
            Mode::Details,
        );
        let before = label(&s, Action::Favorite);
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Favorite, &mut fx);
        let marked = crate::library::favorites(&crate::store::file_store().load(), "aa")
            .contains(&"steam:367520".to_string());
        assert_ne!(label(&s, Action::Favorite), before, "the label flips");
        assert!(fx.nav.is_none(), "the card stays up to show it");
        run_action(&mut s, Action::Favorite, &mut fx);
        let again = crate::library::favorites(&crate::store::file_store().load(), "aa")
            .contains(&"steam:367520".to_string());
        assert_ne!(marked, again, "a second press undoes the first");
    }

    /// Hide for the shelf's profile follows Favorite only where the profile's row says this
    /// device is its person, and pressing it asks the host, then closes the menu.
    #[test]
    fn hide_is_offered_only_where_the_box_lets_this_device() {
        use crate::model::ProfilesAnswer;
        use pf_client_core::profiles::{ListedProfile, ProfilePick};
        fake_home();
        let book = |person| {
            let kid = ListedProfile {
                id: "kid".into(),
                display_name: "Kid".into(),
                person,
                ..Default::default()
            };
            let mut book = ProfileBook::new(true);
            book.learn("aa", &ProfilesAnswer::Listed(vec![kid]));
            book
        };
        let picked = HostRow {
            profile: Some(ProfilePick {
                id: "kid".into(),
                display_name: "Kid".into(),
                remember: true,
                ..Default::default()
            }),
            ..host()
        };
        let offered = |host: &HostRow, game: &LibraryGame, book: &ProfileBook, d: &Device| {
            let menu = CardMenu::for_game(host, game, None);
            menu.actions(crate::store::file_store(), book, d)
                .contains(&Action::Hide)
        };
        let (yes, device) = (book(true), Device::test());
        let rows = rows_on(&CardMenu::for_game(&picked, &game(), None), &device);
        assert!(!rows.contains(&Action::Hide), "no book, no row");
        let rows = CardMenu::for_game(&picked, &game(), None).actions(
            crate::store::file_store(),
            &yes,
            &device,
        );
        assert_eq!(
            rows[..3],
            [Action::PlayWith, Action::Favorite, Action::Hide]
        );
        assert!(
            !offered(&picked, &game(), &book(false), &device),
            "not its person"
        );
        assert!(!offered(&host(), &game(), &yes, &device), "no saved pick");
        let shell = Device {
            hides: false,
            ..Device::test()
        };
        assert!(
            !offered(&picked, &game(), &yes, &shell),
            "an embedder without the call"
        );
        let desk = LibraryGame {
            id: crate::library::DESKTOP_ID.into(),
            ..game()
        };
        assert!(
            !offered(&picked, &desk, &yes, &device),
            "the desktop tile is the host"
        );

        let mut settings = crate::store::file_store().load();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            profiles: &yes,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = CardMenu::for_game(&picked, &game(), None);
        assert_eq!(s.label(Action::Hide, &ctx), "Hide for Kid");
        let mut fx = Outbox::default();
        s.run(Action::Hide, &mut ctx, &mut fx);
        assert!(matches!(fx.nav, Some(Nav::Pop)));
        match fx.cmds.as_slice() {
            [ConsoleCmd::SetHidden {
                profile,
                name,
                app_id,
                hidden: true,
                ..
            }] => assert_eq!(
                (profile.as_str(), name.as_str(), app_id.as_str()),
                ("kid", "Kid", "steam:367520")
            ),
            other => panic!("one SetHidden, got {other:?}"),
        }
    }

    /// The label reads back the explicit pointer; pressing the row again clears it.
    #[test]
    fn make_default_sets_then_clears_the_pointer() {
        let saved = HostRow {
            id: Some("rec-1".into()),
            ..host()
        };
        let mut s = details(&saved);
        assert_eq!(label(&s, Action::MakeDefault), "Default host: Off");
        let mut fx = Outbox::default();
        run_action(&mut s, Action::MakeDefault, &mut fx);
        assert_eq!(
            crate::store::file_store().load().default_host.as_deref(),
            Some("rec-1")
        );
        assert_eq!(label(&s, Action::MakeDefault), "Default host: On");
        let mut fx = Outbox::default();
        run_action(&mut s, Action::MakeDefault, &mut fx);
        assert_eq!(crate::store::file_store().load().default_host, None);
    }

    /// A TV has no clipboard: Copy link leaves every menu, and nothing else does.
    #[test]
    fn a_tv_offers_no_copy_link() {
        let menu = CardMenu::for_host(&host());
        let desk = rows(&menu);
        let tv = rows_on(
            &menu,
            &Device {
                tv: true,
                ..Device::test()
            },
        );
        assert!(desk.contains(&Action::CopyLink));
        assert!(!tv.contains(&Action::CopyLink));
        assert_eq!(desk.len(), tv.len() + 1);
    }

    /// Shared clipboard is offered where a session shares one: not on a TV, but Android TV's do.
    #[test]
    fn a_tv_offers_shared_clipboard_only_on_android() {
        let offers = |tv, platform| {
            let on = Device {
                tv,
                platform,
                ..Device::test()
            };
            (0..details(&host()).sections(crate::store::file_store()).len())
                .flat_map(|tab| {
                    let menu = CardMenu {
                        tab,
                        ..details(&host())
                    };
                    rows_on(&menu, &on)
                })
                .any(|a| a == Action::Clipboard)
        };
        assert!(offers(false, Platform::Desktop));
        assert!(offers(false, Platform::Android));
        assert!(offers(true, Platform::Android));
        assert!(!offers(true, Platform::WebOS));
        assert!(!offers(true, Platform::Apple));
        assert!(!offers(true, Platform::Ps5));
        assert!(!offers(true, Platform::Switch));
    }

    /// Each platform's answer at the menu's gates, a column per platform in
    /// [`Platform::ALL`]'s order.
    #[test]
    fn each_platform_answers_at_the_menus_gates() {
        let game_card = || {
            CardMenu::on(
                CardMenu::for_game(&host(), &game(), None).subject,
                Mode::Details,
            )
        };
        let offers = |a: Action, tv: bool| {
            let cells: Vec<&str> = Platform::ALL
                .into_iter()
                .map(|platform| {
                    let device = Device {
                        tv,
                        platform,
                        ..Device::test()
                    };
                    let tabs = details(&host()).sections(crate::store::file_store()).len();
                    let mut all: Vec<Action> = (0..tabs)
                        .flat_map(|tab| {
                            let menu = CardMenu {
                                tab,
                                ..details(&host())
                            };
                            rows_on(&menu, &device)
                        })
                        .collect();
                    all.extend(rows_on(&game_card(), &device));
                    if all.contains(&a) {
                        "yes"
                    } else {
                        "no"
                    }
                })
                .collect();
            cells.join(" ")
        };
        let check = Platform::ALL.map(|platform| {
            fake_home();
            let device = Device {
                platform,
                ..Device::test()
            };
            let mut settings = crate::store::file_store().load();
            let library = crate::library::LibraryShared::default();
            let ctx = Ctx {
                device: &device,
                ..Ctx::test(&mut settings, &library)
            };
            let label = details(&host()).label(Action::SpeedTest, &ctx);
            if label == pf_l10n::console::console_card_check_network() {
                "check"
            } else {
                "speed"
            }
        });
        let got = [
            format!("clipboard: {}", offers(Action::Clipboard, false)),
            format!("clipboard on a TV: {}", offers(Action::Clipboard, true)),
            format!("keep address: {}", offers(Action::KeepAddress, false)),
            format!(
                "keep address on a TV: {}",
                offers(Action::KeepAddress, true)
            ),
            format!("home screen: {}", offers(Action::HomeScreen, false)),
            format!("home screen on a TV: {}", offers(Action::HomeScreen, true)),
            format!("network check: {}", check.join(" ")),
        ];
        let want = [
            "clipboard: yes yes yes yes yes yes yes yes yes",
            "clipboard on a TV: no yes no no no no no no no",
            "keep address: yes yes no no yes no no no no",
            "keep address on a TV: yes yes no no yes no no no no",
            "home screen: no yes no no no no no no no",
            "home screen on a TV: no no no no no no no no no",
            "network check: check speed speed speed speed speed speed speed speed",
        ];
        assert_eq!(got.join("\n"), want.join("\n"));
    }

    /// An Android handheld's title card offers a home-screen shortcut and a launcher file; a
    /// TV, the desktop and the four-row poster menu do not. Each hands the OS the title's link.
    #[test]
    fn android_hands_a_titles_link_to_the_home_screen_or_a_launcher_file() {
        use pf_client_core::trust::{KnownHost, KnownHosts, Settings};
        let out = [Action::HomeScreen, Action::LauncherFile];
        let card = |g: &LibraryGame| {
            CardMenu::on(CardMenu::for_game(&host(), g, None).subject, Mode::Details)
        };
        let phone = Device {
            platform: Platform::Android,
            ..Device::test()
        };
        let tv = Device {
            tv: true,
            ..phone.clone()
        };
        let offers = |s: &CardMenu, d: &Device| rows_on(s, d).iter().any(|a| out.contains(a));
        assert!(out
            .iter()
            .all(|a| rows_on(&card(&game()), &phone).contains(a)));
        assert!(!offers(&card(&game()), &tv));
        assert!(!offers(&card(&game()), &Device::test()));
        assert!(!offers(&CardMenu::for_game(&host(), &game(), None), &phone));

        let store = std::sync::Arc::new(crate::store::SnapshotStore::new(
            Settings::default(),
            Vec::new(),
        ));
        store.set_known_hosts(KnownHosts {
            hosts: vec![KnownHost {
                name: "Desk".into(),
                addr: "10.0.0.5".into(),
                port: 9777,
                fp_hex: "aa".into(),
                paired: true,
                ..Default::default()
            }],
        });
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            store: store.as_ref(),
            device: &phone,
            ..Ctx::test(&mut settings, &library)
        };
        let mut fx = Outbox::default();
        card(&game()).run(Action::HomeScreen, &mut ctx, &mut fx);
        match fx.action {
            Some(OverlayAction::PinShortcut { url, title }) => {
                assert!(url.starts_with("punktfunk://connect/") && url.contains("367520"));
                assert_eq!(title, "Hollow Knight");
            }
            other => panic!("expected a shortcut, got {other:?}"),
        }
        assert!(fx.toast.is_none() && matches!(fx.nav, Some(Nav::Pop)));

        let desktop = LibraryGame {
            id: crate::library::DESKTOP_ID.into(),
            title: "Desktop".into(),
            ..game()
        };
        let mut fx = Outbox::default();
        card(&desktop).run(Action::LauncherFile, &mut ctx, &mut fx);
        assert!(
            matches!(&fx.action, Some(OverlayAction::SaveLauncherFile { url, title })
                if title == "Desk" && !url.contains("launch=")),
            "the desktop's file is its host's link, named after it: {:?}",
            fx.action
        );
    }

    /// An Android handheld's host details offer a launcher file for every title, on the
    /// Connection tab; a TV and the desktop do not. The row hands the OS the host's link.
    #[test]
    fn android_saves_a_launcher_file_for_every_title_of_a_host() {
        use pf_client_core::trust::{KnownHost, KnownHosts, Settings};
        let phone = Device {
            platform: Platform::Android,
            ..Device::test()
        };
        let tv = Device {
            tv: true,
            ..phone.clone()
        };
        let sections = details(&host()).sections(crate::store::file_store());
        let tab = sections
            .iter()
            .position(|s| *s == Section::Connection)
            .unwrap();
        let connection = CardMenu {
            tab,
            ..details(&host())
        };
        assert!(rows_on(&connection, &phone).contains(&Action::LauncherFiles));
        assert!(!rows_on(&connection, &tv).contains(&Action::LauncherFiles));
        assert!(!rows_on(&connection, &Device::test()).contains(&Action::LauncherFiles));

        let store = std::sync::Arc::new(crate::store::SnapshotStore::new(
            Settings::default(),
            Vec::new(),
        ));
        store.set_known_hosts(KnownHosts {
            hosts: vec![KnownHost {
                name: "Desk".into(),
                addr: "10.0.0.5".into(),
                port: 9777,
                fp_hex: "aa".into(),
                paired: true,
                ..Default::default()
            }],
        });
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            store: store.as_ref(),
            device: &phone,
            ..Ctx::test(&mut settings, &library)
        };
        let mut fx = Outbox::default();
        CardMenu {
            tab,
            ..details(&host())
        }
        .run(Action::LauncherFiles, &mut ctx, &mut fx);
        assert!(
            matches!(&fx.action, Some(OverlayAction::SaveLauncherFiles { url })
                if url.starts_with("punktfunk://connect/") && !url.contains("launch=")),
            "the folder takes the host's link: {:?}",
            fx.action
        );
        assert!(fx.toast.is_none() && matches!(fx.nav, Some(Nav::Pop)));
    }

    /// The Screen tab sits between Presets and Connection. An older host's rows come in its
    /// order; the pick carries the check; a taken or switched-off head is greyed and says why.
    #[test]
    fn the_screen_tab_lists_the_hosts_screens_and_marks_the_pick() {
        let sections = details(&screened(false)).sections(crate::store::file_store());
        let at = |want| sections.iter().position(|s| *s == want).unwrap();
        assert_eq!(at(Section::Screen), at(Section::Presets) + 1);
        assert_eq!(at(Section::Connection), at(Section::Screen) + 1);

        let (s, rows) = screen_tab(&screened(false));
        assert_eq!(
            rows,
            (0..4).map(Action::Screen).collect::<Vec<_>>(),
            "one row per screen, in order"
        );
        let names: Vec<String> = rows.iter().map(|a| label(&s, *a)).collect();
        assert_eq!(
            names,
            ["Own screen", "LG TV", "DELL U2723QE", "Samsung Odyssey"]
        );
        let icons: Vec<&str> = rows.iter().map(|a| s.icon(*a)).collect();
        assert_eq!(icons, ["monitor", "check", "monitor", "monitor"]);
        let enabled: Vec<bool> = rows.iter().map(|a| s.enabled(*a)).collect();
        assert_eq!(enabled, [true, true, false, false]);

        for (i, why) in [(2, "Streamed by Ben's Apple TV"), (3, "Off")] {
            let mut s = screen_tab(&screened(false)).0;
            let mut fx = Outbox::default();
            run_action(&mut s, Action::Screen(i), &mut fx);
            assert!(fx.cmds.is_empty(), "no write the host would not open");
            assert_eq!(fx.toast.as_deref(), Some(why));
        }

        let mut follows = screened(false);
        follows.screens.as_mut().unwrap().yours = None;
        let (s, _) = screen_tab(&follows);
        assert_eq!(
            s.icon(Action::Screen(0)),
            "check",
            "no row of its own: the host's default"
        );
        assert_eq!(s.icon(Action::Screen(1)), "monitor");
    }

    /// A host with roles reads as one pick: the roles with their hints, then the monitors
    /// under one heading. Its own-screen row is the roles'.
    #[test]
    fn a_role_host_lists_the_roles_then_the_monitors() {
        let (s, rows) = screen_tab(&roled(true));
        assert_eq!(rows, (0..6).map(Action::Screen).collect::<Vec<_>>());
        let names: Vec<String> = rows.iter().map(|a| label(&s, *a)).collect();
        assert_eq!(
            names,
            [
                "Only screen",
                "Main screen",
                "Second screen",
                "LG TV",
                "DELL U2723QE",
                "Samsung Odyssey"
            ]
        );
        let icons: Vec<&str> = rows.iter().map(|a| s.icon(*a)).collect();
        assert_eq!(
            icons,
            ["monitor", "monitor", "check", "monitor", "monitor", "monitor"]
        );
        let specs: Vec<RowSpec> = with_ctx(|ctx| rows.iter().map(|a| s.row(*a, ctx)).collect());
        let headers: Vec<Option<&str>> = specs.iter().map(|r| r.header).collect();
        assert_eq!(
            headers,
            [None, None, None, Some("Show a monitor"), None, None]
        );
        assert_eq!(
            specs[0].note.as_deref(),
            Some("The host's monitors turn off while you stream.")
        );
        let tv = "HDMI-A-1 \u{b7} 3840x2160@60";
        assert_eq!(specs[3].value.as_deref(), Some(tv));
        assert_eq!(specs[4].note.as_deref(), Some("Streamed by Ben's Apple TV"));
    }

    /// A pick is one write of this device's row, and the menu closes on it. A role writes its
    /// topology beside the own screen; the checked row writes nothing.
    #[test]
    fn picking_a_screen_writes_it_once() {
        let mut follows = screened(false);
        follows.screens.as_mut().unwrap().yours = None;
        let own = DisplayTarget::Own;
        let tv = DisplayTarget::Monitor("HDMI-A-1".into());
        for (h, i, screen, topology, name, toast) in [
            (&follows, 1, tv, None, "LG TV", "Streams LG TV"),
            (
                &screened(false),
                0,
                own.clone(),
                None,
                "Own screen",
                "Own screen",
            ),
            (
                &roled(true),
                0,
                own,
                Some("exclusive"),
                "Only screen",
                "Only screen",
            ),
        ] {
            let mut s = screen_tab(h).0;
            let mut fx = Outbox::default();
            run_action(&mut s, Action::Screen(i), &mut fx);
            assert_eq!(
                fx.cmds,
                vec![ConsoleCmd::SetScreen {
                    addr: "10.0.0.5".into(),
                    mgmt: 9778,
                    fp_hex: "aa".into(),
                    screen,
                    topology: topology.map(String::from),
                    label: name.into(),
                    profile: None,
                }]
            );
            assert_eq!(fx.toast.as_deref(), Some(toast));
            assert!(matches!(fx.nav, Some(Nav::Pop)));
        }
        for (h, checked) in [(&follows, 0), (&roled(true), 2)] {
            let mut s = screen_tab(h).0;
            let mut fx = Outbox::default();
            run_action(&mut s, Action::Screen(checked), &mut fx);
            assert!(fx.cmds.is_empty() && fx.toast.is_none() && fx.nav.is_none());
        }
    }

    /// A locked host, or one that keeps the choice, shows the pick greyed and why under it;
    /// nothing in the tab writes.
    #[test]
    fn a_host_that_decides_shows_its_pick_and_why() {
        for (h, pick, why) in [
            (
                screened(true),
                "LG TV",
                "The host's settings file sets which screen is streamed.",
            ),
            (
                roled(false),
                "Second screen",
                "Only the host's owner can change the screen for this device.",
            ),
        ] {
            let (mut s, rows) = screen_tab(&h);
            assert_eq!(rows, vec![Action::Screen(0), Action::ScreenNote]);
            assert_eq!(label(&s, Action::Screen(0)), pick);
            assert_eq!(s.icon(Action::Screen(0)), "check");
            assert_eq!(label(&s, Action::ScreenNote), why);
            assert!(!s.enabled(Action::Screen(0)) && !s.enabled(Action::ScreenNote));
            for a in rows {
                let mut fx = Outbox::default();
                run_action(&mut s, a, &mut fx);
                assert!(fx.cmds.is_empty());
                assert_eq!(fx.toast.as_deref(), Some(why));
            }
        }
    }

    /// Under a default preset that pins the screen, the tab shows the preset's pick greyed with
    /// whose it is, and the card's line names it. One the host can't give leaves the card's rows.
    #[test]
    fn a_preset_that_pins_the_screen_decides_the_tab() {
        let bound = |host_screen: &str| HostRow {
            bound_preset: Some(PresetChip {
                id: "couch".into(),
                name: "Couch".into(),
                accent: None,
                bitrate_kbps: None,
                host_screen: Some(host_screen.into()),
            }),
            ..roled(true)
        };
        let (mut s, rows) = screen_tab(&bound("main"));
        assert_eq!(rows, vec![Action::Screen(0), Action::ScreenNote]);
        assert_eq!(label(&s, Action::Screen(0)), "Main screen");
        assert_eq!(s.icon(Action::Screen(0)), "check");
        assert_eq!(label(&s, Action::ScreenNote), "Set by the preset Couch");
        assert!(!s.enabled(Action::Screen(0)));
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Screen(0), &mut fx);
        assert!(fx.cmds.is_empty(), "the card's own pick stays as it is");
        assert_eq!(fx.toast.as_deref(), Some("Set by the preset Couch"));
        let h = bound("main");
        assert_eq!(
            h.screens
                .as_ref()
                .unwrap()
                .card_line_under(h.screen_preset()),
            Some("Main screen".into())
        );

        let (_, taken) = screen_tab(&bound("monitor:DP-1"));
        assert_eq!(
            taken,
            screen_tab(&roled(true)).1,
            "a taken monitor is no wish now"
        );
    }

    /// No answer from the host, or no pairing to ask with, is no Screen tab.
    #[test]
    fn no_screens_no_screen_tab() {
        let has_tab = |h: &HostRow| {
            details(h)
                .sections(crate::store::file_store())
                .contains(&Section::Screen)
        };
        assert!(!has_tab(&host()));
        assert!(!has_tab(&HostRow {
            paired: false,
            ..screened(false)
        }));
    }

    /// A paired host's Pairing tab offers Unpair beside Pair again; it arms, then sends one
    /// UnpairHost. An unpaired host has nothing to forget.
    #[test]
    fn unpair_arms_then_forgets_the_identity() {
        let pairing = |h: &HostRow| -> Vec<Action> {
            let d = details(h);
            let sections = d.sections(crate::store::file_store());
            let tab = sections.iter().position(|s| *s == Section::Pairing);
            rows(&CardMenu {
                tab: tab.expect("a Pairing tab"),
                ..d
            })
        };
        assert_eq!(pairing(&host()), vec![Action::Pair, Action::Unpair]);
        let unpaired = HostRow {
            paired: false,
            ..host()
        };
        assert_eq!(pairing(&unpaired), vec![Action::Pair]);

        let mut s = details(&host());
        let mut fx = Outbox::default();
        run_action(&mut s, Action::Unpair, &mut fx);
        assert!(fx.cmds.is_empty(), "the first press only arms");
        assert_eq!(label(&s, Action::Unpair), "Unpair \u{2014} press again");
        run_action(&mut s, Action::Unpair, &mut fx);
        assert_eq!(fx.cmds, vec![ConsoleCmd::UnpairHost { key: "aa".into() }]);
    }

    impl CardMenu {
        /// The focused row opens the host's details. For tests in another module.
        pub(crate) fn on_details_for_test(&self, ctx: &Ctx) -> bool {
            let actions = self.actions(ctx.store, ctx.profiles, ctx.device);
            actions.get(self.list.cursor) == Some(&Action::Details)
        }

        /// The title's details, as its menu's Title details row opens them.
        pub(crate) fn title_details_for_test(
            host: &HostRow,
            game: &LibraryGame,
            cover: Option<Image>,
        ) -> CardMenu {
            let menu = CardMenu::for_game(host, game, cover);
            CardMenu::on(menu.subject, Mode::Details)
        }
    }
}
