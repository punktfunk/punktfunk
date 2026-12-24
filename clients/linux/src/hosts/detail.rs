//! The host page (design/linux-client-overhaul.md §2.4): everything about one saved host
//! beyond the daily act, as grouped rows pushed over the hosts page — presets, screen,
//! connection, pairing, power, support and removal. Opened from a card's ⓘ or its Host
//! details… row. The hosts page refreshes it on every change it draws; a row being edited
//! keeps what was typed.

use super::card::os_icon_name;
use super::model::{Preset, Status};
use super::{Act, HostRef, HostsMsg};
use crate::store::{Changed, Store};
use crate::trust::{AddrRow, HostEdit, KnownHost};
use adw::prelude::*;
use gtk::glib;
use pf_client_core::display_targets::{ScreenRow, Targets};
use pf_client_core::host_actions::ActionInfo;
use pf_client_core::orchestrate::HostTarget;
use pf_client_core::start::StartIn;
use pf_l10n::{client, common, desktop};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What the page shows beside the host record, gathered by the hosts page.
pub struct Live {
    pub status: Status,
    pub online: bool,
    /// This device's own host: nothing on the page connects to, streams or wakes it.
    pub local: bool,
    pub presets: Vec<Preset>,
    /// The host's own actions this device may run (sleep, restart, shut down).
    pub actions: Vec<ActionInfo>,
    /// The host's Screen answer for this device; `None` hides the section.
    pub screens: Option<Targets>,
    pub is_default: bool,
    pub start_in: StartIn,
}

/// The power rows on screen: id, can run now, why not.
type ActionsShown = Vec<(String, bool, Option<String>)>;

/// The Screen section on screen: core's rows, its note, and whether the host is reachable to
/// write to.
type ScreensShown = (Vec<ScreenRow>, Option<String>, bool);

/// State the row handlers share: the record they act on, and a switch that silences them
/// while `refresh` writes rows.
#[derive(Clone)]
struct Ctx {
    store: Rc<Store>,
    sender: relm4::Sender<HostsMsg>,
    host: Rc<RefCell<HostRef>>,
    current: Rc<RefCell<KnownHost>>,
    online: Rc<Cell<bool>>,
    quiet: Rc<Cell<bool>>,
}

impl Ctx {
    fn act(&self, act: Act) {
        self.sender.emit(HostsMsg::Act(act));
    }

    fn toast(&self, msg: impl Into<String>) {
        self.act(Act::Toast(msg.into()));
    }

    fn request(&self) -> super::ConnectRequest {
        super::ConnectRequest {
            host: HostTarget::from(&*self.current.borrow()),
            ..Default::default()
        }
    }

    /// Apply `f` to this record in the store; a failed save says so.
    fn edit(&self, f: impl FnOnce(&mut KnownHost)) {
        let host = self.host.borrow().clone();
        let saved = self.store.update_hosts(|known| {
            if let Some(i) = host.index(known) {
                f(&mut known.hosts[i]);
            }
        });
        if let Err(e) = saved {
            self.toast(desktop::desktop_hosts_save_failed(format!("{e:#}")));
        }
    }

    /// After a forget or an unpair, which write the hosts file and may clear a default in
    /// the settings: re-read both, or toast `failed` with the cause. `true` when it saved.
    fn stored<T>(&self, saved: anyhow::Result<T>, failed: impl Fn(String) -> String) -> bool {
        match saved {
            Ok(_) => {
                self.store.reload(Changed::Hosts);
                self.store.reload(Changed::Settings);
                true
            }
            Err(e) => {
                self.toast(failed(format!("{e:#}")));
                false
            }
        }
    }
}

pub struct DetailPage {
    pub page: adw::NavigationPage,
    ctx: Ctx,
    avatar: adw::Avatar,
    title: gtk::Label,
    status: gtk::Label,
    connect: gtk::Button,
    library: gtk::Button,
    presets_group: adw::PreferencesGroup,
    presets_shown: RefCell<Option<Vec<Preset>>>,
    preset_rows: RefCell<Vec<gtk::Widget>>,
    binding: RefCell<Option<(adw::ComboRow, Vec<String>)>>,
    pins: RefCell<Vec<(String, adw::SwitchRow)>>,
    screen_group: adw::PreferencesGroup,
    /// The rows from the first one with a header on, under that header.
    monitor_group: adw::PreferencesGroup,
    screens_shown: RefCell<Option<ScreensShown>>,
    screen_rows: RefCell<Vec<(adw::PreferencesGroup, adw::ActionRow)>>,
    /// Never drawn: every Screen radio joins it, so a lone row is still a radio.
    screen_radios: gtk::CheckButton,
    name_row: adw::EntryRow,
    /// The host's addresses, then `add_row` and `keep_row`: `refresh_addrs` builds the rows.
    addrs_group: adw::PreferencesGroup,
    addrs_shown: RefCell<Vec<AddrRow>>,
    addr_rows: RefCell<Vec<(adw::ActionRow, Option<gtk::Button>)>>,
    add_row: adw::EntryRow,
    mac_row: adw::EntryRow,
    mgmt_row: adw::ActionRow,
    keep_row: adw::SwitchRow,
    clipboard_row: adw::SwitchRow,
    speed_row: adw::ActionRow,
    pair_row: adw::ActionRow,
    default_row: adw::SwitchRow,
    forget_row: adw::ActionRow,
    power_group: adw::PreferencesGroup,
    /// The rows and groups that reach the host at its address, which a host with an invite
    /// has none of.
    direct: Vec<gtk::Widget>,
    wake_row: adw::ActionRow,
    actions_shown: RefCell<Option<ActionsShown>>,
    action_rows: RefCell<Vec<adw::ActionRow>>,
    logs_row: adw::ActionRow,
}

impl DetailPage {
    /// Build the page for `k` and push it onto `nav`. The caller refreshes it straight away.
    pub fn open(
        nav: &adw::NavigationView,
        store: Rc<Store>,
        k: &KnownHost,
        sender: relm4::Sender<HostsMsg>,
    ) -> DetailPage {
        let ctx = Ctx {
            store,
            sender,
            host: Rc::new(RefCell::new(HostRef::of(k))),
            current: Rc::new(RefCell::new(k.clone())),
            online: Rc::new(Cell::new(false)),
            quiet: Rc::new(Cell::new(false)),
        };
        let prefs = adw::PreferencesPage::new();

        // ---- Header: which machine, can I use it now, the two daily acts ----
        let avatar = adw::Avatar::new(64, Some(&k.name), true);
        let title = gtk::Label::builder()
            .css_classes(["title-2"])
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build();
        let status = gtk::Label::builder().css_classes(["dim-label"]).build();
        let connect = gtk::Button::builder()
            .label(common::common_connect())
            .css_classes(["pill", "suggested-action"])
            .build();
        let library = gtk::Button::builder()
            .label(client::hostcard_browse_library())
            .css_classes(["pill"])
            .build();
        {
            let ctx = ctx.clone();
            connect.connect_clicked(move |_| {
                let req = ctx.request();
                ctx.act(if !ctx.online.get() && !req.host.mac.is_empty() {
                    Act::WakeConnect(req)
                } else {
                    Act::Connect(req)
                });
            });
        }
        {
            let ctx = ctx.clone();
            library.connect_clicked(move |_| ctx.act(Act::Library(ctx.request())));
        }
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.set_halign(gtk::Align::Center);
        buttons.set_margin_top(12);
        buttons.append(&connect);
        buttons.append(&library);
        let header = gtk::Box::new(gtk::Orientation::Vertical, 6);
        header.append(&avatar);
        header.append(&title);
        header.append(&status);
        header.append(&buttons);
        let header_group = adw::PreferencesGroup::new();
        header_group.add(&header);
        prefs.add(&header_group);

        // ---- Presets: rows built by `refresh`, which knows the catalog ----
        let presets_group = adw::PreferencesGroup::builder()
            .title(glib::markup_escape_text(client::hostcard_section_presets()))
            .build();
        prefs.add(&presets_group);

        // ---- Screen: rows built by `refresh` from the host's answer ----
        let screen_group = adw::PreferencesGroup::builder()
            .title(glib::markup_escape_text(client::hostcard_section_screen()))
            .description(glib::markup_escape_text(client::screen_hint()))
            .visible(false)
            .build();
        prefs.add(&screen_group);
        let monitor_group = adw::PreferencesGroup::builder().visible(false).build();
        prefs.add(&monitor_group);

        // ---- Connection ----
        let connection = adw::PreferencesGroup::builder()
            .title(glib::markup_escape_text(
                client::hostcard_section_connection(),
            ))
            .build();
        let entry = |title: &str| {
            adw::EntryRow::builder()
                .title(title)
                .show_apply_button(true)
                .build()
        };
        let name_row = entry(client::hosts_field_name());
        let add_row = entry(client::hosts_address_add());
        let mac_row = entry(client::hosts_field_mac());
        mac_row.set_tooltip_text(Some(desktop::desktop_hosts_field_mac_hint()));
        wire_name(&ctx, &name_row);
        wire_add_address(&ctx, &add_row);
        wire_macs(&ctx, &mac_row);
        let mgmt_row = adw::ActionRow::builder()
            .title(client::hostcard_management_port())
            .build();
        mgmt_row.add_css_class("property");
        let keep_row = adw::SwitchRow::builder()
            .title(client::hosts_keep_address())
            .subtitle(client::hosts_keep_address_hint())
            .build();
        {
            let ctx = ctx.clone();
            keep_row.connect_active_notify(move |row| {
                if !ctx.quiet.get() {
                    let on = row.is_active();
                    ctx.edit(|h| h.keep_addr = on);
                }
            });
        }
        let clipboard_row = adw::SwitchRow::builder()
            .title(client::hostcard_share_clipboard())
            .subtitle(desktop::desktop_hostcard_share_clipboard_hint())
            .build();
        {
            let ctx = ctx.clone();
            clipboard_row.connect_active_notify(move |row| {
                if !ctx.quiet.get() {
                    let on = row.is_active();
                    ctx.edit(|h| h.clipboard_sync = on);
                }
            });
        }
        let link_row = action_row(
            client::hostcard_copy_link(),
            desktop::desktop_hostcard_copy_link_hint(),
        );
        {
            let ctx = ctx.clone();
            link_row.connect_activated(move |_| {
                ctx.act(Act::CopyLink {
                    host: ctx.host.borrow().clone(),
                    preset: None,
                })
            });
        }
        let shortcut_row = action_row(
            desktop::desktop_hostcard_create_shortcut(),
            desktop::desktop_hostcard_create_shortcut_hint(),
        );
        {
            let ctx = ctx.clone();
            shortcut_row.connect_activated(move |_| {
                ctx.act(Act::CreateShortcut {
                    host: ctx.host.borrow().clone(),
                    preset: None,
                })
            });
        }
        let speed_row = action_row(client::hostcard_speed_test(), "");
        {
            let ctx = ctx.clone();
            speed_row.connect_activated(move |_| ctx.act(Act::SpeedTest(ctx.request())));
        }
        // ---- Addresses: rows built by `refresh`, over the add field and the keep switch ----
        let addrs_group = adw::PreferencesGroup::builder()
            .title(glib::markup_escape_text(client::hosts_addresses_title()))
            .build();
        addrs_group.add(&add_row);
        addrs_group.add(&keep_row);
        prefs.add(&addrs_group);
        connection.add(&name_row);
        connection.add(&mac_row);
        connection.add(&mgmt_row);
        connection.add(&clipboard_row);
        connection.add(&link_row);
        connection.add(&shortcut_row);
        connection.add(&speed_row);
        prefs.add(&connection);

        // ---- Pairing ----
        let pairing = adw::PreferencesGroup::builder()
            .title(glib::markup_escape_text(client::hostcard_section_pairing()))
            .build();
        let pair_row = adw::ActionRow::new();
        pair_row.add_css_class("property");
        let pin_row = action_row(
            client::hostcard_pair_with_pin(),
            desktop::desktop_hostcard_pair_with_pin_hint(),
        );
        {
            let ctx = ctx.clone();
            pin_row.connect_activated(move |_| ctx.act(Act::Pair(ctx.request())));
        }
        let default_row = adw::SwitchRow::builder()
            .title(client::hostcard_default_host())
            .build();
        {
            let ctx = ctx.clone();
            default_row.connect_active_notify(move |row| {
                if ctx.quiet.get() {
                    return;
                }
                let (on, id) = (row.is_active(), ctx.current.borrow().id.clone());
                ctx.store.update_settings(|s| {
                    if on {
                        s.default_host = id;
                    } else if s.default_host == id {
                        s.default_host = None;
                    }
                });
            });
        }
        let forget_row = action_row(
            client::hostcard_forget_identity(),
            desktop::desktop_hostcard_forget_identity_hint(),
        );
        forget_row.add_css_class("error");
        {
            let ctx = ctx.clone();
            forget_row.connect_activated(move |row| forget_identity(&ctx, row));
        }
        pairing.add(&pair_row);
        pairing.add(&pin_row);
        pairing.add(&default_row);
        pairing.add(&forget_row);
        prefs.add(&pairing);

        // ---- Power: wake, then the host's own rows (built by `refresh`) ----
        let power_group = adw::PreferencesGroup::builder()
            .title(glib::markup_escape_text(client::hostcard_section_power()))
            .build();
        let wake_row = action_row(client::hostcard_wake(), "");
        {
            let ctx = ctx.clone();
            wake_row.connect_activated(move |_| {
                let k = ctx.current.borrow();
                ctx.act(Act::Wake {
                    mac: k.mac.clone(),
                    addr: k.addr.clone(),
                });
            });
        }
        power_group.add(&wake_row);
        prefs.add(&power_group);

        // ---- Support ----
        let support = adw::PreferencesGroup::builder()
            .title(glib::markup_escape_text(client::hostcard_section_logs()))
            .build();
        let logs_row = action_row(client::hostcard_send_logs(), "");
        {
            let ctx = ctx.clone();
            logs_row.connect_activated(move |_| ctx.act(Act::SendLogs(ctx.request())));
        }
        support.add(&logs_row);
        prefs.add(&support);

        // ---- Remove, last ----
        let remove_group = adw::PreferencesGroup::new();
        let remove = adw::ButtonRow::builder()
            .title(client::hostcard_remove())
            .build();
        remove.add_css_class("destructive-action");
        {
            let (ctx, nav) = (ctx.clone(), nav.clone());
            remove.connect_activated(move |row| remove_host(&ctx, &nav, row));
        }
        remove_group.add(&remove);
        prefs.add(&remove_group);

        let direct = vec![
            addrs_group.clone().upcast(),
            mac_row.clone().upcast(),
            mgmt_row.clone().upcast(),
            link_row.upcast(),
            shortcut_row.upcast(),
            pairing.upcast(),
            power_group.clone().upcast(),
            support.upcast(),
        ];

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&prefs));
        let page = adw::NavigationPage::builder()
            .title(&k.name)
            .tag("host")
            .child(&toolbar)
            .build();
        nav.push(&page);

        DetailPage {
            page,
            ctx,
            avatar,
            title,
            status,
            connect,
            library,
            presets_group,
            presets_shown: RefCell::new(None),
            preset_rows: RefCell::default(),
            binding: RefCell::new(None),
            pins: RefCell::default(),
            screen_group,
            monitor_group,
            screens_shown: RefCell::new(None),
            screen_rows: RefCell::default(),
            screen_radios: gtk::CheckButton::new(),
            name_row,
            addrs_group,
            addrs_shown: RefCell::default(),
            addr_rows: RefCell::default(),
            add_row,
            mac_row,
            mgmt_row,
            keep_row,
            clipboard_row,
            speed_row,
            pair_row,
            default_row,
            forget_row,
            power_group,
            direct,
            wake_row,
            actions_shown: RefCell::new(None),
            action_rows: RefCell::default(),
            logs_row,
        }
    }

    /// The record this page is about.
    pub fn host(&self) -> HostRef {
        self.ctx.host.borrow().clone()
    }

    /// Show `k` as it is now. Rows being edited keep their text; handlers stay quiet. This
    /// device's own host shows no Connect, presets, screen, clipboard, speed test or wake. A
    /// host with an invite shows Join until the invite ends, what this device keeps for it, and
    /// Remove.
    pub fn refresh(&self, k: &KnownHost, live: &Live) {
        self.ctx.quiet.set(true);
        *self.ctx.current.borrow_mut() = k.clone();
        *self.ctx.host.borrow_mut() = HostRef::of(k);
        self.ctx.online.set(live.online);
        let pinned = !k.fp_hex.is_empty();

        self.page.set_title(&k.name);
        self.title.set_label(&k.name);
        self.avatar.set_text(Some(&k.name));
        if let Some(icon) = os_icon_name(&k.os) {
            self.avatar.set_show_initials(false);
            self.avatar.set_icon_name(Some(&icon));
        }
        self.status.set_label(&live.status.sentence());
        // A host that streams already still takes Connect: it opens the picker for a second
        // profile, or says there is no place for one. The banner and the card's menu end streams.
        self.connect.set_sensitive(!live.status.connecting());
        self.connect.set_label(match k.invite {
            Some(_) => client::join_action(),
            None => common::common_connect(),
        });
        self.library.set_visible(k.answers());
        for part in &self.direct {
            part.set_visible(k.invite.is_none());
        }
        let streams = !live.local;
        for row in [
            self.connect.upcast_ref::<gtk::Widget>(),
            self.presets_group.upcast_ref(),
            self.clipboard_row.upcast_ref(),
            self.speed_row.upcast_ref(),
            self.wake_row.upcast_ref(),
        ] {
            row.set_visible(streams);
        }
        if k.invite.is_some() {
            self.connect.set_visible(k.joins());
            self.speed_row.set_visible(false);
        }

        self.refresh_presets(k, &live.presets);
        let (rows, note) = screen_section(live.screens.as_ref(), k, &live.presets);
        self.refresh_screens(rows, note, live.online);

        set_if_idle(&self.name_row, &k.name);
        self.refresh_addrs(k);
        set_if_idle(&self.mac_row, &k.mac.join(", "));
        self.mgmt_row.set_subtitle(&match k.mgmt_port {
            Some(p) => p.to_string(),
            None => desktop::desktop_hostcard_mgmt_port_default(
                pf_client_core::library::DEFAULT_MGMT_PORT,
            ),
        });
        self.keep_row.set_active(k.keep_addr);
        self.clipboard_row.set_active(k.clipboard_sync);
        gate(
            &self.speed_row,
            pinned,
            desktop::desktop_hostcard_speed_test_hint(),
            client::hostcard_pair_first(),
        );

        let (state, detail) = match (pinned, k.paired) {
            (true, true) => (client::hostcard_paired(), short_fp(&k.fp_hex)),
            (true, false) => (client::hostcard_tofu(), short_fp(&k.fp_hex)),
            (false, _) => (
                client::hostcard_status_not_paired(),
                desktop::desktop_hostcard_pair_by_click_hint().to_string(),
            ),
        };
        self.pair_row.set_title(state);
        self.pair_row.set_subtitle(&detail);
        self.default_row.set_visible(k.paired);
        self.default_row.set_active(live.is_default);
        self.default_row.set_subtitle(match live.start_in {
            StartIn::Hosts => desktop::desktop_hostcard_default_start_hosts_hint(),
            StartIn::Library => desktop::desktop_hostcard_default_start_library_hint(),
            StartIn::Stream => desktop::desktop_hostcard_default_start_stream_hint(),
        });
        self.forget_row.set_visible(pinned);

        let wake_reason = if live.online {
            desktop::desktop_hostcard_wake_on_hint()
        } else if k.mac.is_empty() {
            desktop::desktop_hostcard_wake_no_mac_hint()
        } else {
            desktop::desktop_hostcard_wake_hint()
        };
        self.wake_row.set_subtitle(wake_reason);
        self.wake_row
            .set_sensitive(!live.online && !k.mac.is_empty());
        self.refresh_actions(&live.actions, live.online);

        let logs_reason = if !k.paired {
            client::hostcard_pair_first()
        } else if !live.online {
            desktop::desktop_hostcard_offline_hint()
        } else {
            client::hostcard_send_logs_hint()
        };
        self.logs_row.set_subtitle(logs_reason);
        self.logs_row
            .set_sensitive(pf_client_core::logring::can_send(k.paired, live.online));
        self.ctx.quiet.set(false);
    }

    /// "Connect with" picks the host's binding; a switch per preset pins its own card.
    /// One row per address of the host, rebuilt only when the list changed. A row not in
    /// use offers Use while Keep this address is on, since the app then never switches by
    /// itself, and one the player gave offers Remove.
    fn refresh_addrs(&self, k: &KnownHost) {
        let rows = k.addr_rows();
        if *self.addrs_shown.borrow() != rows {
            // A group only appends: the two fixed rows leave and come back under the list.
            let fixed: [&gtk::Widget; 2] = [self.add_row.upcast_ref(), self.keep_row.upcast_ref()];
            let focused = fixed.map(|w| w.has_focus() || w.focus_child().is_some());
            for (row, _) in self.addr_rows.borrow_mut().drain(..) {
                self.addrs_group.remove(&row);
            }
            for w in fixed {
                self.addrs_group.remove(w);
            }
            for r in &rows {
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&r.text()))
                    .subtitle(r.label())
                    .build();
                let use_it = (!r.in_use).then(|| {
                    let button = gtk::Button::builder()
                        .label(client::hosts_address_use())
                        .valign(gtk::Align::Center)
                        .css_classes(["flat"])
                        .build();
                    let (ctx, addr, port) = (self.ctx.clone(), r.addr.clone(), r.port);
                    button.connect_clicked(move |_| {
                        ctx.edit(|h| {
                            h.move_to(&addr, port);
                        });
                    });
                    row.add_suffix(&button);
                    button
                });
                if r.added && !r.in_use {
                    let button = crate::widgets::lucide::button("trash-2");
                    button.set_tooltip_text(Some(client::hosts_address_remove()));
                    button.set_valign(gtk::Align::Center);
                    button.add_css_class("flat");
                    let (ctx, addr, port) = (self.ctx.clone(), r.addr.clone(), r.port);
                    button.connect_clicked(move |_| {
                        ctx.edit(|h| {
                            h.remove_addr(&addr, port);
                        });
                    });
                    row.add_suffix(&button);
                }
                self.addrs_group.add(&row);
                self.addr_rows.borrow_mut().push((row, use_it));
            }
            for (w, had_focus) in fixed.into_iter().zip(focused) {
                self.addrs_group.add(w);
                if had_focus {
                    w.grab_focus();
                }
            }
            *self.addrs_shown.borrow_mut() = rows;
        }
        for (_, use_it) in self.addr_rows.borrow().iter() {
            if let Some(button) = use_it {
                button.set_visible(k.keep_addr);
            }
        }
    }

    fn refresh_presets(&self, k: &KnownHost, presets: &[Preset]) {
        if self.presets_shown.borrow().as_deref() != Some(presets) {
            for row in self.preset_rows.borrow_mut().drain(..) {
                self.presets_group.remove(&row);
            }
            *self.binding.borrow_mut() = None;
            self.pins.borrow_mut().clear();
            if presets.is_empty() {
                let row = action_row(
                    desktop::desktop_hostcard_no_presets(),
                    desktop::desktop_hostcard_no_presets_hint(),
                );
                row.set_action_name(Some("win.preferences"));
                self.presets_group.add(&row);
                self.preset_rows.borrow_mut().push(row.upcast());
            } else {
                let mut labels = vec![client::hostcard_default_settings()];
                labels.extend(presets.iter().map(|p| p.name.as_str()));
                let ids: Vec<String> = std::iter::once(String::new())
                    .chain(presets.iter().map(|p| p.id.clone()))
                    .collect();
                let combo = adw::ComboRow::builder()
                    .title(client::hostcard_connect_with())
                    .subtitle(desktop::desktop_hostcard_connect_with_hint())
                    .model(&gtk::StringList::new(&labels))
                    .build();
                {
                    let (ctx, ids) = (self.ctx.clone(), ids.clone());
                    combo.connect_selected_notify(move |row| {
                        if ctx.quiet.get() {
                            return;
                        }
                        let id = ids.get(row.selected() as usize).filter(|i| !i.is_empty());
                        let id = id.cloned();
                        ctx.edit(|h| h.preset_id = id);
                    });
                }
                self.presets_group.add(&combo);
                self.preset_rows.borrow_mut().push(combo.clone().upcast());
                for p in presets {
                    let row = adw::SwitchRow::builder()
                        .title(client::hostcard_pin_preset(&p.name))
                        .build();
                    {
                        let (ctx, id) = (self.ctx.clone(), p.id.clone());
                        row.connect_active_notify(move |row| {
                            if ctx.quiet.get() {
                                return;
                            }
                            let on = row.is_active();
                            ctx.edit(|h| {
                                h.set_pinned(&id, on);
                            });
                        });
                    }
                    self.presets_group.add(&row);
                    self.preset_rows.borrow_mut().push(row.clone().upcast());
                    self.pins.borrow_mut().push((p.id.clone(), row));
                }
                *self.binding.borrow_mut() = Some((combo, ids));
            }
            *self.presets_shown.borrow_mut() = Some(presets.to_vec());
        }
        if let Some((combo, ids)) = self.binding.borrow().as_ref() {
            // A binding whose preset is gone reads as Default settings, as it connects.
            let at = k
                .preset_id
                .as_ref()
                .and_then(|id| ids.iter().position(|i| i == id))
                .unwrap_or(0);
            combo.set_selected(at as u32);
        }
        for (id, row) in self.pins.borrow().iter() {
            row.set_active(k.pinned_presets.contains(id));
        }
    }

    /// [`screen_section`]'s rows as one radio set: the roles in the Screen group, the rows from
    /// the first header on in a group under it. Under a note only the row the host or the
    /// preset leaves is drawn, greyed; with no row at all the note is the group's description.
    /// Offline, nothing is pickable.
    fn refresh_screens(&self, rows: Vec<ScreenRow>, note: Option<String>, online: bool) {
        let shown = (rows, note, online);
        if self.screens_shown.borrow().as_ref() == Some(&shown) {
            return;
        }
        let (rows, note) = (&shown.0, shown.1.as_deref());
        for (group, row) in self.screen_rows.borrow_mut().drain(..) {
            group.remove(&row);
        }
        let mut group = &self.screen_group;
        for r in rows {
            if let Some(header) = r.header {
                self.monitor_group
                    .set_title(&glib::markup_escape_text(header));
                group = &self.monitor_group;
            }
            let row = self.screen_row(r, note, online);
            group.add(&row);
            self.screen_rows.borrow_mut().push((group.clone(), row));
        }
        let description = match note {
            Some(note) if rows.is_empty() => note,
            _ => client::screen_hint(),
        };
        self.screen_group
            .set_description(Some(&glib::markup_escape_text(description)));
        self.screen_group
            .set_visible(!rows.is_empty() || note.is_some());
        self.monitor_group
            .set_visible(rows.iter().any(|r| r.header.is_some()));
        *self.screens_shown.borrow_mut() = Some(shown);
    }

    /// Drop the drawn rows, so the next refresh draws them from the cache even when it did not
    /// change: a refused pick leaves the radio the user moved.
    pub fn forget_screens(&self) {
        *self.screens_shown.borrow_mut() = None;
    }

    /// A Screen row, its radio checked as core says. Toggling it on writes the row's pick; the
    /// checked row and a greyed one have none.
    fn screen_row(&self, r: &ScreenRow, note: Option<&str>, online: bool) -> adw::ActionRow {
        let row = data_row(&r.label, &under(r, note));
        let radio = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .build();
        radio.set_group(Some(&self.screen_radios));
        radio.set_active(r.checked);
        row.add_prefix(&radio);
        row.set_activatable_widget(Some(&radio));
        row.set_sensitive(online && r.pickable);
        if let Some(pick) = r.pick.clone() {
            let (ctx, label) = (self.ctx.clone(), r.label.clone());
            radio.connect_toggled(move |radio| {
                if radio.is_active() && !ctx.quiet.get() {
                    ctx.act(Act::Screen {
                        req: ctx.request(),
                        pick: pick.clone(),
                        label: label.clone(),
                    })
                }
            });
        }
        row
    }

    /// One row per action the host grants this device; one it cannot run now stays, disabled,
    /// with the host's reason.
    fn refresh_actions(&self, actions: &[ActionInfo], online: bool) {
        let shown: ActionsShown = actions
            .iter()
            .map(|a| {
                (
                    a.id.clone(),
                    a.available && online,
                    a.unavailable_reason.clone(),
                )
            })
            .collect();
        if self.actions_shown.borrow().as_ref() == Some(&shown) {
            return;
        }
        for row in self.action_rows.borrow_mut().drain(..) {
            self.power_group.remove(&row);
        }
        for a in actions {
            let reason = match (&a.unavailable_reason, online) {
                (_, false) => desktop::desktop_hostcard_offline_hint().to_string(),
                (Some(r), true) if !a.available => r.clone(),
                _ => String::new(),
            };
            let row = action_row(a.label(), &reason);
            row.set_sensitive(a.available && online);
            {
                let (ctx, id, label, danger) = (
                    self.ctx.clone(),
                    a.id.clone(),
                    a.label().to_string(),
                    a.danger,
                );
                row.connect_activated(move |_| {
                    ctx.act(Act::HostAction {
                        req: ctx.request(),
                        action_id: id.clone(),
                        label: label.clone(),
                        danger,
                    })
                });
            }
            self.power_group.add(&row);
            self.action_rows.borrow_mut().push(row);
        }
        *self.actions_shown.borrow_mut() = Some(shown);
    }
}

/// A row that runs something when pressed. Its words may come from the host (an action's
/// title and reason): plain text, never markup.
fn action_row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .use_markup(false)
        .activatable(true)
        .build();
    if !subtitle.is_empty() {
        row.set_subtitle(subtitle);
    }
    row.add_suffix(&crate::widgets::lucide::row_icon("chevron-right"));
    row
}

/// A row whose words may come from the host (a monitor's label, a device's pairing name):
/// plain text, never markup.
fn data_row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .use_markup(false)
        .build();
    if !subtitle.is_empty() {
        row.set_subtitle(subtitle);
    }
    row
}

/// The host page's Screen section: core's rows and note under the preset its Connect uses,
/// the host's binding. No answer from the host is no section.
fn screen_section(
    t: Option<&Targets>,
    k: &KnownHost,
    presets: &[Preset],
) -> (Vec<ScreenRow>, Option<String>) {
    let Some(t) = t else {
        return (Vec::new(), None);
    };
    let bound = (k.preset_id.as_ref())
        .and_then(|id| presets.iter().find(|p| &p.id == id))
        .and_then(Preset::bound);
    (t.rows_under(bound), t.note_under(bound))
}

/// What a Screen row says under its name: the note on the row the host or the preset leaves,
/// else why it is greyed, else the role's hint, else a monitor's connector and mode.
fn under(r: &ScreenRow, note: Option<&str>) -> String {
    note.map(str::to_string)
        .or_else(|| r.reason.clone())
        .or_else(|| r.hint.map(str::to_string))
        .unwrap_or_else(|| r.detail.clone())
}

/// A row the host must be paired for: enabled with its purpose, or disabled with the reason.
fn gate(row: &adw::ActionRow, open: bool, purpose: &str, reason: &str) {
    row.set_sensitive(open);
    row.set_subtitle(if open { purpose } else { reason });
}

/// Only when the row is not being typed in and shows something else.
fn set_if_idle(row: &adw::EntryRow, text: &str) {
    let editing = row.has_focus() || row.focus_child().is_some();
    if !editing && row.text() != text {
        row.set_text(text);
    }
}

/// `a4b1c2d3…e4f5`: enough to compare with the host's own display, short enough to read.
fn short_fp(fp: &str) -> String {
    if fp.len() < 12 {
        return fp.to_string();
    }
    format!("{}\u{2026}{}", &fp[..8], &fp[fp.len() - 4..])
}

/// A typed value the store refuses goes back to the stored one, and the toast says why.
fn refuse(ctx: &Ctx, row: &adw::EntryRow, stored: &str, why: String) {
    ctx.toast(why);
    row.set_text(stored);
}

fn wire_name(ctx: &Ctx, row: &adw::EntryRow) {
    let ctx = ctx.clone();
    row.connect_apply(move |row| {
        let name = row.text().trim().to_string();
        if name.is_empty() {
            let stored = ctx.current.borrow().name.clone();
            return refuse(&ctx, row, &stored, client::hosts_error_name_empty().into());
        }
        ctx.edit(|h| {
            h.apply_edit(&HostEdit {
                name: Some(name),
                ..Default::default()
            });
        });
    });
}

/// The field under the address list: what is typed becomes one more address of the host
/// (`KnownHost::give_addr`). A refused entry stays in the field, and the toast says why.
fn wire_add_address(ctx: &Ctx, row: &adw::EntryRow) {
    let ctx = ctx.clone();
    row.connect_apply(move |row| match HostEdit::parse_address(&row.text()) {
        Ok((addr, port)) => {
            ctx.edit(|h| {
                h.give_addr(&addr, port);
            });
            row.set_text("");
        }
        Err(why) => ctx.toast(why),
    });
}

fn wire_macs(ctx: &Ctx, row: &adw::EntryRow) {
    let ctx = ctx.clone();
    row.connect_apply(move |row| match HostEdit::parse_macs(&row.text()) {
        Ok(macs) => ctx.edit(|h| {
            h.apply_edit(&HostEdit {
                macs: Some(macs),
                ..Default::default()
            });
        }),
        Err(why) => {
            let stored = ctx.current.borrow().mac.join(", ");
            refuse(&ctx, row, &stored, why);
        }
    });
}

fn confirm(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    verb: &str,
    on_yes: impl Fn() + 'static,
) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_responses(&[("cancel", common::common_cancel()), ("go", verb)]);
    dialog.set_response_appearance("go", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(Some("go"), move |_, _| on_yes());
    dialog.present(Some(parent));
}

/// Drop the pin and keep the record: the next connect pairs again. For a host reinstalled with
/// a new certificate, or one that should stop being trusted without losing its setup.
fn forget_identity(ctx: &Ctx, anchor: &adw::ActionRow) {
    let name = ctx.current.borrow().name.clone();
    let ctx = ctx.clone();
    confirm(
        anchor,
        &client::hostcard_forget_identity_title(&name),
        client::hostcard_forget_identity_body(),
        client::hostcard_forget_identity_confirm(),
        move || {
            let host = ctx.host.borrow().clone();
            let unpaired = pf_client_core::orchestrate::unpair_host(|known| host.index(known));
            ctx.stored(unpaired, desktop::desktop_hosts_save_failed);
        },
    );
}

/// Remove the record, its cached library and a default pointing at it, then leave its page.
fn remove_host(ctx: &Ctx, nav: &adw::NavigationView, anchor: &adw::ButtonRow) {
    let name = ctx.current.borrow().name.clone();
    let body = match ctx.current.borrow().invite {
        Some(_) => client::join_remove_body(),
        None => client::hostcard_remove_body(),
    };
    let (ctx, nav) = (ctx.clone(), nav.clone());
    confirm(
        anchor,
        &client::hostcard_remove_title(&name),
        body,
        common::common_remove(),
        move || {
            let host = ctx.host.borrow().clone();
            let gone = pf_client_core::orchestrate::forget_host(|known| host.index(known));
            if ctx.stored(gone, desktop::desktop_hostcard_remove_failed) {
                nav.pop_to_tag("main");
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A role row says its hint, a monitor its mode or why it is greyed; the row a deciding
    /// host leaves says the note instead.
    #[test]
    fn a_screen_row_says_note_reason_hint_or_mode() {
        let mut t: Targets = serde_json::from_str(
            r#"{"targets": [{"id": "own"},
                {"id": "HDMI-A-1", "label": "LG TV", "connector": "HDMI-A-1", "mode": "3840x2160@60"},
                {"id": "DP-1", "label": "Dell", "in_use_by": "Deck"}],
               "role": {"yours": "second", "host_default": "only", "offered": ["only", "second"]}}"#,
        )
        .unwrap();
        let said: Vec<String> = t.rows().iter().map(|r| under(r, t.note())).collect();
        assert_eq!(
            said,
            [
                client::screen_role_only_hint().to_string(),
                client::screen_role_second_hint().into(),
                "HDMI-A-1 \u{b7} 3840x2160@60".into(),
                client::screen_in_use("Deck"),
            ]
        );
        t.may_choose = false;
        let said: Vec<String> = t.rows().iter().map(|r| under(r, t.note())).collect();
        assert_eq!(said, [pf_l10n::host::apierr_screen_choice_not_granted()]);
    }

    /// Under a binding that pins the screen, the section is the preset's row, checked and
    /// greyed, with whose it is; without one it is the host's own rows.
    #[test]
    fn the_bound_preset_decides_the_screen_section() {
        let t: Targets = serde_json::from_str(
            r#"{"targets": [{"id": "own"}],
               "role": {"yours": "second", "host_default": "only", "offered": ["only", "main", "second"]}}"#,
        )
        .unwrap();
        let couch = Preset {
            id: "c".into(),
            name: "Couch".into(),
            accent: None,
            host_screen: Some("main".into()),
        };
        let mut k = KnownHost::default();
        let (rows, note) = screen_section(Some(&t), &k, std::slice::from_ref(&couch));
        assert_eq!((rows, note), (t.rows(), None), "no binding");
        k.preset_id = Some("c".into());
        let (rows, note) = screen_section(Some(&t), &k, &[couch]);
        let got: Vec<_> = rows
            .iter()
            .map(|r| (r.id.as_str(), r.checked, r.pickable))
            .collect();
        assert_eq!(got, [("main", true, false)]);
        assert_eq!(note, Some(client::screen_preset_decides("Couch")));
        assert_eq!(under(&rows[0], note.as_deref()), note.clone().unwrap());
    }
}
