//! The WinUI 3 (windows-reactor) application shell.
//!
//! One root component, [`Shell`], holds the shell's state, and everything that changes it
//! arrives as a [`Msg`]: event handlers and worker threads (discovery, the spawned session's
//! reader, the probes) post through an [`AsyncSetState`], a typed handle on the root's queue.
//! Screens are functions of that state; the six with state of their own (hosts, a host's page,
//! pairing, the speed test, the ring editor and the shortcuts editor) are child components fed
//! by props. Each screen lives in its own submodule:
//!
//! * [`home`] — the navigation pane and its two destinations, Hosts and Library
//! * [`hosts`] — the saved and discovered hosts as cards · [`host_page`] — one host's page
//! * [`library`] — a host's games
//! * [`connect`] — the trust gate and session lifecycle glue (connect / request-access flows)
//! * [`pair`] — the SPAKE2 PIN pairing ceremony
//! * [`speed`] — the per-host network speed test (probe burst over the real data plane)
//! * [`settings`] — persisted preferences · [`licenses`] — the license notices screen ·
//!   [`help`] — the in-stream keyboard-shortcuts reference (reached from the pane's footer)
//! * [`stream`] — the stream status card (the stream itself runs in the spawned session window)
//! * [`style`] — the shared look (cards, pills, monograms), following the WinUI gallery: Mica
//!   backdrop, a centred max-width column, theme brushes

mod connect;
mod help;
/// The navigation pane and the destination it points at.
mod home;
/// One saved host's page: how to reach it, what it streams, its pairing and its power.
mod host_page;
mod hosts;
mod launcher_icons;
mod library;
mod licenses;
/// The shell's Lucide icon set — the console's own marks, drawn for WinUI.
mod lucide;
mod os_icons;
mod pair;
mod picture;
mod profiles;
/// The quick-action ring's editor — the ring itself, a section of the settings page.
mod quick_actions;
/// The shell's decisions as plain functions, table-tested without a window.
mod rules;
mod settings;
/// The in-stream shortcuts' editor, a section of the settings page beside Quick actions.
mod shortcuts;
mod speed;
mod stream;
mod style;
/// The password prompt for a profile on a person's own account, and Windows Hello beside it.
mod unlock;
mod update;

use crate::trust::{KnownHosts, Presence, Settings};
use hosts::HostRef;
use pf_client_core::collate::{GroupBy, SortKey};
use pf_client_core::discovery::{self, Adverts};
use pf_client_core::gamepad::GamepadService;
use pf_client_core::library::AgeRating;
use pf_client_core::orchestrate::{self, Connect, ConnectRequest, HostTarget, LinkStep, Opens};
use pf_client_core::presets::PresetsFile;
use pf_client_core::settings::GamepadUi;
use pf_client_core::start;
use pf_fluent::motion::Tween;
use pf_fluent::Palette;
use pf_l10n::{client, common, desktop};
use rules::LinkGate;
use speed::{SpeedProps, SpeedState};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows_reactor::*;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Screen {
    /// The navigation pane and what it points at ([`Dest`]). Every flow ends back here.
    Home,
    Connecting,
    /// The no-PIN "request access" wait: an identified connect is in flight, parked by the host
    /// until the operator approves this device in its console. Cancelable. `code` is the one
    /// that operator sees, empty until the host reports it.
    RequestAccess {
        code: String,
    },
    /// Wake-on-LAN "wait until up": a magic packet was sent to an offline saved host and we're
    /// polling mDNS for it to reappear (re-sending periodically) before dialing. Cancelable.
    Waking,
    /// The wake ran out of budget: Retry replays it for the same target, Cancel goes home.
    WakeParked,
    /// A join did not get in, and `msg` says why. `again` offers the same join once more.
    NotJoined {
        msg: String,
        again: bool,
    },
    Stream,
    Settings,
    /// Open-source / third-party license notices (reached from Settings).
    Licenses,
    /// In-stream keyboard-shortcuts reference + capture help (reached from the navigation
    /// pane's Keyboard shortcuts item).
    Help,
    Pair,
    /// First connect to a host that takes new devices: its fingerprint, to trust or decline.
    Trust,
    /// Per-host network speed test (probe burst + recommended bitrate).
    SpeedTest,
}

/// Where Home points: the pane's destinations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dest {
    Hosts,
    /// A paired host's games.
    Library,
}

/// Finish a store write from a page: bump `rev`, so the page redraws from the files it reads
/// while drawing, and put a failure on the status line. `Some` holds what the edit returned.
pub(crate) fn saved<R, E: std::fmt::Display>(
    r: std::result::Result<R, E>,
    set_status: &AsyncSetState<String>,
    rev: Option<(u64, &AsyncSetState<u64>)>,
) -> Option<R> {
    if let Some((rev, set_rev)) = rev {
        set_rev.call(rev + 1);
    }
    r.map_err(|e| set_status.call(desktop::desktop_save_failed(format!("{e:#}"))))
        .ok()
}

/// Cross-thread shell state driven off the UI thread: the current target, the live spawned
/// session child (Disconnect/Cancel kill it) and its latest stats line, plus the connect-flow
/// cancel flag and the discovery/library/speed-test generation guards.
#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) target: Mutex<ConnectRequest>,
    /// The connect a page holds while the player decides: the Trust page's, the Pair page's
    /// when its pairing goes on into a connect, and the parked wake's.
    pub(crate) connect: Mutex<Option<Connect>>,
    /// The Pair page offers a request for access beside the PIN, as its opener said.
    pub(crate) pair_request: AtomicBool,
    /// Why a request for access came to the Pair page instead: the host's words, over the PIN.
    pub(crate) pair_said: Mutex<Option<String>>,
    /// Forces the app's single LAN browse to re-query — the hosts page's Scan again. Installed by
    /// `browse_hosts`; `None` until then (and if the browse never started, in which case Scan
    /// again is simply inert rather than a second, competing browse).
    pub(crate) rescan: Mutex<Option<discovery::Rescan>>,
    /// The live session child (spawn mode) — the status page's Disconnect ends it, and the
    /// request-access Cancel kills it. A FRESH handle is installed per spawn, so a stale
    /// handle never kills a newer session.
    pub(crate) session: Mutex<pf_client_core::orchestrate::CancelHandle>,
    /// Posts what the session child last reported to the session status page. Installed by root
    /// ([`Shared::show_stats`], [`Shared::show_muted`]).
    pub(crate) set_hud: Mutex<Option<AsyncSetState<stream::HudSample>>>,
    /// The link the console was asked to leave for.
    pub(crate) link_held: Mutex<orchestrate::HeldLink>,
    /// Cancel flag for the in-flight "request access" connect. A FRESH flag is installed per
    /// request: the waiting screen's Cancel button reads it back from here and sets it, and that
    /// request's event loop (which captured the same `Arc` at spawn) then tears down silently when
    /// the parked connect finally resolves. `None` outside a request-access flow.
    pub(crate) cancel: Mutex<Option<Arc<AtomicBool>>>,
    /// Speed-test run generation, bumped by the hosts page when it starts a run. A probe worker
    /// only publishes its outcome while its generation is still current, so a test abandoned
    /// mid-run can't overwrite a newer run's result when it finally resolves.
    pub(crate) speed_gen: std::sync::atomic::AtomicU64,
    /// Whether the live session child is a `--browse` console-UI run (vs a stream) — the
    /// session status page words itself accordingly. Set by each spawn.
    pub(crate) browse: std::sync::atomic::AtomicBool,
    /// Library-fetch generation (the speed test's guard pattern): bumped per fetch so a
    /// superseded worker (re-open, Retry, another host) stops publishing.
    pub(crate) library_gen: std::sync::atomic::AtomicU64,
    /// PIN-pairing generation (the same guard): bumped per attempt and by Cancel, so a
    /// ceremony the user left still saves its pin but neither connects nor navigates.
    pub(crate) pair_gen: std::sync::atomic::AtomicU64,
    /// Opens the profile picker over whatever screen is up. Installed by root; a connect's worker
    /// thread raises the picker through it ([`profiles::then_connect`]).
    pub(crate) set_picker: Mutex<Option<AsyncSetState<Option<profiles::PickerAsk>>>>,
    /// Opens the wait for a profile's seat the same way ([`profiles::seat_then`]).
    pub(crate) set_seat: Mutex<Option<AsyncSetState<Option<profiles::SeatWait>>>>,
    /// Asks "Play on this device instead?" the same way ([`profiles::seat_then`]).
    pub(crate) set_take_over: Mutex<Option<AsyncSetState<Option<profiles::TakeOverAsk>>>>,
    /// Opens the password prompt the same way ([`unlock::before_dial`]).
    pub(crate) set_unlock: Mutex<Option<AsyncSetState<Option<unlock::UnlockAsk>>>>,
    /// Re-renders the settings page when a device probe lands ([`settings::probe_devices`]).
    pub(crate) set_devices: Mutex<Option<AsyncSetState<()>>>,
    pub(crate) pictures: Mutex<profiles::Pictures>,
    /// The live adverts, for the probe sweep: it asks their pins at loopback whether one is this
    /// device's own host, and teaches each saved host its advert. Written by `browse_hosts`.
    pub(crate) adverts: Mutex<Adverts>,
}

pub struct AppCtx {
    pub(crate) identity: (String, String),
    /// The settings snapshot the UI renders from. Loaded once at startup, and RE-BASED on
    /// the file when the settings page is (re)entered (`settings::refresh_snapshot`) and
    /// inside every `commit` — this process is not the file's only writer (session resize,
    /// console UI, CLI), so a plain process-lifetime snapshot goes stale on screen.
    pub(crate) settings: Mutex<Settings>,
    pub(crate) gamepad: GamepadService,
    pub(crate) shared: Arc<Shared>,
    /// The settings page's GPU and audio-endpoint lists, re-probed with the snapshot above.
    pub(crate) probes: Mutex<settings::DeviceProbes>,
}

/// A typed handle on the shell's message queue: `call` posts the value as its [`Msg`], from the
/// UI thread or any worker. Cloning is cheap and holds no value.
pub(crate) struct AsyncSetState<T> {
    queue: ComponentCompletion<Msg>,
    wrap: fn(T) -> Msg,
}

impl<T> Clone for AsyncSetState<T> {
    fn clone(&self) -> Self {
        Self {
            queue: self.queue.clone(),
            wrap: self.wrap,
        }
    }
}

impl<T> AsyncSetState<T> {
    pub(crate) fn call(&self, value: T) {
        // `false` once the window is gone, when there is nothing left to update.
        let _ = self.queue.clone().complete((self.wrap)(value));
    }
}

/// Stable app services handed to the pages as props: the app, the theme's colours, and the
/// setters a page navigates and reports through. Equal by `ctx` identity and palette, so a page
/// whose props are just `Svc` redraws on a theme change and on nothing else.
#[derive(Clone)]
pub(crate) struct Svc {
    pub(crate) ctx: Arc<AppCtx>,
    pub(crate) pal: Palette,
    pub(crate) set_screen: AsyncSetState<Screen>,
    pub(crate) set_status: AsyncSetState<String>,
    /// The status line for what isn't a failure. Pages reach it through [`Svc::note`] and
    /// [`Svc::report`].
    set_note: AsyncSetState<(String, InfoBarSeverity)>,
    /// The hosts page resets the speed test to `Running` before navigating; the probe worker
    /// completes it.
    pub(crate) set_speed: AsyncSetState<SpeedState>,
    /// Home's destination.
    pub(crate) set_dest: AsyncSetState<Dest>,
    /// The host whose page is up; `None` is the host list.
    pub(crate) set_host_page: AsyncSetState<Option<HostRef>>,
    /// Bumped when a store write changes what the host pages show.
    pub(crate) bump_hosts: AsyncSetState<()>,
    /// Shows the Library on the shelf with this key ([`library::shelf_key`]).
    pub(crate) open_shelf: AsyncSetState<String>,
}

impl Svc {
    /// Progress or a plain remark on the status line.
    pub(crate) fn note(&self, msg: String) {
        self.set_note.call((msg, InfoBarSeverity::Informational));
    }

    /// A finished action's sentence on the status line, styled by how it ended.
    pub(crate) fn report(&self, outcome: Result<String, String>) {
        match outcome {
            Ok(msg) => self.set_note.call((msg, InfoBarSeverity::Success)),
            Err(msg) => self.set_status.call(msg),
        }
    }
}

impl PartialEq for Svc {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.ctx, &other.ctx) && self.pal == other.pal
    }
}

/// The shell's input: the app, equal by identity.
#[derive(Clone)]
pub(crate) struct ShellInput(Arc<AppCtx>);

impl PartialEq for ShellInput {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Everything that changes the shell: one variant per piece of state, the tweens' frames, and
/// the window's own reports.
pub(crate) enum Msg {
    Screen(Screen),
    /// A failure, kept until the next status write. Empty clears the line.
    Status(String),
    /// A status line that reports no failure, cleared after [`NOTE_LIFE`].
    Note((String, InfoBarSeverity)),
    Hosts(Adverts),
    Probed(Presence),
    Hud(Box<stream::HudSample>),
    Speed(SpeedState),
    Library(library::LibraryState),
    EndGame(library::EndGameUi),
    Hide(library::HideEdit),
    LibrarySort(SortKey),
    LibraryGroup(Option<GroupBy>),
    LibraryAge(Option<AgeRating>),
    LibrarySearch(String),
    /// A pick among the shelf chips.
    Shelf(String),
    /// Show the Library on this shelf, from anywhere.
    OpenShelf(String),
    /// Ask the shelf's host again.
    Reload,
    /// A settings write changed what the Library shows: favorites, sections.
    LibraryBump,
    /// The shelf has loaded for [`LIBRARY_PATIENCE`]: its spinner shows.
    LibrarySlow,
    /// The title whose details sheet is up.
    Details(Option<String>),
    /// Put the caret in the Library's search box.
    FocusSearch,
    Dest(Dest),
    HostPage(Option<HostRef>),
    /// A pick in the navigation pane, by the item's tag.
    Nav(Option<String>),
    /// The title bar's pane toggle.
    PaneToggle,
    /// The pane over a narrow window opened or closed itself.
    PaneOver(bool),
    /// The title bar's Back.
    Back,
    Key(rules::Shortcut),
    ShowAdd(bool),
    /// A store write changed what the host pages show.
    HostsBump,
    SettingsNav(String),
    SettingsScope(String),
    SettingsDelete(Option<String>),
    SettingsReset(bool),
    SettingsEdit(bool),
    CustomRes(bool),
    CustomScale(bool),
    SettingsRev(u64),
    Picker(Option<profiles::PickerAsk>),
    Seat(Option<profiles::SeatWait>),
    Unlock(Option<unlock::UnlockAsk>),
    TakeOver(Option<profiles::TakeOverAsk>),
    /// The device probe finished: the settings page reads it from `AppCtx::probes`.
    Devices,
    /// A `punktfunk://` link, from argv or a later instance.
    Link(String),
    LinkConfirm(Option<Box<LinkStep>>),
    Pads(usize),
    Width(f64),
    Scheme(ColorScheme),
    /// Windows changed its accent or contrast.
    Colors(Palette),
    /// Escape in the window: the topmost open sheet closes.
    Escape,
    Tick(Anim),
    /// The window exists; [`crate::shell_window`] has its handle.
    Window,
    /// An edit of the update state, from its workers and buttons.
    Update(update::UpdateEdit),
}

/// Which tween a [`Msg::Tick`] advances.
#[derive(Clone, Copy)]
pub(crate) enum Anim {
    Screen,
    /// Home's content, on a change of destination or of the host whose page is up.
    Page,
    Section,
    /// Whichever sheet is up.
    Sheet,
    /// The Library's rows, on a shelf's first catalog.
    Rows,
}

/// Tween length in frames of `pf_fluent::motion::FRAME`: a navigation, a sheet.
const ENTER_FRAMES: u32 = 14;
const SHEET_FRAMES: u32 = 12;

/// How long a shelf loads before its spinner shows. A remembered catalog lands well inside
/// it, so a switch between shelves shows no spinner.
const LIBRARY_PATIENCE: Duration = Duration::from_millis(250);

/// Outlasts the connect timeout of `pf_client_core::library::agent` behind an in-flight note,
/// so a dead host's failure replaces the note rather than following a blank line.
const NOTE_LIFE: std::time::Duration = std::time::Duration::from_secs(6);

/// The shell's state. `settings_*` and `custom_*` are the settings page's, held here because
/// that page is a plain function of this state.
pub(crate) struct Shell {
    ctx: Arc<AppCtx>,
    queue: ComponentCompletion<Msg>,
    pal: Palette,
    /// The window's client width, which the pane and the card grids lay out by.
    width: f64,
    screen: Screen,
    dest: Dest,
    host_page: Option<HostRef>,
    /// The toggle's last word on a pane beside the page; `None` follows the width.
    pane_choice: Option<bool>,
    /// The pane is up over a narrow window.
    pane_over: bool,
    status: String,
    status_severity: InfoBarSeverity,
    /// Clears a note. Any later status write drops it, which cancels the clear.
    note_timer: Option<ComponentTimer>,
    hosts: Adverts,
    /// Who answered the last probe sweep as themselves.
    probed: Presence,
    hud: stream::HudSample,
    speed: SpeedState,
    library: library::LibraryState,
    end_game: library::EndGameUi,
    hide: library::HideUi,
    /// The shelf's titles as they stand: the catalog with what `hide` took and gave back.
    shelf_games: Arc<Vec<pf_client_core::library::GameEntry>>,
    /// What the Library page last read from the stores, and the rows it last built.
    library_stores: std::cell::RefCell<library::Stores>,
    library_rows: std::cell::RefCell<library::RowsMemo>,
    /// The shelf picked this run; empty rests on the remembered one.
    library_shelf: String,
    library_search: String,
    /// The grid's grouping, this run's.
    library_group: Option<GroupBy>,
    /// The strictest rating the shelf shows, this run's.
    library_age: Option<AgeRating>,
    details: Option<String>,
    /// The Library's search box, for the shortcut that focuses it.
    search: ElementRef<AutoSuggestBox>,
    /// Fires `FocusSearch` once the box is on screen.
    focus_search: Option<ComponentTimer>,
    /// The shelf has loaded for [`LIBRARY_PATIENCE`], and the timer that says so.
    library_slow: bool,
    library_wait: Option<ComponentTimer>,
    /// The shelf's order: the shared `library_sort`, read at start and written on each pick.
    library_sort: SortKey,
    show_add: bool,
    /// Bumped when an action rewrites the known-hosts store behind the cards.
    hosts_rev: u64,
    /// The Settings sidebar section, kept across visits this run.
    settings_nav: String,
    /// The layer the settings page edits: "" for the defaults, else a preset id.
    settings_scope: String,
    settings_delete: Option<String>,
    /// The reset confirmation is up.
    settings_reset: bool,
    settings_edit: bool,
    /// Resolution / Render scale sit on Custom… while the stored value is a listed one.
    custom_res: bool,
    custom_scale: bool,
    /// Bumped by every settings commit: a preset-scope edit changes what the page shows
    /// without changing any state it reads.
    settings_rev: u64,
    picker: Option<profiles::PickerAsk>,
    seat: Option<profiles::SeatWait>,
    unlock: Option<unlock::UnlockAsk>,
    take_over: Option<profiles::TakeOverAsk>,
    /// A link that named its host by something guessable, awaiting "Open this link?".
    link_confirm: Option<Box<LinkStep>>,
    update: update::UpdateUi,
    pads: usize,
    enter: Tween,
    page_enter: Tween,
    section_enter: Tween,
    sheet_enter: Tween,
    /// The frame the Library's rows stand at in their entrance (`library::row_progress`).
    rows_enter: Tween,
    /// Keeps [`Msg::Colors`] arriving while the window lives.
    _colors: Option<pf_fluent::Watch>,
}

impl Shell {
    fn set<T>(&self, wrap: fn(T) -> Msg) -> AsyncSetState<T> {
        AsyncSetState {
            queue: self.queue.clone(),
            wrap,
        }
    }

    fn svc(&self) -> Svc {
        Svc {
            ctx: self.ctx.clone(),
            pal: self.pal,
            set_screen: self.set(Msg::Screen),
            set_status: self.set(Msg::Status),
            set_note: self.set(Msg::Note),
            set_speed: self.set(Msg::Speed),
            set_dest: self.set(Msg::Dest),
            set_host_page: self.set(Msg::HostPage),
            bump_hosts: self.set(|()| Msg::HostsBump),
            open_shelf: self.set(Msg::OpenShelf),
        }
    }
}

impl Component for Shell {
    type Input = ShellInput;
    type Message = Msg;

    fn create(input: &ShellInput, cx: &ComponentContext<Self>) -> Self {
        let ctx = input.0.clone();
        let library_sort = SortKey::parse(&ctx.settings.lock().unwrap().library_sort);
        let shell = Shell {
            ctx: ctx.clone(),
            queue: cx.completion(),
            pal: Palette::system(),
            width: WINDOW_W,
            screen: Screen::Home,
            dest: Dest::Hosts,
            host_page: None,
            pane_choice: None,
            pane_over: false,
            status: String::new(),
            status_severity: InfoBarSeverity::Error,
            note_timer: None,
            hosts: Adverts::default(),
            probed: Presence::default(),
            hud: stream::HudSample::default(),
            speed: SpeedState::Running,
            library: library::LibraryState::default(),
            end_game: library::EndGameUi::default(),
            hide: library::HideUi::default(),
            shelf_games: Arc::default(),
            library_stores: Default::default(),
            library_rows: Default::default(),
            library_shelf: String::new(),
            library_search: String::new(),
            library_group: None,
            library_age: None,
            details: None,
            search: ElementRef::new(),
            focus_search: None,
            library_slow: false,
            library_wait: None,
            library_sort,
            show_add: false,
            hosts_rev: 0,
            // Opens on General, the first sidebar item, as the Apple client does.
            settings_nav: "general".into(),
            settings_scope: String::new(),
            settings_delete: None,
            settings_reset: false,
            settings_edit: false,
            custom_res: false,
            custom_scale: false,
            settings_rev: 0,
            picker: None,
            seat: None,
            unlock: None,
            take_over: None,
            link_confirm: None,
            update: update::UpdateUi::new(),
            pads: 0,
            enter: Tween::start(0.0, 1.0, ENTER_FRAMES, Msg::Tick(Anim::Screen), cx),
            page_enter: Tween::settled(1.0),
            section_enter: Tween::settled(1.0),
            sheet_enter: Tween::settled(1.0),
            rows_enter: Tween::settled(f64::from(library::ROWS_ENTER_FRAMES)),
            _colors: {
                let queue = cx.completion();
                pf_fluent::watch(move || {
                    let _ = queue.clone().complete(Msg::Colors(Palette::system()));
                })
            },
        };
        // A connect's worker thread raises the picker, the seat wait and the password prompt
        // through these.
        *ctx.shared.set_picker.lock().unwrap() = Some(shell.set(Msg::Picker));
        *ctx.shared.set_seat.lock().unwrap() = Some(shell.set(Msg::Seat));
        *ctx.shared.set_unlock.lock().unwrap() = Some(shell.set(Msg::Unlock));
        *ctx.shared.set_take_over.lock().unwrap() = Some(shell.set(Msg::TakeOver));
        *ctx.shared.set_devices.lock().unwrap() = Some(shell.set(|()| Msg::Devices));
        *ctx.shared.set_hud.lock().unwrap() = Some(shell.set(|h| Msg::Hud(Box::new(h))));
        settings::probe_devices(&ctx);
        // Before the link thread starts: a link queued at startup is explicit intent and wins.
        open_start_screen(&shell.svc());
        forward_links(shell.set(Msg::Link));
        browse_hosts(&ctx, shell.set(Msg::Hosts), shell.set(|()| Msg::HostsBump));
        let set_pads = shell.set(Msg::Pads);
        ctx.gamepad
            .on_pads_changed(Some(Box::new(move |n| set_pads.call(n))));
        probe_saved_hosts(
            ctx.shared.clone(),
            shell.set(Msg::Probed),
            shell.set(|()| Msg::HostsBump),
        );
        update::watch(shell.set(Msg::Update));
        let _ = cx.run_window(|w| {
            crate::shell_window::adopt(w.as_raw());
            Msg::Window
        });
        shell
    }

    fn update(&mut self, msg: Msg, cx: &ComponentContext<Self>) {
        let sheet = self.sheet_open();
        let loading = |s: &Self| {
            (s.library.phase == library::LibraryPhase::Loading).then(|| s.library.shelf.clone())
        };
        let loaded = loading(self);
        match msg {
            Msg::Screen(s) => {
                if s != self.screen {
                    // Back from a stream: what the host has up has changed.
                    let played = self.screen == Screen::Stream && s == Screen::Home;
                    self.screen = s;
                    self.enter = Tween::start(0.0, 1.0, ENTER_FRAMES, Msg::Tick(Anim::Screen), cx);
                    if played {
                        self.sync_library(true);
                    }
                }
            }
            Msg::Status(s) => {
                self.status = s;
                self.status_severity = InfoBarSeverity::Error;
                self.note_timer = None;
            }
            Msg::Note((s, severity)) => {
                self.status = s;
                self.status_severity = severity;
                self.note_timer = Some(cx.set_timeout(NOTE_LIFE, Msg::Status(String::new())));
            }
            Msg::Hosts(h) => self.hosts = h,
            Msg::Probed(p) => self.probed = p,
            Msg::Hud(h) => self.hud = *h,
            Msg::Speed(s) => self.speed = s,
            Msg::Library(l) => {
                // A worker's answer for a shelf that is no longer the one shown is dropped. A new
                // list from the host already holds the hides made since the last one, and the
                // details of a title it no longer lists close.
                if (&l.shelf, &l.profile) == (&self.library.shelf, &self.library.profile) {
                    if !Arc::ptr_eq(&l.games, &self.library.games) {
                        self.hide.list_landed();
                    }
                    // A shelf's first catalog: its rows come in one after another.
                    let ready = library::LibraryPhase::Ready;
                    if l.phase == ready && self.library.phase != ready {
                        self.rows_enter = Tween::start(
                            0.0,
                            f64::from(library::ROWS_ENTER_FRAMES),
                            library::ROWS_ENTER_FRAMES,
                            Msg::Tick(Anim::Rows),
                            cx,
                        );
                    }
                    self.library = l;
                    self.shelf_games = self.hide.shelf(&self.library.games);
                    let listed = |id: &String| self.shelf_games.iter().any(|g| &g.id == id);
                    if self.details.as_ref().is_some_and(|id| !listed(id)) {
                        self.details = None;
                    }
                }
            }
            Msg::EndGame(e) => self.end_game = e,
            Msg::Hide(edit) => {
                edit(&mut self.hide);
                self.shelf_games = self.hide.shelf(&self.library.games);
            }
            Msg::LibrarySort(k) => self.library_sort = k,
            Msg::LibraryGroup(g) => self.library_group = g,
            Msg::LibraryAge(a) => self.library_age = a,
            Msg::LibrarySearch(s) => self.library_search = s,
            Msg::Shelf(key) => {
                // The pick is this device's, kept under the key the GTK shell keeps it under.
                Settings::update(|s| {
                    let name = pf_client_core::settings::LIBRARY_SHELF_KEY;
                    s.extra.insert(name.into(), key.as_str().into());
                    true
                });
                self.library_shelf = key;
                self.sync_library(false);
            }
            Msg::OpenShelf(key) => {
                self.update(Msg::Screen(Screen::Home), cx);
                self.update(Msg::Dest(Dest::Library), cx);
                self.update(Msg::Shelf(key), cx);
            }
            Msg::Reload => self.sync_library(true),
            Msg::LibraryBump => self.library_stores.get_mut().forget(),
            Msg::LibrarySlow => self.library_slow = true,
            Msg::Details(d) => self.details = d,
            Msg::FocusSearch => {
                self.focus_search = None;
                // `false` when the box is not on screen: nothing to focus.
                let _ = self.search.request_focus();
            }
            Msg::Dest(d) => {
                if d != self.dest {
                    self.dest = d;
                    self.pane_over = false;
                    self.page_enter =
                        Tween::start(0.0, 1.0, ENTER_FRAMES, Msg::Tick(Anim::Page), cx);
                    self.sync_library(false);
                }
            }
            Msg::HostPage(h) => {
                // A page that follows its record through a rename is the same page.
                let record = |h: &Option<HostRef>| h.as_ref().map(HostRef::seed_key);
                if record(&h) != record(&self.host_page) || self.dest != Dest::Hosts {
                    self.page_enter =
                        Tween::start(0.0, 1.0, ENTER_FRAMES, Msg::Tick(Anim::Page), cx);
                }
                self.host_page = h;
                self.dest = Dest::Hosts;
            }
            Msg::Nav(tag) => self.nav(tag.as_deref().unwrap_or_default(), cx),
            Msg::PaneToggle => match rules::pane(self.width, self.pane_choice, self.pane_over) {
                rules::Pane::Over(open) => self.pane_over = !open,
                rules::Pane::Beside(open) => self.pane_choice = Some(!open),
            },
            Msg::PaneOver(open) => {
                // A pane beside the page reports its own writes; only the one over it closes
                // itself.
                let over = rules::pane(self.width, self.pane_choice, self.pane_over);
                if matches!(over, rules::Pane::Over(_)) {
                    self.pane_over = open;
                }
            }
            Msg::Back => {
                let hidden = self.hide.viewing();
                match rules::back(&self.screen, self.dest, self.host_page.is_some(), hidden) {
                    Some(rules::Back::Screen(s)) => {
                        // Back into Settings re-enters it: re-base its snapshot on the file.
                        if s == Screen::Settings {
                            settings::refresh_snapshot(&self.ctx);
                        }
                        self.update(Msg::Screen(s), cx)
                    }
                    Some(rules::Back::HostList) => self.update(Msg::HostPage(None), cx),
                    Some(rules::Back::Shelf) => self.hide.close_view(),
                    None => {}
                }
            }
            Msg::Key(key) => self.key(key, cx),
            Msg::ShowAdd(open) => self.show_add = open,
            Msg::HostsBump => {
                self.hosts_rev += 1;
                self.library_stores.get_mut().forget();
                // A host paired, renamed or removed changes the shelves there are.
                self.sync_library(false);
            }
            Msg::SettingsNav(tag) => {
                // The content column slides in on a section switch; the sidebar stays put.
                if tag != self.settings_nav {
                    self.settings_nav = tag;
                    self.section_enter =
                        Tween::start(0.0, 1.0, ENTER_FRAMES, Msg::Tick(Anim::Section), cx);
                }
            }
            Msg::SettingsScope(s) => self.settings_scope = s,
            Msg::SettingsDelete(d) => self.settings_delete = d,
            Msg::SettingsReset(r) => self.settings_reset = r,
            Msg::SettingsEdit(e) => self.settings_edit = e,
            Msg::CustomRes(c) => self.custom_res = c,
            Msg::CustomScale(c) => self.custom_scale = c,
            Msg::SettingsRev(r) => {
                self.settings_rev = r;
                self.library_stores.get_mut().forget();
            }
            Msg::Picker(p) => self.picker = p,
            Msg::Seat(s) => self.seat = s,
            Msg::Unlock(u) => self.unlock = u,
            Msg::TakeOver(t) => self.take_over = t,
            Msg::Devices => self.settings_rev += 1,
            Msg::Link(url) => {
                let reload = self.set(|()| Msg::Reload);
                // The question stands before the next message: a controller's opens the console.
                if let Some(step) = route_link(&self.svc(), &url, &self.screen, &reload) {
                    self.link_confirm = Some(step);
                }
            }
            Msg::LinkConfirm(p) => self.link_confirm = p,
            Msg::Pads(n) => {
                // Controller-optimized UI, on each change of the count. While a connect, a
                // stream, the console or a who-plays question holds the shell, the console
                // waits for the next first pad.
                if n != self.pads {
                    let prev = std::mem::replace(&mut self.pads, n);
                    let busy = rules::console_waits(
                        &self.screen,
                        self.picker.is_some()
                            || self.unlock.is_some()
                            || self.link_confirm.is_some(),
                        self.seat.is_some(),
                    );
                    open_console_on_pad(&self.svc(), busy, prev, n);
                }
            }
            Msg::Width(w) => self.width = w,
            Msg::Scheme(s) => self.pal = self.pal.with_scheme(s),
            Msg::Colors(p) => self.pal = p.with_scheme(self.pal.scheme),
            // The topmost sheet first, each closed the way its own Cancel closes it.
            Msg::Escape => {
                if let Some(u) = self.unlock.take() {
                    u.abandon();
                } else if let Some(w) = self.seat.take() {
                    w.abandon();
                } else if let Some(a) = self.picker.take() {
                    a.abandon();
                } else if self.settings_edit {
                    self.settings_edit = false;
                    self.settings_rev += 1;
                } else if self.details.is_some() {
                    self.details = None;
                } else {
                    self.update(Msg::ShowAdd(false), cx);
                }
            }
            Msg::Tick(anim) => match anim {
                Anim::Screen => self.enter.tick(Msg::Tick(anim), cx),
                Anim::Page => self.page_enter.tick(Msg::Tick(anim), cx),
                Anim::Section => self.section_enter.tick(Msg::Tick(anim), cx),
                Anim::Sheet => self.sheet_enter.tick(Msg::Tick(anim), cx),
                Anim::Rows => self.rows_enter.tick(Msg::Tick(anim), cx),
            },
            Msg::Window => {}
            Msg::Update(edit) => edit(&mut self.update),
        }
        // A sheet that opens rises in. One that closes unmounts at once.
        if !sheet && self.sheet_open() {
            self.sheet_enter = Tween::start(0.0, 1.0, SHEET_FRAMES, Msg::Tick(Anim::Sheet), cx);
        }
        // A shelf that starts to load: its spinner waits.
        let now = loading(self);
        if now.is_some() && now != loaded {
            self.library_slow = false;
            self.library_wait = Some(cx.set_timeout(LIBRARY_PATIENCE, Msg::LibrarySlow));
        }
    }

    fn view(&self, _input: &ShellInput, cx: &mut ViewContext<Self>) -> View {
        cx.window_title("Punktfunk");
        // A floor under every layout: below it the header and cards would clip rather than
        // reflow (the pages adapt down to it).
        cx.window_visuals(
            WindowVisuals::new()
                .backdrop(SystemBackdrop::Mica)
                .constraints(WindowConstraints {
                    min_width: Some(420.0),
                    min_height: Some(360.0),
                    max_width: None,
                    max_height: None,
                }),
        );
        let scheme = cx.callback(Msg::Scheme);
        cx.on_color_scheme(scheme);
        let size = cx.callback(|s: WindowSize| Msg::Width(s.width));
        cx.on_window_size(size);

        let svc = self.svc();
        let pal = &self.pal;
        let sheet = self.sheet_enter.eased();
        let body: View = match &self.screen {
            Screen::Home => home::home(self, cx),
            Screen::Connecting => {
                connect::connecting_page(pal, &self.ctx, &svc.set_screen, &self.status)
            }
            Screen::RequestAccess { code } => component::<connect::WaitingPage>(
                "waiting",
                connect::WaitingProps {
                    svc: svc.clone(),
                    code: code.clone(),
                    status: self.status.clone(),
                },
            )
            .into(),
            Screen::Waking => connect::waking_page(pal, &self.ctx, &svc.set_screen),
            Screen::WakeParked => {
                connect::wake_parked_page(pal, &self.ctx, &svc.set_screen, &svc.set_status)
            }
            Screen::NotJoined { msg, again } => connect::not_joined_page(pal, &svc, msg, *again),
            Screen::Settings => settings::settings_page(self),
            Screen::Licenses => licenses::licenses_page(pal),
            Screen::Help => {
                help::help_page(pal, &self.ctx, &svc.set_screen, &self.set(Msg::SettingsNav))
            }
            Screen::Pair => component::<pair::PairPage>("pair", svc.clone()).into(),
            Screen::Trust => connect::trust_page(pal, &self.ctx, &svc.set_screen, &svc.set_status),
            Screen::SpeedTest => component::<speed::SpeedPage>(
                "speed",
                SpeedProps {
                    svc: svc.clone(),
                    state: self.speed.clone(),
                },
            )
            .into(),
            // The stream runs in the punktfunk-session child's own window; this screen is
            // its status card. A pad session has no window but this one.
            Screen::Stream => stream::session_page(pal, &self.ctx, &self.hud, &self.status),
        };
        // The caption carries Back and the pane's toggle, the WinUI pattern: one Back for
        // every drill-in, wherever the page under it scrolls to.
        let hidden = self.hide.viewing();
        let back = rules::back(&self.screen, self.dest, self.host_page.is_some(), hidden);
        let caption = TitleBar::new()
            .preferred_height(WindowTitleBarHeight::Tall)
            .title("Punktfunk")
            .icon(Icon::image_data(EncodedImage::from_static(APP_ICON)))
            .is_back_button_visible(back.is_some())
            .is_back_button_enabled(true)
            .is_pane_toggle_button_visible(self.screen == Screen::Home)
            .on_back_requested(cx.callback(|()| Msg::Back))
            .on_pane_toggle_requested(cx.callback(|()| Msg::PaneToggle));
        // The Library's search sits in the title bar, where the page under it scrolls past.
        let searching = self.screen == Screen::Home
            && self.dest == Dest::Library
            && !self.library.shelf.is_empty();
        // Always a content: the WinUI TitleBar (WinAppSDK 2.6) stands 48 px with one and 32 px
        // without, and everything under it would jump 16 px between the Library and other pages.
        let caption = caption.content(match searching {
            true => library::search_box(self),
            false => Border::new().into(),
        });
        let (escape, sheet_open) = (cx.callback(|()| Msg::Escape), self.sheet_open());
        // The shell's shortcuts act on Home with no sheet up; Back wherever it leads.
        let (key, keys_on, back_on) = (
            cx.callback(Msg::Key),
            self.screen == Screen::Home && !sheet_open,
            back.is_some() && !sheet_open,
        );
        Border::new()
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::STAR])
                    .children((
                        caption,
                        Grid::new()
                            .grid_row(1)
                            .children((
                                entrance(body, &self.screen, self.enter.eased()),
                                profiles::picker_slot(
                                    pal,
                                    &self.picker,
                                    &self.set(Msg::Picker),
                                    sheet,
                                ),
                                profiles::seat_slot(pal, &self.seat, &self.set(Msg::Seat), sheet),
                                unlock::unlock_slot(
                                    pal,
                                    &self.unlock,
                                    &self.set(Msg::Unlock),
                                    sheet,
                                ),
                                profiles::take_over_slot(&self.take_over, &self.set(Msg::TakeOver)),
                            ))
                            // One dialog per view: the link's rides the root.
                            .content_dialog(update::dialog(self)),
                    )),
            )
            // Escape tunnels through here from any focused element, so it closes a sheet
            // that never took focus.
            .on_preview_key_down(RoutedCallback::new(move |k: KeyEventInfo| {
                if sheet_open && k.key == VirtualKey::ESCAPE {
                    escape.call(());
                    return true;
                }
                let held = |m| k.modifiers.contains(m);
                let asked = rules::shortcut(
                    k.key.0,
                    held(InputModifiers::CONTROL),
                    held(InputModifiers::ALT),
                );
                match asked {
                    Some(rules::Shortcut::Back) if back_on => key.call(rules::Shortcut::Back),
                    Some(s) if keys_on && s != rules::Shortcut::Back => key.call(s),
                    _ => return false,
                }
                true
            }))
            // At root, not on a page: a link can arrive while any screen is up.
            .content_dialog(self.link_confirmation())
    }
}

/// The caption's mark: the unplated app logo, sharp at the title bar's 16 DIPs up to 300 %.
const APP_ICON: &[u8] =
    include_bytes!("../../packaging/assets/Square44x44Logo.targetsize-48_altform-unplated.png");

/// The window's first client size, in DIPs.
const WINDOW_W: f64 = 1120.0;
const WINDOW_H: f64 = 760.0;

pub fn run(
    identity: (String, String),
    gamepad: GamepadService,
) -> Result<(), impl std::fmt::Display> {
    let ctx = Arc::new(AppCtx {
        identity,
        settings: Mutex::new(Settings::load()),
        gamepad,
        shared: Arc::new(Shared::default()),
        probes: Mutex::default(),
    });
    App::run_component_with_policy::<Shell>(
        ShellInput(ctx),
        WindowPolicy::new()
            .title("Punktfunk")
            .client_size(WINDOW_W, WINDOW_H),
    )
}

impl Shell {
    /// Whether a sheet is up for [`Msg::Escape`] to close, in the set it walks.
    fn sheet_open(&self) -> bool {
        self.unlock.is_some()
            || self.seat.is_some()
            || self.picker.is_some()
            || (self.screen == Screen::Settings && self.settings_edit)
            || (self.screen == Screen::Home && (self.show_add || self.details.is_some()))
    }

    /// A pick in the navigation pane. The footer's items leave Home, so the pane comes back
    /// with the destination still picked.
    fn nav(&mut self, tag: &str, cx: &ComponentContext<Self>) {
        match tag {
            "hosts" => self.update(Msg::HostPage(None), cx),
            "library" => self.update(Msg::Dest(Dest::Library), cx),
            "console" => {
                let svc = self.svc();
                connect::open_console(&self.ctx, &svc.set_screen, &svc.set_status, false);
            }
            "help" => self.update(Msg::Screen(Screen::Help), cx),
            "settings" => {
                // Re-base the settings snapshot on the file before the page renders: this
                // process is not its only writer (see settings::refresh_snapshot).
                settings::refresh_snapshot(&self.ctx);
                self.update(Msg::Screen(Screen::Settings), cx);
            }
            _ => {}
        }
    }

    /// A shell shortcut, pressed on Home with no sheet up.
    fn key(&mut self, key: rules::Shortcut, cx: &ComponentContext<Self>) {
        use rules::Shortcut as K;
        match key {
            K::Hosts => self.update(Msg::HostPage(None), cx),
            K::Library => self.update(Msg::Dest(Dest::Library), cx),
            K::Search => {
                self.update(Msg::Dest(Dest::Library), cx);
                // The box mounts with the Library: give it a frame.
                let wait = Duration::from_millis(80);
                self.focus_search = Some(cx.set_timeout(wait, Msg::FocusSearch));
            }
            K::AddHost => {
                self.update(Msg::HostPage(None), cx);
                self.update(Msg::ShowAdd(true), cx);
            }
            K::Reload => match self.dest {
                Dest::Hosts => hosts::rescan(&self.svc()),
                Dest::Library => self.sync_library(true),
            },
            K::Settings => self.nav("settings", cx),
            K::Back => self.update(Msg::Back, cx),
        }
    }

    /// Point the Library at its shelf and load it: on showing the Library, on a pick, on a
    /// change to the hosts. `forced` asks the host again for the shelf already shown, which
    /// stays on screen meanwhile.
    fn sync_library(&mut self, forced: bool) {
        if self.dest != Dest::Library {
            return;
        }
        let known = KnownHosts::load();
        let shelves = library::shelves(&known, &hosts::CardPreset::catalog());
        let Some(shelf) = library::resting(&shelves, &self.library_shelf, &known) else {
            // The last shelf's open and watch end with it.
            (self.ctx.shared.library_gen).fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.library = library::LibraryState::default();
            self.shelf_games = Arc::default();
            return;
        };
        let other = (&self.library.shelf, &self.library.profile) != (&shelf.key, &shelf.profile);
        if other {
            // Another shelf or profile: what was hidden, asked or open belongs to the one before.
            self.hide = library::HideUi::default();
            self.end_game = library::EndGameUi::default();
            self.details = None;
        }
        if other || forced {
            let shown = (!other).then_some(&self.library);
            let set = self.set(Msg::Library);
            self.library = library::start_fetch(&self.ctx, shelf, &set, shown);
            self.shelf_games = self.hide.shelf(&self.library.games);
        }
    }

    /// The width Home's content has beside the pane.
    pub(crate) fn content_width(&self) -> f64 {
        let pane = match rules::pane(self.width, self.pane_choice, self.pane_over) {
            rules::Pane::Over(_) => 0.0,
            rules::Pane::Beside(true) => home::PANE_OPEN,
            rules::Pane::Beside(false) => home::PANE_RAIL,
        };
        self.width - pane
    }

    /// The question a link asks before anything is sent: "Open this link?" for one that named
    /// its host by something guessable, and the join screen for an invite, where Enter joins.
    /// The first button starts the connect, and Cancel (and Escape) does nothing.
    fn link_confirmation(&self) -> ContentDialog {
        let pending = self.link_confirm.clone();
        let (title, content, go): (_, View, _) = match pending.as_deref() {
            Some(LinkStep::Join(ConnectRequest {
                host:
                    HostTarget {
                        name,
                        invite: Some(invite),
                        ..
                    },
                ..
            })) => {
                let words = invite.join_words(name);
                let content = connect::join_body(&words);
                (words.title, content, words.join)
            }
            Some(LinkStep::Connect {
                confirm: Some(body),
                ..
            }) => (
                client::link_confirm_title().into(),
                body.clone().into(),
                common::common_connect(),
            ),
            _ => (
                String::new(),
                String::new().into(),
                common::common_connect(),
            ),
        };
        let (svc, sc, reload) = (
            self.svc(),
            self.set(Msg::LinkConfirm),
            self.set(|()| Msg::Reload),
        );
        ContentDialog::new()
            .title(title)
            .content(content)
            .primary_button_text(go)
            .default_button(match pending.as_deref() {
                Some(LinkStep::Join(_)) => ContentDialogButton::Primary,
                _ => ContentDialogButton::None,
            })
            .close_button_text(common::common_cancel())
            .is_open(pending.is_some())
            .on_closed(move |r: ContentDialogResult| {
                sc.call(None);
                if r != ContentDialogResult::Primary {
                    return;
                }
                match pending.as_deref() {
                    Some(LinkStep::Connect { req, wake, .. }) => {
                        dial_link(&svc, req.clone(), *wake, &reload)
                    }
                    Some(LinkStep::Join(req)) => {
                        // This device joins one host at a time, so another wait ends here.
                        svc.ctx.shared.end_wait();
                        let (ss, st) = (&svc.set_screen, &svc.set_status);
                        connect::initiate(&svc.ctx, req.clone(), false, ss, st)
                    }
                    _ => {}
                }
            })
    }
}

/// The screen's body inside its navigation entrance: slides up and fades in with `progress`.
/// The Stream screen is a plain status card (the session child owns the real stream window)
/// and is shown without the tween.
fn entrance(body: View, screen: &Screen, progress: f64) -> View {
    if matches!(screen, Screen::Stream) {
        return body;
    }
    Border::new()
        .content(body)
        .opacity(progress)
        .translation(0.0, (1.0 - progress) * 22.0)
        .into()
}

/// `punktfunk://` links: the receiver thread queues them (from this launch's argv, or from a
/// later instance over WM_COPYDATA), and this thread posts each one to the shell as it lands.
fn forward_links(set_link: AsyncSetState<String>) {
    std::thread::Builder::new()
        .name("pf-deeplinks".into())
        .spawn(move || loop {
            for url in crate::deeplink::wait() {
                set_link.call(url);
            }
        })
        .ok();
}

impl Shared {
    /// Withdraw the connect that waits: its request for access, its wake and its session child.
    pub(crate) fn end_wait(&self) {
        if let Some(c) = self.cancel.lock().unwrap().as_ref() {
            c.store(true, Ordering::SeqCst);
        }
        let session = self.session.lock().unwrap();
        if session.is_running() {
            session.kill();
        }
    }

    /// `req`'s invite is the one the last connect joins with.
    fn joining(&self, req: &ConnectRequest) -> bool {
        let target = self.target.lock().unwrap();
        match (&target.host.invite, &req.host.invite) {
            (Some(held), Some(link)) => held.same_invite(link),
            _ => false,
        }
    }

    /// The session child's stats window, or `None` as a session starts: the status page shows
    /// it. The child reports once a second.
    pub(crate) fn show_stats(&self, stats: Option<punktfunk_core::hud::StatsSnapshot>) {
        if let Some(set) = self.set_hud.lock().unwrap().as_ref() {
            set.call(stream::HudSample { stats, muted: None });
        }
    }

    /// Whether the host's sound is off here, as a pad session reports it: the status page shows
    /// its switch from the first report on. A pad session sends no stats.
    pub(crate) fn show_muted(&self, muted: bool) {
        if let Some(set) = self.set_hud.lock().unwrap().as_ref() {
            let (stats, muted) = (None, Some(muted));
            set.call(stream::HudSample { stats, muted });
        }
    }
}

/// Controller-optimized UI: the first controller opens the console unless `busy` holds the
/// shell or a session child is alive.
fn open_console_on_pad(svc: &Svc, busy: bool, prev: usize, now: usize) {
    if !busy
        && !svc.ctx.shared.session.lock().unwrap().is_running()
        && orchestrate::console_opens(Settings::load().gamepad_ui(), prev, now)
    {
        connect::open_console(&svc.ctx, &svc.set_screen, &svc.set_status, true);
    }
}

/// Open where a bare launch lands (`start::start_screen`): the console on Always, else the
/// default host's library, plus a connect for Stream.
fn open_start_screen(svc: &Svc) {
    if crate::deeplink::pending() {
        return;
    }
    let settings = svc.ctx.settings.lock().unwrap().clone();
    // On Always the console is home, and it follows Start in itself.
    if settings.gamepad_ui() == GamepadUi::Always {
        connect::open_console(&svc.ctx, &svc.set_screen, &svc.set_status, false);
        return;
    }
    let known = pf_client_core::trust::KnownHosts::load();
    let screen = start::start_screen_logged(&settings, &known, "client");
    let Some(i) = screen.host_index() else { return };
    let target = ConnectRequest {
        host: HostTarget::from(&known.hosts[i]),
        ..ConnectRequest::default()
    };
    library::open_library(svc, target.clone());
    // Stream is the library PLUS a connect, never a screen of its own: the session
    // window is the overlay, so ending it leaves the shelf on screen underneath. This device's
    // own host stays on its shelf; asking that blocks, so off the UI thread.
    if matches!(screen, start::Start::Stream(_)) {
        let (ctx, ss, st) = (
            svc.ctx.clone(),
            svc.set_screen.clone(),
            svc.set_status.clone(),
        );
        std::thread::Builder::new()
            .name("pf-start".into())
            .spawn(move || {
                if let Opens::Connect(target) = orchestrate::opens(target) {
                    connect::initiate(&ctx, target, true, &ss, &st);
                }
            })
            .ok();
    }
}

/// The app's single LAN browse, on a worker thread: installs its rescan handle, folds each
/// event into `Shared::adverts`, teaches the saved hosts what their adverts say, then posts the
/// adverts to `set_hosts`. A learn that changed a record also posts `bump`, so the page redraws
/// from the store as written even when the adverts read the same. A saved host stays on the
/// page from the trust store when its advert goes.
fn browse_hosts(ctx: &AppCtx, set_hosts: AsyncSetState<Adverts>, bump: AsyncSetState<()>) {
    let (rx, rescan) = discovery::browse();
    *ctx.shared.rescan.lock().unwrap() = Some(rescan);
    let shared = ctx.shared.clone();
    std::thread::spawn(move || {
        let mut adverts = Adverts::default();
        while let Ok(event) = rx.recv_blocking() {
            adverts.fold(event);
            *shared.adverts.lock().unwrap() = adverts.clone();
            if crate::trust::learn_from_adverts(&KnownHosts::load(), &adverts) {
                bump.call(());
            }
            set_hosts.call(adverts.clone());
        }
    });
}

/// The reachability sweep, the whole of the Online pip: `trust::sweep` every
/// `PROBE_INTERVAL`, posted to `set_probed` when it or this device's own host changed. Then each
/// saved host learns from its advert (`bump` when a record changed) and each paired host that
/// answered has its actions, screens and running title kept warm: here, never in a draw.
fn probe_saved_hosts(
    shared: Arc<Shared>,
    set_probed: AsyncSetState<Presence>,
    bump: AsyncSetState<()>,
) {
    use crate::trust;
    std::thread::Builder::new()
        .name("pf-probe".into())
        .spawn(move || {
            let (mut last, mut last_here) = (Presence::default(), 0);
            loop {
                // A session child runs: its page or its window covers the host list, so probing
                // these hosts is noise. The sweep waits until it ends.
                if shared.session.lock().unwrap().is_running() {
                    std::thread::sleep(trust::PROBE_INTERVAL);
                    continue;
                }
                let (known, adverts) = (KnownHosts::load(), shared.adverts.lock().unwrap().clone());
                let presence = trust::sweep(&known, &adverts);
                let here = (known.hosts.iter())
                    .filter(|h| pf_client_core::trust::local::is_this_device(&h.fp_hex))
                    .count();
                // A host saved after its advert arrived learns from it here, within a sweep.
                if trust::learn_from_adverts(&KnownHosts::load(), &adverts) {
                    bump.call(());
                }
                pf_client_core::library::refresh_host_state(
                    &known.hosts,
                    |h| presence.online(&h.card_key()),
                    |h| (h.mgmt_port).unwrap_or(pf_client_core::library::DEFAULT_MGMT_PORT),
                );
                if presence != last || here != last_here {
                    (last, last_here) = (presence.clone(), here);
                    set_probed.call(presence);
                }
                std::thread::sleep(trust::PROBE_INTERVAL);
            }
        })
        .ok();
}

/// Route an arriving link by [`orchestrate::link_step`], which holds every rule a link keeps.
/// This end makes the call a tile click makes, so a link gets the tile's wake, trust and error
/// handling. `reload` reads the shelf again after a title starts on this device. The shell comes
/// to the front first: what a link asks or refuses is said in its window, not in the browser.
fn route_link(
    svc: &Svc,
    url: &str,
    screen_now: &Screen,
    reload: &AsyncSetState<()>,
) -> Option<Box<LinkStep>> {
    crate::shell_window::raise();
    let (ctx, set_screen, set_status) = (&svc.ctx, &svc.set_screen, &svc.set_status);
    let hold = |msg: String| {
        tracing::info!(%msg, "deep link refused");
        set_status.call(msg);
    };
    let refuse = |msg: String| {
        hold(msg);
        if !rules::waits(screen_now) {
            set_screen.call(Screen::Home);
        }
    };
    // A link never preempts a session, and only this layer knows one is running. The console
    // covers this window, so it is asked to leave, and the link comes back once it has.
    let session = ctx.shared.session.lock().unwrap().clone();
    let running = session.is_running();
    let console = running && ctx.shared.browse.load(Ordering::SeqCst);
    if console && ctx.shared.link_held.lock().unwrap().hold(&session, url) {
        return None;
    }
    let link = match rules::gate_link(url, screen_now, running) {
        LinkGate::Plan(l) => l,
        LinkGate::Refuse(msg) => {
            refuse(msg);
            return None;
        }
        LinkGate::Hold(msg) => {
            hold(msg);
            return None;
        }
    };
    let settings = ctx.settings.lock().unwrap().clone();
    let (known, presets) = (KnownHosts::load(), PresetsFile::load());
    match orchestrate::link_step(&link, &known, &presets, &settings) {
        Ok(LinkStep::Connect { req, wake, confirm }) if confirm.is_none() => {
            dial_link(svc, req, wake, reload)
        }
        // The link opened again, as a way back to the app: the wait on screen goes on.
        Ok(LinkStep::Join(req)) if running && ctx.shared.joining(&req) => {}
        Ok(step @ (LinkStep::Connect { .. } | LinkStep::Join(_))) => {
            return Some(Box::new(step));
        }
        Ok(LinkStep::Pair(req)) => {
            set_status.call(client::link_unpaired_host(&req.host.name));
            let request = pair::route_offers(&req);
            let connect = Connect::start(req.clone(), false, false);
            pair::open(ctx, req, Some(connect), request, set_screen);
        }
        // Only a host that lists its games has a shelf.
        Ok(LinkStep::Browse(host)) => match known.resolve(host.asked(), &host.addr, host.port) {
            Some(h) if h.answers() => svc.open_shelf.call(library::shelf_key(&host, None)),
            _ => hold(desktop::desktop_lib_pair_to_browse(&host.name)),
        },
        Ok(LinkStep::Unsupported(route)) => refuse(client::link_route_unsupported(route.as_str())),
        Err(e) => refuse(e.message()),
    }
    None
}

/// Starts a link's connect as a tile click does, so a link gets the tile's wake, trust and error
/// surfaces, waking first on `wake`. This device's own host is never dialed: its shelf opens and
/// plays the link's title. Whether the host is this device is asked once, on a worker.
fn dial_link(svc: &Svc, req: ConnectRequest, wake: bool, reload: &AsyncSetState<()>) {
    let (svc, reload) = (svc.clone(), reload.clone());
    let _ = std::thread::Builder::new()
        .name("pf-link".into())
        .spawn(move || match orchestrate::opens(req) {
            Opens::Shelf(req) => {
                library::open_library(&svc, req.clone());
                if let Some(id) = &req.launch {
                    library::launch_here(&svc, &req.host, id, &reload);
                }
            }
            Opens::Connect(req) => {
                connect::initiate(&svc.ctx, req, wake, &svc.set_screen, &svc.set_status)
            }
        });
}
