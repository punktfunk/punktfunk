//! The hosts page: saved hosts as cards in the device's order and bands, the hosts on this
//! network below them, and each saved host's page one ⓘ away
//! (design/linux-client-overhaul.md §2.2–2.4). Cards are built from [`model`] values; a build
//! equal to the last redraws nothing, so an open menu survives an unchanged probe sweep. What
//! an advert or a probe teaches is written when it arrives, never while drawing. Actions leave
//! as typed [`HostsOutput`]s.

mod card;
mod detail;
mod dialogs;
mod form;
mod model;
pub mod picture;
pub mod speed;

use crate::discovery::{self, Adverts, DiscoveryEvent};
use crate::store::{Changed, Store};
use crate::trust::{self, HostEdit, KnownHost, KnownHosts, Settings};
use crate::widgets::lucide;
use adw::prelude::*;
pub(crate) use card::{host_face, os_icon_name};
use gtk::{gio, glib};
pub use model::Phase;
use model::{Band, CardModel, Live, Preset, Status};
use pf_client_core::connect::CardKey;
use pf_client_core::display_targets::{self, Pick};
use pf_client_core::{host_list, host_order};
use pf_l10n::{client, desktop};
use relm4::prelude::*;
use std::collections::HashMap;
use std::rc::Rc;

pub use pf_client_core::connect::ConnectRequest;

/// How long the Rescan button rests after a press while the browse re-queries, as Apple's does.
const RESCAN_SETTLE: std::time::Duration = std::time::Duration::from_millis(1500);

/// Which saved record an act is about: its stable id, with `addr:port` behind it for a
/// record older than ids. Never a fingerprint, which an unpaired record leaves empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostRef {
    pub id: Option<String>,
    pub addr: String,
    pub port: u16,
}

impl HostRef {
    pub fn of(k: &KnownHost) -> HostRef {
        HostRef {
            id: k.id.clone(),
            addr: k.addr.clone(),
            port: k.port,
        }
    }

    pub fn index(&self, known: &KnownHosts) -> Option<usize> {
        known.index_of_card(self.id.as_deref(), &self.addr, self.port)
    }
}

/// What a card or a host page asks for. One set, so the two can never offer different acts.
#[derive(Debug)]
pub enum Act {
    Connect(ConnectRequest),
    WakeConnect(ConnectRequest),
    Library(ConnectRequest),
    Pair(ConnectRequest),
    SpeedTest(ConnectRequest),
    SwitchProfile(ConnectRequest),
    SendLogs(ConnectRequest),
    /// End the stream from the host of this [`ConnectRequest::card_key`].
    Disconnect(CardKey),
    /// One of the host's own actions (`design/host-actions.md` §7); `danger` asks first.
    HostAction {
        req: ConnectRequest,
        action_id: String,
        label: String,
        danger: bool,
    },
    /// Write a Screen row's pick on the host; `label` is the row's name, for a refusal's toast.
    Screen {
        req: ConnectRequest,
        pick: Pick,
        label: String,
    },
    Wake {
        mac: Vec<String>,
        addr: String,
    },
    CopyLink {
        host: HostRef,
        preset: Option<String>,
    },
    CreateShortcut {
        host: HostRef,
        preset: Option<String>,
    },
    Details(HostRef),
    Unpin {
        host: HostRef,
        preset_id: String,
    },
    Toast(String),
}

pub struct HostsInit {
    pub store: Rc<Store>,
    /// This device, for the management API a card's profile picture comes from.
    pub identity: (String, String),
    /// The window's navigation, which host pages push onto.
    pub nav: adw::NavigationView,
    pub views: adw::ViewStack,
    pub narrow: adw::Breakpoint,
}

pub struct HostsPage {
    store: Rc<Store>,
    identity: (String, String),
    nav: adw::NavigationView,
    sender: relm4::Sender<HostsMsg>,
    adverts: Adverts,
    /// The live adverts as the next sweep asks them. Rewritten on every rebuild.
    swept_adverts: Rc<std::cell::RefCell<Adverts>>,
    /// Who answered the last sweep as themselves.
    presence: trust::Presence,
    /// This device's sessions, by card key.
    sessions: HashMap<CardKey, Phase>,
    /// What is on screen; a build equal to it redraws nothing.
    drawn: Option<(Vec<Band>, Vec<CardModel>, Vec<Preset>)>,
    detail: Option<detail::DetailPage>,
    widgets: PageWidgets,
    /// Forces the mDNS browse to re-query (the header's Refresh button). `None` only if the
    /// browse never started — the button then just re-renders.
    rescan: Option<discovery::Rescan>,
}

struct PageWidgets {
    stack: gtk::Stack,
    banner: adw::Banner,
    saved: gtk::Box,
    /// Shown with the discovered cards only, as the other clients do: no section stands empty
    /// once every live host is saved.
    disc_heading: gtk::Label,
    discovered: gtk::FlowBox,
    rescan_btn: gtk::Button,
    arrange: gtk::MenuButton,
    sort: gio::SimpleAction,
    group: gio::SimpleAction,
}

#[derive(Debug)]
pub enum HostsMsg {
    /// An mDNS advert came or went (also the CI scenes' injection path).
    Discovery(DiscoveryEvent),
    /// Re-render: the store changed, or the console handed the window back.
    Refresh,
    /// Re-query mDNS *and* re-render — the header's Refresh button. After a while `mdns-sd`
    /// re-queries about once an hour, so a host that appeared since needs an actual query.
    Rescan,
    /// A completed reachability sweep.
    Probed(trust::Presence),
    /// This device's session with the card of `ConnectRequest::card_key`; `None` when it
    /// ended.
    SetSession(CardKey, Option<Phase>),
    ShowError(String),
    ClearError,
    ShowAddHost,
    /// A host page was popped off the navigation.
    DetailClosed,
    /// A screen pick came back: redraw the host page's Screen rows from the cache.
    ScreenWritten,
    Act(Act),
}

#[derive(Debug)]
pub enum HostsOutput {
    Connect(ConnectRequest),
    /// End the stream from this card key's host.
    Disconnect(CardKey),
    /// A one-line confirmation for the window's toast overlay.
    Toast(String),
    /// A `punktfunk://` link, or an invite's web address, pasted into the Add form.
    Link(String),
    WakeConnect(ConnectRequest),
    Pair(ConnectRequest),
    SpeedTest(ConnectRequest),
    Library(ConnectRequest),
    SwitchProfile(ConnectRequest),
    /// With the management port the request's host carries: a card's is its advert's, else
    /// its record's.
    SendLogs(ConnectRequest, Option<u16>),
    /// Run one of the host's own actions — same mgmt-port resolution as [`HostsOutput::SendLogs`].
    HostAction {
        req: ConnectRequest,
        mgmt: Option<u16>,
        action_id: String,
        label: String,
        danger: bool,
    },
}

impl SimpleComponent for HostsPage {
    type Init = HostsInit;
    type Input = HostsMsg;
    type Output = HostsOutput;
    type Root = adw::ToolbarView;
    type Widgets = ();

    fn init_root() -> Self::Root {
        adw::ToolbarView::new()
    }

    fn init(
        init: Self::Init,
        page: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let HostsInit {
            store,
            identity,
            nav,
            views,
            narrow,
        } = init;
        let disc_heading = section_heading(client::hosts_section_discovered());
        disc_heading.set_margin_top(SECTION_GAP);
        // Bands of saved cards, redrawn as a whole when the models change.
        let saved = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let discovered = card_grid();

        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(24);
        content.set_margin_bottom(24);
        content.set_margin_start(9);
        content.set_margin_end(9);
        content.append(&saved);
        content.append(&disc_heading);
        content.append(&discovered);

        let clamp = adw::Clamp::builder()
            .maximum_size(1200)
            .tightening_threshold(1200)
            .child(&content)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&clamp)
            .build();

        // No saved hosts AND nothing on the network → the whole page is the empty state.
        let empty = adw::StatusPage::builder()
            .icon_name(lucide::icon_name("monitor"))
            .title(client::hosts_empty_title())
            .description(client::hosts_empty_body())
            .build();
        let add_btn = gtk::Button::with_label(client::hosts_add());
        add_btn.add_css_class("pill");
        add_btn.add_css_class("suggested-action");
        add_btn.set_halign(gtk::Align::Center);
        add_btn.set_action_name(Some("win.add-host"));
        empty.set_child(Some(&add_btn));

        let stack = gtk::Stack::new();
        stack.add_named(&scrolled, Some("grid"));
        stack.add_named(&empty, Some("empty"));

        // Connect failures land here, not in toasts. They carry the host's name and words, so
        // the title is plain text.
        let banner = adw::Banner::new("");
        banner.set_use_markup(false);
        banner.set_button_label(Some(pf_l10n::common::common_dismiss()));
        banner.connect_button_clicked(|b| b.set_revealed(false));

        let (arrange, sort, group) = arrange_menu(&store);
        page.insert_action_group(
            "hosts",
            Some(&{
                let g = gio::SimpleActionGroup::new();
                g.add_action(&sort);
                g.add_action(&group);
                g
            }),
        );

        let (header, bar) = crate::widgets::chrome::destination_header(&views, &narrow);
        let add_host_btn = lucide::button("plus");
        add_host_btn.set_tooltip_text(Some(client::hosts_add()));
        add_host_btn.set_action_name(Some("win.add-host"));
        header.pack_start(&add_host_btn);
        let rescan_btn = lucide::button("refresh-cw");
        rescan_btn.set_tooltip_text(Some(client::hosts_rescan_hint()));
        {
            let sender = sender.clone();
            rescan_btn.connect_clicked(move |_| sender.input(HostsMsg::Rescan));
        }
        header.pack_start(&rescan_btn);
        header.pack_start(&arrange);
        // Packed first so the menu stays rightmost (pack_end fills inward).
        header.pack_end(&crate::widgets::chrome::primary_menu());
        if cfg!(feature = "console") {
            // The couch UI's front door, beside the page's other actions.
            let console_btn = lucide::button("tv");
            console_btn.set_tooltip_text(Some(desktop::desktop_console_ui_hint()));
            console_btn.set_action_name(Some("win.console"));
            header.pack_end(&console_btn);
        }

        page.add_top_bar(&header);
        page.add_top_bar(&banner);
        page.add_bottom_bar(&bar);
        page.set_content(Some(&stack));
        {
            let sender = sender.clone();
            nav.connect_popped(move |_, popped| {
                if popped.tag().as_deref() == Some("host") {
                    sender.input(HostsMsg::DetailClosed);
                }
            });
        }
        {
            let sender = sender.clone();
            store.subscribe(move |_| sender.input(HostsMsg::Refresh));
        }

        // Stream mDNS adverts into the model; every add/remove re-evaluates both grids.
        let (rx, rescan) = discovery::browse();
        {
            let sender = sender.clone();
            glib::spawn_future_local(async move {
                while let Ok(event) = rx.recv().await {
                    sender.input(HostsMsg::Discovery(event));
                }
            });
        }

        // The reachability sweep, the only thing presence is made of: an advert outlives the
        // machine it describes. The first runs at once, then one every `trust::PROBE_INTERVAL`.
        let swept_adverts = Rc::new(std::cell::RefCell::new(Adverts::default()));
        let (tick, adverts) = (sender.clone(), swept_adverts.clone());
        glib::spawn_future_local(async move {
            loop {
                let adverts = adverts.borrow().clone();
                let ran = gio::spawn_blocking(move || trust::sweep(&KnownHosts::read(), &adverts));
                if let Ok(presence) = ran.await {
                    tick.input(HostsMsg::Probed(presence));
                }
                glib::timeout_future(trust::PROBE_INTERVAL).await;
            }
        });

        let mut model = HostsPage {
            identity,
            store,
            nav,
            sender: sender.input_sender().clone(),
            adverts: Adverts::default(),
            swept_adverts,
            presence: trust::Presence::default(),
            sessions: HashMap::new(),
            drawn: None,
            detail: None,
            widgets: PageWidgets {
                stack,
                banner,
                saved,
                disc_heading,
                discovered,
                rescan_btn,
                arrange,
                sort,
                group,
            },
            rescan: Some(rescan),
        };
        model.rebuild();
        ComponentParts { model, widgets: () }
    }

    fn update(&mut self, msg: HostsMsg, sender: ComponentSender<Self>) {
        match msg {
            HostsMsg::Discovery(ev) => {
                self.adverts.fold(ev);
                self.learn();
                self.rebuild();
            }
            HostsMsg::Refresh => self.rebuild(),
            HostsMsg::Rescan => {
                if let Some(rescan) = &self.rescan {
                    rescan.request();
                }
                let btn = self.widgets.rescan_btn.clone();
                btn.set_sensitive(false);
                glib::timeout_add_local_once(RESCAN_SETTLE, move || btn.set_sensitive(true));
                self.rebuild();
            }
            HostsMsg::Probed(presence) => {
                self.presence = presence;
                // A host saved after its advert arrived learns from it here, within a sweep,
                // the advert's management port among the rest, which keep-warm then asks.
                self.learn();
                pf_client_core::library::refresh_host_state(
                    &self.store.hosts().hosts,
                    |k| self.presence.online(&k.card_key()),
                    KnownHost::effective_mgmt_port,
                );
                self.rebuild();
            }
            HostsMsg::SetSession(key, phase) => {
                match phase {
                    Some(phase) => self.sessions.insert(key, phase),
                    None => self.sessions.remove(&key),
                };
                self.rebuild();
            }
            HostsMsg::ShowError(msg) => {
                self.widgets.banner.set_title(&msg);
                self.widgets.banner.set_revealed(true);
            }
            HostsMsg::ClearError => self.widgets.banner.set_revealed(false),
            HostsMsg::ShowAddHost => self.add_host_dialog(&sender),
            HostsMsg::DetailClosed => self.detail = None,
            HostsMsg::ScreenWritten => {
                if let Some(page) = &self.detail {
                    page.forget_screens();
                }
                self.rebuild();
            }
            HostsMsg::Act(act) => self.act(act, &sender),
        }
    }
}

/// The extra space above a section that follows another one.
const SECTION_GAP: i32 = 12;

/// A band's title, on the cards' left edge: a card sits 3px inside its FlowBoxChild.
fn section_heading(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes(["heading"])
        .halign(gtk::Align::Start)
        .margin_start(3)
        .build()
}

/// A FlowBox of cards. Clicks and Enter reach each child's own `activate` through the guarded
/// bridge (bare, the two signals recurse until the stack overflows).
fn card_grid() -> gtk::FlowBox {
    let flow = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .activate_on_single_click(true)
        .homogeneous(true)
        .min_children_per_line(1)
        .max_children_per_line(4)
        .column_spacing(12)
        .row_spacing(12)
        .valign(gtk::Align::Start)
        .build();
    // Scopes the concentric hover-highlight radius (see data/style.css).
    flow.add_css_class("pf-host-grid");
    crate::widgets::flow::bridge_child_activation(&flow);
    flow
}

/// The header's Sort and Group menu, two radio sets over the device's `host_sort` and
/// `host_grouping` keys — the same order the console shows.
fn arrange_menu(store: &Rc<Store>) -> (gtk::MenuButton, gio::SimpleAction, gio::SimpleAction) {
    let settings = store.settings();
    let radio = |name: &str, key: &'static str, value: &str| {
        let action = gio::SimpleAction::new_stateful(
            name,
            Some(glib::VariantTy::STRING),
            &value.to_variant(),
        );
        let store = store.clone();
        action.connect_change_state(move |action, value| {
            let Some(value) = value.and_then(|v| v.str()).map(str::to_string) else {
                return;
            };
            action.set_state(&value.to_variant());
            store.update_settings(|s| {
                s.extra.insert(key.into(), value.into());
            });
        });
        action
    };
    let sort = radio(
        "sort",
        host_order::HOST_SORT_KEY,
        host_order::sort(&settings),
    );
    let group = radio(
        "group",
        host_order::HOST_GROUPING_KEY,
        host_order::grouping(&settings),
    );
    let menu = gio::Menu::new();
    for (title, action, values) in [
        (client::hosts_sort(), "hosts.sort", &host_order::HOST_SORTS),
        (
            client::hosts_group(),
            "hosts.group",
            &host_order::HOST_GROUPINGS,
        ),
    ] {
        let section = gio::Menu::new();
        for (id, label) in values {
            let item = gio::MenuItem::new(Some(label()), None);
            item.set_action_and_target_value(Some(action), Some(&id.to_variant()));
            section.append_item(&item);
        }
        menu.append_section(Some(title), &section);
    }
    let button = gtk::MenuButton::builder()
        .child(&lucide::row_icon("arrow-up-down"))
        .css_classes([lucide::IMAGE_BUTTON])
        .menu_model(&menu)
        .tooltip_text(client::hosts_arrange())
        .build();
    (button, sort, group)
}

impl HostsPage {
    /// What each live advert teaches the saved host it matches (its name, wake MACs, OS chain,
    /// management port, and an address the probe sweep asks), then the store read back.
    fn learn(&self) {
        if trust::learn_from_adverts(&self.store.hosts(), &self.adverts) {
            self.store.reload(Changed::Hosts);
        }
    }

    fn presets(&self) -> Vec<Preset> {
        self.store
            .presets()
            .presets
            .iter()
            .map(|p| Preset {
                id: p.id.clone(),
                name: p.name.clone(),
                accent: p.accent.clone(),
                host_screen: p.overrides.host_screen.clone(),
            })
            .collect()
    }

    /// Build the models from the host list, redraw the cards when they changed, and refresh an
    /// open host page. The adverts go to the next sweep.
    fn rebuild(&mut self) {
        *self.swept_adverts.borrow_mut() = self.adverts.clone();
        let hosts = self.store.hosts().hosts.clone();
        let settings = self.store.settings().clone();
        let presets = self.presets();
        let entries = host_list::entries(
            &self.store.hosts(),
            &self.adverts,
            |key| self.presence.online(key),
            pf_client_core::trust::local::is_this_device,
        );
        let playing = |fp: &str| pf_client_core::library::now_playing(fp);
        let resume = |fp: &str| pf_client_core::library::resume_game(fp);
        let screen = |fp: &str| display_targets::cached(fp);
        let live = Live {
            sessions: &self.sessions,
            playing: &playing,
            resume: &resume,
            screen: &screen,
        };
        let bands = model::saved_bands(&entries, &presets, &settings, &live);
        let discovered = model::discovered_cards(&entries, &self.sessions);
        let next = (bands, discovered, presets);
        if self.drawn.as_ref() != Some(&next) {
            self.draw(&next);
            self.drawn = Some(next);
        }
        self.sync_arrange(&settings, hosts.len());
        self.refresh_detail(&hosts, &settings);
    }

    /// Redraw the saved bands and the discovered cards. With nothing saved and nothing found the
    /// page is the empty state.
    fn draw(&self, (bands, discovered, presets): &(Vec<Band>, Vec<CardModel>, Vec<Preset>)) {
        let w = &self.widgets;
        while let Some(child) = w.saved.first_child() {
            w.saved.remove(&child);
        }
        // A grid fits its columns to its own widest card. One size for every card on the page
        // gives all the grids the same columns.
        let same = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        let build = |m: &CardModel| {
            let card = card::build(m, presets, &self.identity, &self.sender);
            same.add_widget(&card);
            card
        };
        for (i, band) in bands.iter().enumerate() {
            let title = band.title.as_deref();
            let heading = section_heading(title.unwrap_or(client::hosts_section_saved()));
            heading.set_margin_top(if i > 0 { SECTION_GAP } else { 0 });
            w.saved.append(&heading);
            let grid = card_grid();
            for m in &band.cards {
                grid.append(&build(m));
            }
            w.saved.append(&grid);
        }
        w.discovered.remove_all();
        for m in discovered {
            w.discovered.append(&build(m));
        }
        let (have_saved, have_disc) = (!bands.is_empty(), !discovered.is_empty());
        w.disc_heading.set_visible(have_disc);
        w.discovered.set_visible(have_disc);
        w.stack.set_visible_child_name(if have_saved || have_disc {
            "grid"
        } else {
            "empty"
        });
    }

    /// The radio marks follow the settings file, which the console writes too.
    fn sync_arrange(&self, settings: &Settings, saved: usize) {
        let w = &self.widgets;
        w.arrange.set_visible(saved > 1);
        w.sort.set_state(&host_order::sort(settings).to_variant());
        w.group
            .set_state(&host_order::grouping(settings).to_variant());
    }

    /// Refresh an open host page, or leave it when its host is gone.
    fn refresh_detail(&mut self, hosts: &[KnownHost], settings: &Settings) {
        let Some(page) = &self.detail else {
            return;
        };
        let known = KnownHosts {
            hosts: hosts.to_vec(),
        };
        let Some(k) = page.host().index(&known).map(|i| &known.hosts[i]) else {
            self.nav.pop_to_tag("main");
            self.detail = None;
            return;
        };
        let live = self.detail_live(k, settings);
        page.refresh(k, &live);
    }

    /// What `k`'s page shows beside its record. This device's own host has no Screen answer to
    /// show: nothing streams it.
    fn detail_live(&self, k: &KnownHost, settings: &Settings) -> detail::Live {
        let online = self.presence.online(&k.card_key());
        let playing = if k.fp_hex.is_empty() {
            String::new()
        } else {
            pf_client_core::library::now_playing(&k.fp_hex)
        };
        let phase = self.sessions.get(&k.card_key()).copied();
        let local = pf_client_core::trust::local::is_this_device(&k.fp_hex);
        detail::Live {
            status: Status::of(k, online, phase, &playing, settings.auto_wake, local),
            online,
            local,
            presets: self.presets(),
            actions: if k.fp_hex.is_empty() {
                Vec::new()
            } else {
                pf_client_core::host_actions::cached(&k.fp_hex)
            },
            screens: if k.answers() && !k.fp_hex.is_empty() && !local {
                display_targets::cached(&k.fp_hex)
            } else {
                None
            },
            is_default: k.id.is_some() && settings.default_host == k.id,
            start_in: pf_client_core::start::StartIn::parse(&settings.start_in),
        }
    }

    fn act(&mut self, act: Act, sender: &ComponentSender<Self>) {
        let out = |o| {
            let _ = sender.output(o);
        };
        match act {
            Act::Connect(req) => out(HostsOutput::Connect(req)),
            Act::WakeConnect(req) => out(HostsOutput::WakeConnect(req)),
            Act::Pair(req) => out(HostsOutput::Pair(req)),
            Act::SpeedTest(req) => out(HostsOutput::SpeedTest(req)),
            Act::Library(req) => out(HostsOutput::Library(req)),
            Act::SwitchProfile(req) => out(HostsOutput::SwitchProfile(req)),
            Act::Disconnect(key) => out(HostsOutput::Disconnect(key)),
            Act::SendLogs(req) => {
                let mgmt = req.host.mgmt_port;
                out(HostsOutput::SendLogs(req, mgmt));
            }
            Act::HostAction {
                req,
                action_id,
                label,
                danger,
            } => out(HostsOutput::HostAction {
                mgmt: req.host.mgmt_port,
                req,
                action_id,
                label,
                danger,
            }),
            Act::Screen { req, pick, label } => self.set_screen(req, pick, label),
            Act::Wake { mac, addr } => crate::wol::wake(&mac, addr.parse().ok()),
            Act::CopyLink { host, preset } => {
                if let Some((url, _)) = self.link(&host, preset.as_deref()) {
                    if let Some(display) = gtk::gdk::Display::default() {
                        display.clipboard().set_text(&url);
                    }
                    out(HostsOutput::Toast(client::hostcard_link_copied().into()));
                }
            }
            Act::CreateShortcut { host, preset } => {
                if let Some((url, label)) = self.link(&host, preset.as_deref()) {
                    self.shortcut_result(sender, &label, &url);
                }
            }
            Act::Details(host) => self.open_detail(&host),
            Act::Unpin { host, preset_id } => {
                let saved = self.store.update_hosts(|known| {
                    if let Some(i) = host.index(known) {
                        known.hosts[i].set_pinned(&preset_id, false);
                    }
                });
                if let Err(e) = saved {
                    out(HostsOutput::Toast(desktop::desktop_save_failed(format!(
                        "{e:#}"
                    ))));
                }
            }
            Act::Toast(msg) => out(HostsOutput::Toast(msg)),
        }
    }

    /// Write a Screen row's pick on a worker, then redraw from the rows `set_pick` read back:
    /// the radio stays where the host says. It goes to the seat of the profile
    /// [`Store::seat_profile`] names. Only a refusal says anything.
    fn set_screen(&self, req: ConnectRequest, pick: Pick, label: String) {
        let mgmt = (req.host.mgmt_port).unwrap_or(pf_client_core::library::DEFAULT_MGMT_PORT);
        let (identity, sender) = (self.identity.clone(), self.sender.clone());
        let profile = self.store.seat_profile(&req.host);
        std::thread::Builder::new()
            .name("punktfunk-screen".into())
            .spawn(move || {
                let (addr, port, fp) = (&req.host.addr, req.host.port, req.host.pin_or_empty());
                let profile = profile.as_deref();
                if let Err(e) =
                    display_targets::set_pick(addr, mgmt, port, &identity, fp, &pick, profile)
                {
                    tracing::warn!(?pick, error = %e, "screen pick refused");
                    let said = client::hostcard_action_failed(&label, e);
                    sender.emit(HostsMsg::Act(Act::Toast(said)));
                }
                sender.emit(HostsMsg::ScreenWritten);
            })
            .ok();
    }

    /// The host's self-emitted `punktfunk://` link and a launcher label for it. It carries the
    /// stable id AND host+fp, so it still resolves after a re-address or a reinstall.
    fn link(&self, host: &HostRef, preset: Option<&str>) -> Option<(String, String)> {
        let known = self.store.hosts();
        let k = &known.hosts[host.index(&known)?];
        let url = pf_client_core::deeplink::DeepLink::for_host(k, None, preset).to_url();
        let label = match preset.and_then(|id| self.presets().into_iter().find(|p| p.id == id)) {
            Some(p) => format!("{} \u{b7} {}", k.name, p.name),
            None => k.name.clone(),
        };
        Some((url, label))
    }

    fn open_detail(&mut self, host: &HostRef) {
        let k = {
            let known = self.store.hosts();
            match host.index(&known) {
                Some(i) => known.hosts[i].clone(),
                None => return,
            }
        };
        let page = detail::DetailPage::open(&self.nav, self.store.clone(), &k, self.sender.clone());
        let settings = self.store.settings().clone();
        page.refresh(&k, &self.detail_live(&k, &settings));
        self.detail = Some(page);
    }
}
