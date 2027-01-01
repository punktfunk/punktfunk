//! The Library destination (design/linux-client-overhaul.md §2.5): one shelf at a time — a
//! paired host, or a host with one of its pinned presets — laid out in the sections this
//! device keeps. The catalog comes from the disk first, then the host; posters load as their
//! rows are drawn. The rows are one virtualized list, so a library of thousands scrolls like
//! one of ten.

pub mod art;
mod canvas;
mod customize;
mod details;
mod poster;
mod tile;

use crate::hosts::{ConnectRequest, HostRef};
use crate::store::Store;
use crate::widgets::lucide;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use pf_client_core::collate::{GroupBy, SortKey};
use pf_client_core::hide;
use pf_client_core::library::{
    self, AgeRating, GameEntry, LibraryError, PlayAct, RunningGame, ShelfStep,
};
use pf_client_core::library_layout as layout;
use pf_client_core::library_rows::{self as rows, Row};
use pf_client_core::orchestrate::HostTarget;
use pf_l10n::{client, common, desktop};
use relm4::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// The widest the page's content grows; a wider window centres it.
const MAX_WIDTH: i32 = 2400;

/// The `Settings::extra` key the chosen shelf is kept under, on this device only.
const SHELF_KEY: &str = pf_client_core::settings::LIBRARY_SHELF_KEY;

/// One shelf: a paired host's library, streamed with its binding or a pinned preset.
#[derive(Clone, Debug, PartialEq)]
pub struct Shelf {
    /// What the shelf is kept under ([`layout::shelf_key`]).
    pub key: String,
    pub host: HostRef,
    /// "Desk", or "Desk · Work" for a pinned shelf.
    pub label: String,
    pub os: String,
    /// What a title here connects with; a pinned shelf's preset is its one-off.
    pub req: ConnectRequest,
    pub mgmt_port: u16,
    /// The saved pick's id: the library is the one that profile plays.
    pub profile: Option<String>,
}

impl Shelf {
    /// Both are the same host, pinned preset and profile. A host that is renamed or has a new
    /// address keeps its shelf.
    fn same_shelf(&self, other: &Shelf) -> bool {
        self.key == other.key && self.profile == other.profile
    }
}

/// A title that a shelf's profile hides or shows again. The player may have selected another shelf
/// by the time the host answers, or before they press Undo.
#[derive(Clone, Debug)]
pub struct HiddenTitle {
    shelf: Shelf,
    id: String,
    title: String,
    /// The name of the shelf's profile.
    profile_name: String,
}

/// A paired host as the Desktops section shows it.
#[derive(Clone, Debug)]
pub struct Desktop {
    pub name: String,
    pub os: String,
    pub req: ConnectRequest,
}

/// What the tiles read. Shared with the row factory, which builds tiles as rows are bound.
pub struct View {
    pub games: RefCell<Vec<GameEntry>>,
    pub running: RefCell<HashMap<String, RunningGame>>,
    pub favorites: RefCell<Vec<String>>,
    pub shelves: RefCell<Vec<Shelf>>,
    pub selected: RefCell<Option<String>>,
    pub desktops: RefCell<Vec<Desktop>>,
    /// The grid's columns: every grid row has this many slots.
    pub columns: Cell<usize>,
    /// A grid column's width and the gap between columns, at the canvas's width ([`grid`]).
    pub column: Cell<(i32, i32)>,
    pub art: Rc<art::Art>,
    pub sender: relm4::Sender<LibraryMsg>,
    /// The name of the profile this shelf plays as, while the box lets this device hide its
    /// titles ([`hide::offer`]).
    pub hides: RefCell<Option<String>>,
    /// What that profile hides, shown dimmed in the shelf's place while asked for.
    pub hidden: RefCell<Option<Vec<GameEntry>>>,
    /// The shelf is this device's own host: Play starts a title there, and a title up is not
    /// resumed by a stream.
    pub here: Cell<bool>,
}

impl View {
    /// The titles the rows index: the catalog, or the hidden ones while they show.
    pub fn with_titles<T>(&self, f: impl FnOnce(&[GameEntry]) -> T) -> T {
        match self.hidden.borrow().as_deref() {
            Some(hidden) => f(hidden),
            None => f(&self.games.borrow()),
        }
    }

    /// What Play on title `id` does now.
    pub fn play_act(&self, id: &str) -> PlayAct {
        PlayAct::of(self.running.borrow().get(id), self.here.get())
    }
}

pub struct LibraryInit {
    pub store: Rc<Store>,
    pub identity: (String, String),
    pub views: adw::ViewStack,
    pub narrow: adw::Breakpoint,
}

#[derive(Debug)]
pub enum LibraryMsg {
    /// The store changed (hosts, favorites, the sections), or the tab came on screen.
    Refresh,
    Select(String),
    /// Show this host's shelf: a card's Browse Library, a link, Start in. On this device's own
    /// host the request's title then plays as a click on it does.
    Open(ConnectRequest),
    Reload,
    Loaded(u64, Loaded),
    Search(String),
    Columns(usize),
    Sort(SortKey),
    Group(Option<GroupBy>),
    Age(Option<AgeRating>),
    Play(String),
    /// A host's desktop: an index into the Desktops row, or `None` for the shelf's own host.
    Desktop(Option<usize>),
    ToggleFavorite(String),
    Details(String),
    CopyLink(String),
    Shortcut(String),
    EndGame(String),
    Ended(u64, library::GameEnd, String, Vec<RunningGame>),
    /// This device's own host answered a Play: why it did not start, if it did not, and what
    /// it has up now.
    PlayedHere(u64, Option<String>, Vec<RunningGame>),
    /// Hide a title for the shelf's profile, or show one again (`false`).
    SetHidden(String, bool),
    /// Undo a hide: show the title again on the shelf it was hidden from.
    Unhide(Box<HiddenTitle>),
    /// What the host made of it, for the shelf of that generation.
    HiddenSet(u64, Box<HiddenTitle>, bool, hide::Outcome),
    /// Show what the shelf's profile hides in its place, or the shelf again.
    ShowHidden(bool),
    HiddenListed(u64, Result<Vec<GameEntry>, LibraryError>),
    FocusSearch,
    /// A stream from this device ended: what a host has up has changed.
    StreamEnded,
    /// The shelf's host no longer takes this device's pin: pair again.
    Pair,
    /// Screenshot scenes: these titles and posters on the selected shelf, no network.
    Mock(Vec<GameEntry>, Vec<(String, gdk::Texture)>),
}

/// What the library worker reports, in order: the disk snapshot if there is one, the host's
/// answer, then what the host has up. The first lands without waiting for the rest.
#[derive(Debug)]
pub enum Loaded {
    Cached(Vec<GameEntry>),
    Fetched(Result<Vec<GameEntry>, library::LibraryError>),
    /// The host's catalog again after its library changed: the titles alone change.
    Changed(Vec<GameEntry>),
    Running(Vec<RunningGame>),
    /// The shelf's profile by name, where the box lets this device hide its titles.
    Hides(Option<String>),
}

#[derive(Debug)]
pub enum LibraryOutput {
    Connect(ConnectRequest),
    WakeConnect(ConnectRequest),
    Toast(String),
    /// A title left its shelf: the line, and what Undo shows again.
    Hidden(String, Box<HiddenTitle>),
    ShowHosts,
    Pair(ConnectRequest),
}

pub struct LibraryPage {
    store: Rc<Store>,
    identity: (String, String),
    view: Rc<View>,
    /// Bumped by every load. A result whose generation is stale when it lands is dropped.
    generation: u64,
    /// The newest load's generation, which a load's worker reads to stop once a newer one began.
    opening: Arc<AtomicU64>,
    /// The shelf the catalog on screen belongs to, as it was loaded. A re-pair or a new address
    /// changes it, and the shelf loads again.
    loaded: Option<Shelf>,
    sort: SortKey,
    /// This window's, not a setting.
    group: Option<GroupBy>,
    /// This window's too: the strictest rating shown.
    age: Option<AgeRating>,
    /// The limits the menu offers, from the shelf's titles.
    ages: Vec<AgeRating>,
    search: String,
    columns: usize,
    canvas: canvas::Canvas,
    /// What the canvas shows. A relayout that builds the same rows leaves it alone; a new
    /// catalog or running set clears this, since equal rows then show new data.
    drawn: Vec<Row>,
    /// The shelves and the selection the chip bar shows; a refresh that changes neither keeps it.
    chips_drawn: Option<Chips>,
    /// Titles hidden from this shelf that it may show again: those hidden here, and the
    /// hidden list's. A title shown again comes back as it was.
    hidden_titles: HashMap<String, GameEntry>,
    /// The page the shelf showed before its hidden titles took its place.
    shelf_page: Option<glib::GString>,
    /// The last details dialog, its title's id, and whether it is still open: an open one
    /// closes when the title leaves the shelf or another shelf is selected. Closing a closed
    /// one warns.
    details: Option<(String, adw::Dialog, Rc<Cell<bool>>)>,
    widgets: Widgets,
}

/// Each shelf's key and label, and the selected key.
type Chips = (Vec<(String, String)>, Option<String>);

struct Widgets {
    root: adw::ToolbarView,
    /// The shelf picker, above every state of the page so a failing shelf never traps it.
    chips: gtk::Box,
    stack: gtk::Stack,
    banner: adw::Banner,
    error: adw::StatusPage,
    retry: gtk::Button,
    pair: gtk::Button,
    search_bar: gtk::SearchBar,
    search_entry: gtk::SearchEntry,
    sort: gio::SimpleAction,
    age: gio::SimpleAction,
    /// Empty, or the Age rating submenu ([`fill_ages`]).
    ages: gio::Menu,
    /// Shows what the shelf's profile hides; there only where it may hide titles.
    hidden: gtk::ToggleButton,
    /// Says nothing is hidden.
    none_hidden: adw::StatusPage,
}

impl SimpleComponent for LibraryPage {
    type Init = LibraryInit;
    type Input = LibraryMsg;
    type Output = LibraryOutput;
    type Root = adw::ToolbarView;
    type Widgets = ();

    fn init_root() -> Self::Root {
        adw::ToolbarView::new()
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let LibraryInit {
            store,
            identity,
            views,
            narrow,
        } = init;
        let view = Rc::new(View {
            games: RefCell::default(),
            running: RefCell::default(),
            favorites: RefCell::default(),
            shelves: RefCell::default(),
            selected: RefCell::default(),
            desktops: RefCell::default(),
            columns: Cell::new(4),
            column: Cell::new((poster::NATURAL_W, tile::GAP)),
            art: Rc::default(),
            sender: sender.input_sender().clone(),
            hides: RefCell::default(),
            hidden: RefCell::default(),
            here: Cell::new(false),
        });

        let canvas = canvas::Canvas::new(&view, MAX_WIDTH);
        let scrolled = row_scroller(&canvas, &sender);
        let stack = gtk::Stack::new();
        stack.add_named(&scrolled, Some("rows"));
        stack.add_named(&loading_page(), Some("loading"));
        let error = adw::StatusPage::builder()
            .icon_name(lucide::icon_name("triangle-alert"))
            .title(client::lib_load_failed())
            .build();
        let pill = |label: &str, msg: fn() -> LibraryMsg| {
            let b = gtk::Button::builder()
                .label(label)
                .css_classes(["pill", "suggested-action"])
                .halign(gtk::Align::Center)
                .build();
            let sender = sender.clone();
            b.connect_clicked(move |_| sender.input(msg()));
            b
        };
        let (retry, pair) = (
            pill(common::common_retry(), || LibraryMsg::Reload),
            pill(client::lib_pair_again(), || LibraryMsg::Pair),
        );
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        actions.set_halign(gtk::Align::Center);
        actions.append(&retry);
        actions.append(&pair);
        error.set_child(Some(&actions));
        stack.add_named(&error, Some("error"));
        stack.add_named(
            &status_page(
                "gamepad-2",
                client::lib_no_host_title(),
                Some(client::lib_no_host_body()),
                (client::lib_no_host_show_hosts(), {
                    let sender = sender.clone();
                    move || {
                        let _ = sender.output(LibraryOutput::ShowHosts);
                    }
                }),
            ),
            Some("nohost"),
        );
        let none_hidden = adw::StatusPage::builder()
            .icon_name(lucide::icon_name("eye-off"))
            .build();
        stack.add_named(&none_hidden, Some("nohidden"));

        let (header, bar) = crate::widgets::chrome::destination_header(&views, &narrow);
        let reload = lucide::button("refresh-cw");
        reload.set_tooltip_text(Some(client::lib_reload()));
        {
            let sender = sender.clone();
            reload.connect_clicked(move |_| sender.input(LibraryMsg::Reload));
        }
        header.pack_start(&reload);
        let arrange = arrange_menu(&store, &sender);
        root.insert_action_group("title", Some(&title_actions(&sender)));
        root.insert_action_group("library", Some(&arrange.actions));
        let hidden = gtk::ToggleButton::builder()
            .child(&lucide::row_icon("eye-off"))
            .css_classes([lucide::IMAGE_BUTTON])
            .visible(false)
            .build();
        {
            let sender = sender.clone();
            hidden.connect_toggled(move |b| sender.input(LibraryMsg::ShowHidden(b.is_active())));
        }
        let customize = gtk::MenuButton::builder()
            .child(&lucide::row_icon("sliders-horizontal"))
            .css_classes([lucide::IMAGE_BUTTON])
            .popover(&customize::popover(&store))
            .tooltip_text(client::lib_customize())
            .build();
        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text(client::lib_search_titles())
            .build();
        {
            let sender = sender.clone();
            search_entry.connect_search_changed(move |e| {
                sender.input(LibraryMsg::Search(e.text().to_string()))
            });
        }
        let search_bar = gtk::SearchBar::builder()
            .child(
                &adw::Clamp::builder()
                    .maximum_size(480)
                    .child(&search_entry)
                    .build(),
            )
            .build();
        search_bar.connect_entry(&search_entry);
        // Typing anywhere on the Library starts a search.
        search_bar.set_key_capture_widget(Some(&root));
        let search_toggle = gtk::ToggleButton::builder()
            .child(&lucide::row_icon("search"))
            .css_classes([lucide::IMAGE_BUTTON])
            .tooltip_text(client::lib_search_titles())
            .build();
        search_bar
            .bind_property("search-mode-enabled", &search_toggle, "active")
            .bidirectional()
            .sync_create()
            .build();
        // Packed inward from the right: menu, customize, sort, hidden, search.
        header.pack_end(&crate::widgets::chrome::primary_menu());
        header.pack_end(&customize);
        header.pack_end(&arrange.button);
        header.pack_end(&hidden);
        header.pack_end(&search_toggle);

        // A remembered shelf says so until the host answers.
        let banner = adw::Banner::new("");
        {
            let sender = sender.clone();
            banner.connect_button_clicked(move |_| sender.input(LibraryMsg::Pair));
        }
        let chips = gtk::Box::new(gtk::Orientation::Vertical, 0);
        chips.set_margin_top(12);
        chips.set_margin_bottom(12);
        chips.set_margin_start(tile::EDGE);
        chips.set_margin_end(tile::EDGE);
        chips.set_visible(false);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(
            &adw::Clamp::builder()
                .maximum_size(MAX_WIDTH)
                .tightening_threshold(MAX_WIDTH)
                .child(&chips)
                .build(),
        );
        content.append(&stack);
        stack.set_vexpand(true);
        root.add_top_bar(&header);
        root.add_top_bar(&search_bar);
        root.add_top_bar(&banner);
        root.add_bottom_bar(&bar);
        root.set_content(Some(&content));
        {
            let sender = sender.clone();
            store.subscribe(move |_| sender.input(LibraryMsg::Refresh));
        }
        {
            let sender = sender.clone();
            root.connect_map(move |_| sender.input(LibraryMsg::Refresh));
        }

        let sort_key = SortKey::parse(&store.settings().library_sort);
        let mut model = LibraryPage {
            store,
            identity,
            view,
            generation: 0,
            opening: Arc::default(),
            loaded: None,
            sort: sort_key,
            group: None,
            age: None,
            ages: Vec::new(),
            search: String::new(),
            columns: 4,
            canvas,
            chips_drawn: None,
            drawn: Vec::new(),
            hidden_titles: HashMap::new(),
            shelf_page: None,
            details: None,
            widgets: Widgets {
                root,
                chips,
                stack,
                banner,
                error,
                retry,
                pair,
                search_bar,
                search_entry,
                sort: arrange.sort,
                age: arrange.age,
                ages: arrange.ages,
                hidden,
                none_hidden,
            },
        };
        model.refresh();
        ComponentParts { model, widgets: () }
    }

    fn update(&mut self, msg: LibraryMsg, sender: ComponentSender<Self>) {
        let out = |o| {
            let _ = sender.output(o);
        };
        match msg {
            LibraryMsg::Refresh => self.refresh(),
            LibraryMsg::Select(key) => self.select(&key),
            LibraryMsg::Open(req) => {
                let key = self
                    .view
                    .shelves
                    .borrow()
                    .iter()
                    .find(|s| same_host(&s.req, &req) && s.req.preset == req.preset)
                    .map(|s| s.key.clone());
                match key {
                    Some(key) => self.select(&key),
                    None => {
                        return out(LibraryOutput::Toast(desktop::desktop_lib_pair_to_browse(
                            &req.host.name,
                        )))
                    }
                }
                if let Some(id) = req.launch.filter(|_| self.here()) {
                    self.play_here(id);
                }
            }
            LibraryMsg::Reload if self.view.hidden.borrow().is_some() => self.load_hidden(),
            LibraryMsg::Reload => self.load(true),
            LibraryMsg::Loaded(generation, loaded) => {
                if generation == self.generation {
                    self.loaded_step(loaded);
                }
            }
            LibraryMsg::Search(text) => {
                self.search = text;
                self.relayout();
            }
            LibraryMsg::Columns(n) => {
                if n != self.columns {
                    self.columns = n;
                    self.relayout();
                }
            }
            LibraryMsg::Sort(key) => {
                self.sort = key;
                self.store
                    .update_settings(|s| s.library_sort = key.id().to_string());
                self.relayout();
            }
            LibraryMsg::Group(by) => {
                self.group = by;
                self.relayout();
            }
            LibraryMsg::Age(limit) => {
                self.age = limit;
                self.relayout();
            }
            LibraryMsg::Play(id) if self.here() => self.play_here(id),
            LibraryMsg::Play(id) => {
                if let Some(mut req) = self.shelf().map(|s| s.req) {
                    let act = self.view.play_act(&id);
                    let launches = act != PlayAct::Desktop && id != library::DESKTOP_ID;
                    req.launch = launches.then_some(id);
                    out(connect(req));
                }
            }
            LibraryMsg::Desktop(i) => {
                let req = match i {
                    Some(i) => self.view.desktops.borrow().get(i).map(|d| d.req.clone()),
                    None => self.shelf().map(|s| s.req),
                };
                if let Some(req) = req {
                    out(connect(req));
                }
            }
            LibraryMsg::ToggleFavorite(id) => {
                if let Some(shelf) = self.shelf() {
                    let fp = shelf.req.host.pin_or_empty();
                    self.store
                        .update_settings(|s| layout::toggle_favorite(s, fp, &id));
                }
            }
            LibraryMsg::Details(id) => {
                if let Some(shelf) = self.shelf() {
                    let root = &self.widgets.root;
                    let shown = details::show(root, &self.view, &self.store, &shelf, &id);
                    self.details = shown.map(|dialog| {
                        let open = Rc::new(Cell::new(true));
                        let flag = open.clone();
                        dialog.connect_closed(move |_| flag.set(false));
                        (id, dialog, open)
                    });
                }
            }
            LibraryMsg::CopyLink(id) => match self.link(&id) {
                Some((url, _)) => {
                    if let Some(display) = gdk::Display::default() {
                        display.clipboard().set_text(&url);
                    }
                    out(LibraryOutput::Toast(client::hostcard_link_copied().into()));
                }
                None => out(LibraryOutput::Toast(client::lib_host_not_saved().into())),
            },
            LibraryMsg::Shortcut(id) => {
                if let Some((url, label)) = self.link(&id) {
                    if let Some(msg) =
                        crate::desktop::shortcuts::create(&self.widgets.root, &label, &url)
                    {
                        out(LibraryOutput::Toast(msg));
                    }
                }
            }
            LibraryMsg::EndGame(id) => self.confirm_end(&id),
            LibraryMsg::SetHidden(id, hidden) => {
                if let Some(shelf) = self.shelf() {
                    let title = HiddenTitle {
                        shelf,
                        title: self.title(&id),
                        profile_name: self.view.hides.borrow().clone().unwrap_or_default(),
                        id,
                    };
                    self.set_hidden(Box::new(title), hidden);
                }
            }
            LibraryMsg::Unhide(title) => self.set_hidden(title, false),
            LibraryMsg::HiddenSet(generation, title, hidden, outcome) => {
                let notice = outcome.notice(hidden, &title.title, &title.profile_name);
                let done = outcome == hide::Outcome::Done;
                let shown = self.shelf().is_some_and(|s| s.same_shelf(&title.shelf));
                if done && shown && generation == self.generation {
                    self.moved(&title.id, hidden);
                }
                out(match done && hidden {
                    true => LibraryOutput::Hidden(notice, title),
                    false => LibraryOutput::Toast(notice),
                });
            }
            LibraryMsg::ShowHidden(on) => self.show_hidden(on),
            LibraryMsg::HiddenListed(generation, listed) => {
                if generation == self.generation && self.view.hidden.borrow().is_some() {
                    self.hidden_listed(listed);
                }
            }
            LibraryMsg::Ended(generation, outcome, title, running) => {
                out(LibraryOutput::Toast(outcome.notice(&title)));
                if generation == self.generation {
                    self.set_running(running);
                    self.relayout();
                }
            }
            LibraryMsg::PlayedHere(generation, refused, running) => {
                if let Some(why) = refused {
                    out(LibraryOutput::Toast(why));
                }
                if generation == self.generation {
                    self.set_running(running);
                    self.relayout();
                }
            }
            LibraryMsg::Pair => {
                if let Some(shelf) = self.shelf() {
                    out(LibraryOutput::Pair(shelf.req));
                }
            }
            LibraryMsg::StreamEnded => self.ask_running(),
            LibraryMsg::FocusSearch => {
                self.widgets.search_bar.set_search_mode(true);
                self.widgets.search_entry.grab_focus();
            }
            LibraryMsg::Mock(games, art) => {
                self.generation += 1;
                self.loaded = self.shelf();
                for (id, tex) in art {
                    self.view.art.insert(id, tex);
                }
                *self.view.games.borrow_mut() = games;
                self.drawn.clear();
                self.widgets.stack.set_visible_child_name("rows");
                self.relayout();
            }
        }
    }
}

/// The pin when both have one, else the address.
fn same_host(a: &ConnectRequest, b: &ConnectRequest) -> bool {
    match (a.host.pin(), b.host.pin()) {
        (Some(x), Some(y)) => x == y,
        _ => a.host.addr == b.host.addr && a.host.port == b.host.port,
    }
}

/// A title or a desktop dials first and wakes on a known MAC: the shelf may be a memory of a
/// host that has since gone to sleep.
fn connect(req: ConnectRequest) -> LibraryOutput {
    if req.host.mac.is_empty() {
        LibraryOutput::Connect(req)
    } else {
        LibraryOutput::WakeConnect(req)
    }
}

/// The name of the profile `pick`, when its own enumerate row lets this device hide its titles.
fn hide_offer(host: &HostTarget, mgmt: u16, id: &(String, String), pick: &str) -> Option<String> {
    let pin = host.pin().and_then(crate::trust::parse_hex32);
    let listed = pf_client_core::profiles::fetch_enumerate(&host.addr, mgmt, host.port, id, pin);
    let listed = listed.ok().flatten();
    hide::offer(listed.as_deref(), Some(pick)).map(|r| r.display_name.clone())
}

/// The grid on a list `width` wide: its column count, a column's width and the gap. A row's
/// margins take [`tile::EDGE`] a side; n posters take n·`NATURAL_W` + (n−1)·`GAP` and stretch
/// into what is left. A width that holds fewer than three is a phone's: three across from
/// `MIN_W`, with `COMPACT_GAP`.
fn grid(width: i32) -> (usize, i32, i32) {
    let usable = width - 2 * tile::EDGE;
    let fit = |min: i32, gap: i32| ((usable + gap) / (min + gap)).max(1);
    let (n, gap) = match fit(poster::NATURAL_W, tile::GAP) {
        n if n >= 3 => (n, tile::GAP),
        _ => (
            fit(poster::MIN_W, tile::COMPACT_GAP).min(3),
            tile::COMPACT_GAP,
        ),
    };
    let column = ((usable - (n - 1) * gap) / n).max(poster::MIN_W);
    (n as usize, column, gap)
}

/// The rows in a scrolled window. The canvas reports its content width as the horizontal page
/// size, and the grid's columns follow it.
fn row_scroller(
    canvas: &canvas::Canvas,
    sender: &ComponentSender<LibraryPage>,
) -> gtk::ScrolledWindow {
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(canvas)
        .build();
    let (sender, last) = (sender.clone(), Cell::new(0usize));
    scrolled.hadjustment().connect_page_size_notify(move |adj| {
        let (n, _, _) = grid(adj.page_size() as i32);
        if n != last.replace(n) {
            sender.input(LibraryMsg::Columns(n));
        }
    });
    scrolled
}

fn loading_page() -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    page.set_valign(gtk::Align::Center);
    let spinner = adw::Spinner::new();
    spinner.set_size_request(32, 32);
    page.append(&spinner);
    page.append(
        &gtk::Label::builder()
            .label(client::lib_loading())
            .css_classes(["dim-label"])
            .build(),
    );
    page
}

/// Why a shelf did not load, and the next move, in the player's words. It is a status page's
/// description, which is markup, so the host's name arrives escaped.
fn failure(e: &LibraryError, host: &str) -> glib::GString {
    glib::markup_escape_text(&match e {
        LibraryError::PinMismatch => desktop::desktop_lib_failed_pin(host),
        LibraryError::NotPaired => desktop::desktop_lib_failed_not_paired(host),
        LibraryError::HostNeedsUpdate => pf_l10n::host::reject_host_needs_update().into(),
        LibraryError::Http(code) => desktop::desktop_lib_failed_http(host, code),
        LibraryError::Unreachable(_)
        | LibraryError::Timeout(_)
        | LibraryError::BadReply(_)
        | LibraryError::Tls(_)
        | LibraryError::Identity(_) => desktop::desktop_lib_failed_unreachable(host),
    })
}

fn status_page(
    mark: &str,
    title: &str,
    description: Option<&str>,
    (label, pressed): (&str, impl Fn() + 'static),
) -> adw::StatusPage {
    let page = adw::StatusPage::builder()
        .icon_name(lucide::icon_name(mark))
        .title(title)
        .build();
    page.set_description(description);
    let button = gtk::Button::builder()
        .label(label)
        .css_classes(["pill", "suggested-action"])
        .halign(gtk::Align::Center)
        .build();
    button.connect_clicked(move |_| pressed());
    page.set_child(Some(&button));
    page
}

/// A title's menu rows, each taking the title's id: one set for the page, not one per poster.
fn title_actions(sender: &ComponentSender<LibraryPage>) -> gio::SimpleActionGroup {
    let group = gio::SimpleActionGroup::new();
    type Act = (&'static str, fn(String) -> LibraryMsg);
    let acts: [Act; 7] = [
        ("play", LibraryMsg::Play),
        ("favorite", LibraryMsg::ToggleFavorite),
        ("details", LibraryMsg::Details),
        ("copy-link", LibraryMsg::CopyLink),
        ("end-game", LibraryMsg::EndGame),
        ("hide", |id| LibraryMsg::SetHidden(id, true)),
        ("show", |id| LibraryMsg::SetHidden(id, false)),
    ];
    for (name, msg) in acts {
        let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
        let sender = sender.clone();
        action.connect_activate(move |_, v| {
            if let Some(id) = v.and_then(|v| v.str()) {
                sender.input(msg(id.to_string()));
            }
        });
        group.add_action(&action);
    }
    group
}

/// The header's Sort and group button, and what the page changes about it later.
struct Arrange {
    button: gtk::MenuButton,
    actions: gio::SimpleActionGroup,
    sort: gio::SimpleAction,
    age: gio::SimpleAction,
    ages: gio::Menu,
}

/// The `library.age` action's value for no limit.
const ANY_AGE: &str = "any";

/// A menu section whose rows each set `action` to their id.
fn choices<'a>(action: &str, items: impl IntoIterator<Item = (&'a str, String)>) -> gio::Menu {
    let m = gio::Menu::new();
    for (id, label) in items {
        let item = gio::MenuItem::new(Some(&label), None);
        item.set_action_and_target_value(Some(action), Some(&id.to_variant()));
        m.append_item(&item);
    }
    m
}

/// The Age rating submenu over `limits`; none when no title of the shelf has a rating.
fn fill_ages(ages: &gio::Menu, limits: &[AgeRating]) {
    ages.remove_all();
    if limits.is_empty() {
        return;
    }
    let any = (ANY_AGE, library::age_label(None));
    let rated = (limits.iter()).map(|r| (r.name(), library::age_label(Some(*r))));
    let menu = choices("library.age", std::iter::once(any).chain(rated));
    ages.append_submenu(Some(client::lib_age_rating()), &menu);
}

/// Sort, Group and Age rating. The sort is the shared `library_sort`.
fn arrange_menu(store: &Store, sender: &ComponentSender<LibraryPage>) -> Arrange {
    let stateful = |name: &str, at: &str, apply: Box<dyn Fn(&str)>| {
        let a =
            gio::SimpleAction::new_stateful(name, Some(glib::VariantTy::STRING), &at.to_variant());
        a.connect_change_state(move |a, v| {
            if let Some(id) = v.and_then(|v| v.str()) {
                a.set_state(&id.to_variant());
                apply(id);
            }
        });
        a
    };
    let sort = stateful(
        "sort",
        SortKey::parse(&store.settings().library_sort).id(),
        Box::new({
            let sender = sender.clone();
            move |id| sender.input(LibraryMsg::Sort(SortKey::parse(id)))
        }),
    );
    let group = stateful(
        "group",
        "none",
        Box::new({
            let sender = sender.clone();
            move |id| {
                sender.input(LibraryMsg::Group(match id {
                    "platform" => Some(GroupBy::Platform),
                    "store" => Some(GroupBy::Store),
                    _ => None,
                }))
            }
        }),
    );
    let age = stateful(
        "age",
        ANY_AGE,
        Box::new({
            let sender = sender.clone();
            move |id| sender.input(LibraryMsg::Age(AgeRating::parse(id)))
        }),
    );
    let sorts = SortKey::ALL.iter().map(|k| (k.id(), k.label().into()));
    let groups = [
        ("none", client::lib_group_none().into()),
        ("platform", client::lib_group_platform().into()),
        ("store", client::lib_group_store().into()),
    ];
    let ages = gio::Menu::new();
    let menu = gio::Menu::new();
    menu.append_section(Some(client::lib_sort()), &choices("library.sort", sorts));
    menu.append_section(Some(client::lib_group()), &choices("library.group", groups));
    menu.append_section(None, &ages);
    let button = gtk::MenuButton::builder()
        .child(&lucide::row_icon("arrow-up-down"))
        .css_classes([lucide::IMAGE_BUTTON])
        .menu_model(&menu)
        .tooltip_text(client::lib_sort_group())
        .build();
    let actions = gio::SimpleActionGroup::new();
    actions.add_action(&sort);
    actions.add_action(&group);
    actions.add_action(&age);
    Arrange {
        button,
        actions,
        sort,
        age,
        ages,
    }
}

impl LibraryPage {
    /// The shelf on screen is this device's own host.
    fn here(&self) -> bool {
        (self.shelf()).is_some_and(|s| {
            (s.req.host.pin()).is_some_and(pf_client_core::trust::local::is_this_device)
        })
    }

    /// Ask this device's own host to start title `id` on its own screen, on a worker. Why it did
    /// not, and what the host has up then, come back as [`LibraryMsg::PlayedHere`].
    fn play_here(&self, id: String) {
        let Some(shelf) = self.shelf() else {
            return;
        };
        let Some(pin) = shelf.req.host.pin().and_then(crate::trust::parse_hex32) else {
            return;
        };
        let (sender, identity) = (self.view.sender.clone(), self.identity.clone());
        let generation = self.generation;
        let (addr, mgmt, port) = (shelf.req.host.addr, shelf.mgmt_port, shelf.req.host.port);
        std::thread::Builder::new()
            .name("punktfunk-local-launch".into())
            .spawn(move || {
                let answer = library::launch_local(mgmt, port, &identity, pin, &id);
                tracing::info!(app = %id, ?answer, "local launch");
                let running = library::fetch_running(&addr, mgmt, port, &identity, Some(pin));
                let _ = sender.send(LibraryMsg::PlayedHere(
                    generation,
                    answer.refusal(),
                    running,
                ));
            })
            .expect("spawn local-launch thread");
    }

    fn shelf(&self) -> Option<Shelf> {
        let selected = self.view.selected.borrow().clone()?;
        self.view
            .shelves
            .borrow()
            .iter()
            .find(|s| s.key == selected)
            .cloned()
    }

    /// Re-read the shelves, the desktops and the favorites. A changed shelf loads once on screen.
    fn refresh(&mut self) {
        let (shelves, desktops) = self.shelves();
        let settings = self.store.settings().clone();
        let remembered = settings
            .extra
            .get(SHELF_KEY)
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let fallback = {
            let known = self.store.hosts();
            pf_client_core::start::default_host(&settings, &known)
                .and_then(|i| known.hosts[i].id.clone())
        };
        let current = self.view.selected.borrow().clone();
        let pick = [current, remembered, fallback]
            .into_iter()
            .flatten()
            .find(|k| shelves.iter().any(|s| &s.key == k))
            .or_else(|| shelves.first().map(|s| s.key.clone()));
        *self.view.shelves.borrow_mut() = shelves;
        *self.view.desktops.borrow_mut() = desktops;
        *self.view.selected.borrow_mut() = pick.clone();
        // The buttons in a title's details act on the selected shelf.
        if let Some(loaded) = &self.loaded {
            if self.shelf().is_none_or(|s| !s.same_shelf(loaded)) {
                self.close_details();
            }
        }
        *self.view.favorites.borrow_mut() = self
            .shelf()
            .map(|s| layout::favorites(&settings, s.req.host.pin_or_empty()))
            .unwrap_or_default();
        self.sort = SortKey::parse(&settings.library_sort);
        self.widgets.sort.set_state(&self.sort.id().to_variant());
        self.draw_chips();
        match pick {
            None => {
                // The last shelf's load and watch end with it.
                self.generation += 1;
                self.opening.store(self.generation, Ordering::Relaxed);
                self.loaded = None;
                self.widgets.banner.set_revealed(false);
                self.widgets.stack.set_visible_child_name("nohost");
            }
            // Only a shelf on screen loads: a load can wake the host.
            Some(_) if self.loaded != self.shelf() => {
                if self.widgets.root.is_mapped() {
                    self.load(false);
                }
            }
            Some(_) => self.relayout(),
        }
    }

    /// A shelf per host that lists its games ([`crate::trust::KnownHost::answers`]), then one per
    /// preset it pins; a desktop per such host. This device's own host has its shelf alone:
    /// nothing streams it.
    fn shelves(&self) -> (Vec<Shelf>, Vec<Desktop>) {
        let presets = self.store.presets();
        let (mut shelves, mut desktops) = (Vec::new(), Vec::new());
        for k in self.store.hosts().hosts.iter().filter(|k| k.answers()) {
            let local = pf_client_core::trust::local::is_this_device(&k.fp_hex);
            let req = ConnectRequest {
                host: HostTarget::from(k),
                ..ConnectRequest::default()
            };
            let shelf = |key: String, label: String, req: ConnectRequest| Shelf {
                key,
                host: HostRef::of(k),
                label,
                os: k.os.clone(),
                req,
                mgmt_port: k.mgmt_port.unwrap_or(library::DEFAULT_MGMT_PORT),
                profile: k.profile.as_ref().map(|p| p.id.clone()),
            };
            let key = layout::shelf_key(&req.host, None);
            shelves.push(shelf(key, k.name.clone(), req.clone()));
            if local {
                continue;
            }
            for p in k
                .pinned_presets
                .iter()
                .filter_map(|id| presets.presets.iter().find(|p| &p.id == id))
            {
                let mut pinned = req.clone();
                pinned.preset = Some(p.id.clone());
                shelves.push(shelf(
                    layout::shelf_key(&req.host, Some(&p.id)),
                    format!("{} \u{b7} {}", k.name, p.name),
                    pinned,
                ));
            }
            desktops.push(Desktop {
                name: k.name.clone(),
                os: k.os.clone(),
                req,
            });
        }
        (shelves, desktops)
    }

    fn select(&mut self, key: &str) {
        if self.loaded.as_ref().is_some_and(|s| s.key == key) {
            return;
        }
        *self.view.selected.borrow_mut() = Some(key.to_string());
        // The write notifies the store's listeners, and this page refreshes from there.
        let key = key.to_string();
        self.store.update_settings(|s| {
            s.extra.insert(SHELF_KEY.into(), key.into());
        });
        self.refresh();
    }

    /// Open the shelf in core off the main thread, the disk catalog first. With Auto-wake a
    /// sleeping host is woken and asked until it answers. A host that never answers keeps the
    /// remembered shelf and says so; only a first visit lands on the error page. The worker then
    /// watches the host's library and sends its catalog again after each change. A newer load
    /// ends the worker of this one.
    fn load(&mut self, forced: bool) {
        let Some(shelf) = self.shelf() else {
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        self.opening.store(generation, Ordering::Relaxed);
        if self.loaded.as_ref() != Some(&shelf) {
            self.clear_for(&shelf);
        } else if forced {
            self.widgets.stack.set_visible_child_name("loading");
            self.widgets.banner.set_revealed(false);
        }
        self.loaded = Some(shelf.clone());
        if crate::shots::shot_scene().is_some() {
            return;
        }
        let wake = self.store.settings().auto_wake;
        let (sender, opening) = (self.view.sender.clone(), self.opening.clone());
        let (identity, host, mgmt) = (self.identity.clone(), shelf.req.host, shelf.mgmt_port);
        let pin = host.pin().and_then(crate::trust::parse_hex32);
        let profile = shelf.profile;
        std::thread::Builder::new()
            .name("punktfunk-library".into())
            .spawn(move || {
                let mine = || opening.load(Ordering::Relaxed) == generation;
                let send = |l| mine() && sender.send(LibraryMsg::Loaded(generation, l)).is_ok();
                let running =
                    || library::fetch_running(&host.addr, mgmt, host.port, &identity, pin);
                let mut open = true;
                let seq = library::open_shelf(&host, profile.as_deref(), &identity, wake, |step| {
                    open = match step {
                        ShelfStep::Cached(games) => send(Loaded::Cached(games.to_vec())),
                        ShelfStep::Waking => mine(),
                        ShelfStep::Live(games) => send(Loaded::Fetched(Ok(games.to_vec()))),
                        ShelfStep::Running(games) => send(Loaded::Running(games.to_vec())),
                        // A shelf that did not load reads what the host has up all the same.
                        ShelfStep::Offline(e) | ShelfStep::Failed(e) => {
                            send(Loaded::Fetched(Err(e.clone())))
                                && send(Loaded::Running(running()))
                        }
                    };
                    open
                });
                if let Some(pick) = profile.as_deref().filter(|_| open) {
                    send(Loaded::Hides(hide_offer(&host, mgmt, &identity, pick)));
                }
                let Some(since) = seq.filter(|_| open) else {
                    return;
                };
                let profile = profile.as_deref();
                library::watch_shelf(&host, profile, &identity, since, mine, |games| {
                    send(Loaded::Changed(games.to_vec()))
                });
            })
            .expect("spawn library thread");
    }

    /// Ask the host of the shelf on screen again what it has up, on a worker: a title left
    /// running there can be resumed.
    fn ask_running(&self) {
        let Some(shelf) = self.loaded.clone() else {
            return;
        };
        let (sender, identity, generation) = (
            self.view.sender.clone(),
            self.identity.clone(),
            self.generation,
        );
        let (host, mgmt) = (shelf.req.host, shelf.mgmt_port);
        std::thread::Builder::new()
            .name("punktfunk-running".into())
            .spawn(move || {
                let pin = host.pin().and_then(crate::trust::parse_hex32);
                let running = library::fetch_running(&host.addr, mgmt, host.port, &identity, pin);
                let _ = sender.send(LibraryMsg::Loaded(generation, Loaded::Running(running)));
            })
            .expect("spawn running thread");
    }

    fn close_details(&mut self) {
        if let Some((_, dialog, open)) = self.details.take() {
            if open.get() {
                dialog.close();
            }
        }
    }

    /// Another shelf takes the page: it plays as its own profile, asked anew, and the titles,
    /// the running set and the posters of the one before go.
    fn clear_for(&mut self, shelf: &Shelf) {
        *self.view.hidden.borrow_mut() = None;
        *self.view.hides.borrow_mut() = None;
        self.hidden_titles.clear();
        self.shelf_page = None;
        self.widgets.hidden.set_active(false);
        self.widgets.hidden.set_visible(false);
        self.view.games.borrow_mut().clear();
        self.view.running.borrow_mut().clear();
        self.view
            .art
            .reset(Some(shelf.req.host.api(&self.identity)));
        self.widgets.stack.set_visible_child_name("loading");
        self.widgets.banner.set_revealed(false);
    }

    fn loaded_step(&mut self, loaded: Loaded) {
        let w = &self.widgets;
        // While the hidden titles show, the shelf's own page waits behind them.
        let page = |name: &str, waiting: &mut Option<glib::GString>| match waiting {
            Some(waiting) => *waiting = name.into(),
            None => w.stack.set_visible_child_name(name),
        };
        match loaded {
            Loaded::Cached(games) => {
                w.banner.set_button_label(None);
                w.banner.set_title(client::lib_stale_checking());
                w.banner.set_revealed(true);
                *self.view.games.borrow_mut() = games;
                self.drawn.clear();
                page("rows", &mut self.shelf_page);
            }
            Loaded::Fetched(Ok(games)) => {
                w.banner.set_revealed(false);
                *self.view.games.borrow_mut() = games;
                self.view.art.host_answered();
                self.drawn.clear();
                page("rows", &mut self.shelf_page);
            }
            // Rows hold indexes into the list, so they are drawn again; the canvas keeps the
            // scroll and the focused title. The details of a title that left close.
            Loaded::Changed(games) => {
                let shown = self.details.as_ref().map(|(id, ..)| id);
                if shown.is_some_and(|id| !games.iter().any(|g| &g.id == id)) {
                    self.close_details();
                }
                *self.view.games.borrow_mut() = games;
                self.drawn.clear();
            }
            Loaded::Hides(name) => {
                w.hidden.set_visible(name.is_some());
                match &name {
                    Some(name) => w
                        .hidden
                        .set_tooltip_text(Some(&client::lib_hidden_for(name))),
                    None => w.hidden.set_active(false),
                }
                *self.view.hides.borrow_mut() = name;
            }
            Loaded::Fetched(Err(e)) => {
                tracing::info!(error = %e, "library not fetched");
                let name = self.shelf().map(|s| s.req.host.name).unwrap_or_default();
                let pair = matches!(e, LibraryError::PinMismatch | LibraryError::NotPaired);
                if self.view.games.borrow().is_empty() && self.shelf_page.is_none() {
                    w.error.set_description(Some(&failure(&e, &name)));
                    w.retry.set_visible(!pair);
                    w.pair.set_visible(pair);
                    w.stack.set_visible_child_name("error");
                } else {
                    w.banner.set_title(if pair {
                        desktop::desktop_lib_stale_unpaired()
                    } else {
                        client::lib_stale_offline()
                    });
                    w.banner
                        .set_button_label(pair.then_some(client::lib_pair_again()));
                    w.banner.set_revealed(true);
                }
            }
            Loaded::Running(games) => self.set_running(games),
        }
        self.relayout();
    }

    /// The chip bar: one chip per shelf, shown with more than one. Rebuilt only when the shelves
    /// or the selection moved, so a store write mid-click keeps the chip under the pointer.
    fn draw_chips(&mut self) {
        let shelves: Vec<(String, String)> = self
            .view
            .shelves
            .borrow()
            .iter()
            .map(|s| (s.key.clone(), s.label.clone()))
            .collect();
        let next = (shelves, self.view.selected.borrow().clone());
        if self.chips_drawn.as_ref() == Some(&next) {
            return;
        }
        let holder = &self.widgets.chips;
        while let Some(c) = holder.first_child() {
            holder.remove(&c);
        }
        holder.set_visible(next.0.len() > 1);
        if next.0.len() > 1 {
            holder.append(&tile::chips(&self.view));
        }
        self.chips_drawn = Some(next);
    }

    fn set_running(&mut self, games: Vec<RunningGame>) {
        self.drawn.clear();
        *self.view.running.borrow_mut() = library::by_title(games);
    }

    /// The menu offers the limits the shelf's titles call for. A limit it no longer offers is
    /// lifted, or the shelf would stay narrowed with nothing to widen it.
    fn offer_ages(&mut self) {
        let limits = library::age_limits(&self.view.games.borrow());
        if limits == self.ages {
            return;
        }
        fill_ages(&self.widgets.ages, &limits);
        if self.age.is_some_and(|a| !limits.contains(&a)) {
            self.age = None;
            self.widgets.age.set_state(&ANY_AGE.to_variant());
        }
        self.ages = limits;
    }

    /// The rows for the shelf as it stands. This device's own host leads its grid with no
    /// desktop and no Running row: its titles are played, never resumed.
    fn relayout(&mut self) {
        let started = std::time::Instant::now();
        let sections = layout::sections(&self.store.settings().library_sections);
        self.view.here.set(self.here());
        self.offer_ages();
        let view = Rc::clone(&self.view);
        let rows = if let Some(hidden) = view.hidden.borrow().as_deref() {
            let name = view.hides.borrow().clone().unwrap_or_default();
            let heading = client::lib_hidden_for(&name);
            rows::hidden(hidden, self.sort, &self.search, self.columns, heading)
        } else {
            let (games, favorites) = (view.games.borrow(), view.favorites.borrow());
            rows::rows(&rows::Layout {
                games: &games,
                sections: &sections,
                favorites: &favorites,
                resumable: &match view.here.get() {
                    true => Vec::new(),
                    false => library::resumable_ids(&view.running.borrow()),
                },
                sort: self.sort,
                group: self.group,
                age: self.age,
                search: &self.search,
                columns: self.columns,
                desktops: (view.desktops.borrow().iter())
                    .map(|d| {
                        let key = d.req.card_key();
                        format!("{}\0{}\0{}", key.as_str(), d.name, d.os)
                    })
                    .collect(),
                own_desktop: !view.here.get(),
            })
        };
        let built = started.elapsed().as_secs_f64() * 1000.0;
        self.view.columns.set(self.columns);
        let changed = rows != self.drawn;
        if changed {
            self.canvas.set_rows(rows.clone());
        }
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        tracing::debug!(rows = rows.len(), changed, built, ms, "library laid out");
        self.drawn = rows;
    }

    /// Title `id`'s name: on the shelf, on the hidden list, or hidden from here.
    fn title(&self, id: &str) -> String {
        let find = |games: &[GameEntry]| games.iter().find(|g| g.id == id).map(|g| g.title.clone());
        find(&self.view.games.borrow())
            .or_else(|| self.view.with_titles(find))
            .or_else(|| self.hidden_titles.get(id).map(|g| g.title.clone()))
            .unwrap_or_else(|| id.to_string())
    }

    /// `shelf`'s profile, and its host as this device reaches its management lane.
    fn shelf_api(&self, shelf: Shelf) -> Option<(String, library::HostApi)> {
        let profile = shelf.profile?;
        let pin = shelf.req.host.pin().and_then(crate::trust::parse_hex32);
        let (addr, port) = (&shelf.req.host.addr, shelf.req.host.port);
        let api = library::HostApi::new(addr, shelf.mgmt_port, port, &self.identity, pin);
        Some((profile, api))
    }

    /// Hide (`hidden`) or show `title` for its shelf's profile, on a worker. The host's answer
    /// comes back as [`LibraryMsg::HiddenSet`].
    fn set_hidden(&self, title: Box<HiddenTitle>, hidden: bool) {
        let Some((profile, api)) = self.shelf_api(title.shelf.clone()) else {
            return;
        };
        let (sender, generation) = (self.view.sender.clone(), self.generation);
        std::thread::Builder::new()
            .name("punktfunk-hide".into())
            .spawn(move || {
                let outcome = hide::set_hidden(&api, &profile, &title.id, hidden);
                let _ = sender.send(LibraryMsg::HiddenSet(generation, title, hidden, outcome));
            })
            .expect("spawn hide thread");
    }

    /// The host took title `id` off the shelf (`hidden`) or gave it back. The shelf, the hidden
    /// list and the cached catalog follow, with no new fetch.
    fn moved(&mut self, id: &str, hidden: bool) {
        let back = if hidden {
            let mut games = self.view.games.borrow_mut();
            if let Some(at) = games.iter().position(|g| g.id == id) {
                self.hidden_titles.insert(id.into(), games.remove(at));
            }
            None
        } else {
            if let Some(list) = self.view.hidden.borrow_mut().as_mut() {
                list.retain(|g| g.id != id);
            }
            let back = self.hidden_titles.remove(id);
            let mut games = self.view.games.borrow_mut();
            if let Some(g) = back.clone().filter(|_| !games.iter().any(|g| g.id == id)) {
                games.push(g);
            }
            back
        };
        if let Some(shelf) = self.shelf() {
            if let Some(fp) = shelf.req.host.pin() {
                let profile = shelf.profile.as_deref();
                pf_client_core::library_cache::note_hidden(fp, profile, id, back.as_ref());
            }
        }
        if self
            .view
            .hidden
            .borrow()
            .as_ref()
            .is_some_and(Vec::is_empty)
        {
            self.widgets.stack.set_visible_child_name("nohidden");
        }
        self.drawn.clear();
        self.relayout();
    }

    /// Show what the shelf's profile hides in the shelf's place (`on`), asked of the host now,
    /// or the shelf again.
    fn show_hidden(&mut self, on: bool) {
        if on == self.view.hidden.borrow().is_some() {
            return;
        }
        let name = self.view.hides.borrow().clone();
        match (on, name) {
            (true, Some(name)) => {
                let none = &self.widgets.none_hidden;
                none.set_title(&client::lib_hidden_for(&name));
                let said = glib::markup_escape_text(&client::lib_hidden_none(&name));
                none.set_description(Some(&said));
                self.shelf_page = self.widgets.stack.visible_child_name();
                *self.view.hidden.borrow_mut() = Some(Vec::new());
                self.load_hidden();
            }
            (true, None) => self.widgets.hidden.set_active(false),
            (false, _) => {
                *self.view.hidden.borrow_mut() = None;
                if let Some(page) = self.shelf_page.take() {
                    self.widgets.stack.set_visible_child_name(&page);
                }
            }
        }
        self.drawn.clear();
        self.relayout();
    }

    /// Ask the host what the shelf's profile hides, on a worker.
    fn load_hidden(&mut self) {
        let Some((profile, api)) = self.shelf().and_then(|s| self.shelf_api(s)) else {
            return;
        };
        self.widgets.stack.set_visible_child_name("loading");
        let (sender, generation) = (self.view.sender.clone(), self.generation);
        std::thread::Builder::new()
            .name("punktfunk-hidden".into())
            .spawn(move || {
                let listed = hide::fetch_hidden_from(&api, &profile);
                let _ = sender.send(LibraryMsg::HiddenListed(generation, listed));
            })
            .expect("spawn hidden-list thread");
    }

    fn hidden_listed(&mut self, listed: Result<Vec<GameEntry>, LibraryError>) {
        let w = &self.widgets;
        match listed {
            Ok(games) => {
                let known = games.iter().map(|g| (g.id.clone(), g.clone()));
                self.hidden_titles.extend(known);
                let page = if games.is_empty() { "nohidden" } else { "rows" };
                *self.view.hidden.borrow_mut() = Some(games);
                w.stack.set_visible_child_name(page);
            }
            Err(e) => {
                tracing::info!(error = %e, "hidden titles not fetched");
                let name = self.shelf().map(|s| s.req.host.name).unwrap_or_default();
                w.error.set_description(Some(&failure(&e, &name)));
                w.retry.set_visible(true);
                w.pair.set_visible(false);
                w.stack.set_visible_child_name("error");
            }
        }
        self.drawn.clear();
        self.relayout();
    }

    /// A title's `punktfunk://` link and a launcher label for it. A pinned shelf's preset rides
    /// the link: copying off that shelf is pressing its card and picking the title.
    fn link(&self, id: &str) -> Option<(String, String)> {
        let shelf = self.shelf()?;
        let url = pf_client_core::deeplink::saved_host_link(
            &self.store.hosts(),
            shelf.req.host.asked(),
            &shelf.req.host.addr,
            shelf.req.host.port,
            shelf.req.preset.as_deref(),
            Some(id),
        )?;
        Some((url, client::lib_shortcut_label(self.title(id), shelf.label)))
    }

    /// Ending a game can lose unsaved progress, so it asks first. The game ends on the seat of
    /// the profile [`Store::seat_profile`] names once the answer is in.
    fn confirm_end(&self, id: &str) {
        let Some(shelf) = self.shelf() else {
            return;
        };
        let title = self.title(id);
        let dialog = adw::AlertDialog::new(
            Some(&client::lib_end_game_confirm_title(&title)),
            Some(client::lib_end_game_confirm_body()),
        );
        dialog.add_responses(&[
            ("cancel", common::common_cancel()),
            ("end", client::lib_end_game()),
        ]);
        dialog.set_response_appearance("end", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let (sender, id, identity, generation) = (
            self.view.sender.clone(),
            id.to_string(),
            self.identity.clone(),
            self.generation,
        );
        let store = self.store.clone();
        dialog.connect_response(Some("end"), move |_, _| {
            let profile = store.seat_profile(&shelf.req.host);
            let (sender, id, identity, title) =
                (sender.clone(), id.clone(), identity.clone(), title.clone());
            let (addr, port) = (shelf.req.host.addr.clone(), shelf.mgmt_port);
            let stream_port = shelf.req.host.port;
            let pin = shelf.req.host.pin().and_then(crate::trust::parse_hex32);
            std::thread::Builder::new()
                .name("punktfunk-endgame".into())
                .spawn(move || {
                    let profile = profile.as_deref();
                    let outcome =
                        library::end_game(&addr, port, stream_port, &identity, pin, &id, profile);
                    let running = library::fetch_running(&addr, port, stream_port, &identity, pin);
                    let _ = sender.send(LibraryMsg::Ended(generation, outcome, title, running));
                })
                .expect("spawn end-game thread");
        });
        dialog.present(Some(&self.widgets.root));
    }
}

#[cfg(test)]
mod tests {
    use super::{failure, grid, ConnectRequest, HostRef, LibraryError, Shelf};

    /// The details stay open over a new address, and close for another host, pinned preset or
    /// profile.
    #[test]
    fn a_new_address_is_the_same_shelf() {
        let den = Shelf {
            key: "den".into(),
            host: HostRef {
                id: Some("den".into()),
                addr: "10.0.0.2".into(),
                port: 9777,
            },
            label: "Den".into(),
            os: String::new(),
            req: ConnectRequest::default(),
            mgmt_port: 0,
            profile: None,
        };
        let mut moved = den.clone();
        moved.host.addr = "10.0.0.3".into();
        moved.req.host.addr = "10.0.0.3".into();
        assert!(den.same_shelf(&moved));
        for key in ["desk", "den/work"] {
            let other = Shelf {
                key: key.into(),
                ..den.clone()
            };
            assert!(!den.same_shelf(&other), "{key}");
        }
        let other = Shelf {
            profile: Some("anna".into()),
            ..den.clone()
        };
        assert!(!den.same_shelf(&other));
    }

    /// A host's name reaches the error page as text, not as markup.
    #[test]
    fn a_failure_escapes_the_host_name() {
        let said = failure(&LibraryError::NotPaired, "<b>Den</b> & co");
        assert!(said.contains("&lt;b&gt;Den&lt;/b&gt; &amp; co"));
        assert!(!said.contains('<'));
    }

    /// A row of n tiles is n·150 plus n−1 gaps of 16 plus [`tile::EDGE`] each side, and must
    /// fit. Below three of those, a phone's width holds three from 100 with gaps of 12.
    #[test]
    fn columns_fit_the_width() {
        for n in 3..12usize {
            let need = (n * 150 + (n - 1) * 16 + 24) as i32;
            assert_eq!(grid(need), (n, 150, 16));
            assert_eq!(grid(need - 1).0, (n - 1).max(3));
        }
        assert_eq!(grid(360), (3, 104, 12), "three across the narrowest window");
        assert_eq!(grid(348), (3, 100, 12));
        assert_eq!(grid(347).0, 2);
        for width in 348..2400 {
            let (n, column, gap) = grid(width);
            let n = n as i32;
            assert!(
                n * column + (n - 1) * gap <= width - 24,
                "{width} overflows"
            );
        }
    }
}
