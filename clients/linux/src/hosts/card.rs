//! One host card: a tile that says whether the host answers, two lines, and a menu of at most
//! five rows (design/linux-client-overhaul.md §2.2–2.3). Built from a [`CardModel`]; the page
//! rebuilds cards only when the models change, so an open menu survives an unchanged probe
//! sweep. Everything else about a host is on its page.

use super::model::{CardKind, CardModel, Preset, Status};
use super::{Act, HostRef, HostsMsg};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use pf_client_core::host_status::{Found, Tile};
use pf_client_core::library::initials;
use pf_l10n::client;
use std::cell::RefCell;
use std::collections::HashSet;

/// The card for `m`, wrapped in the FlowBox child the page appends: the tile, the name over
/// one line, and ⓘ on a saved card. `presets` feeds Connect with ▸. A click connects, wakes
/// first, or on this device's own host opens its library.
pub fn build(
    m: &CardModel,
    presets: &[Preset],
    identity: &(String, String),
    sender: &relm4::Sender<HostsMsg>,
) -> gtk::FlowBoxChild {
    let paired = matches!(m.kind, CardKind::Saved { paired: true, .. });
    let state = match m.kind {
        CardKind::Discovered(found) if !m.status.connecting() => found.tile,
        _ => m.status.tile(paired),
    };
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    // `activatable`: the card's fill lifts under the pointer (data/style.css lifts its edge).
    row.add_css_class("card");
    row.add_css_class("activatable");
    row.add_css_class("pf-host-card");
    row.set_size_request(280, -1);
    row.append(&tile(m, state, identity));

    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
    text.append(&name_line(m, state));
    text.append(&status_line(m));
    row.append(&text);

    let host = saved_ref(m);
    if let Some(host) = &host {
        // The address is identity for a machine, not what a click does: it lives on the host
        // page and here, one hover away (design/apple-touch-ui-overhaul.md P4).
        // A host joined through an invite has none.
        if m.request.host.invite.is_none() {
            row.set_tooltip_text(Some(&m.address));
        }
        // libadwaita's circular button: a 34 px target for a pointer.
        let info = crate::widgets::lucide::button("info");
        info.set_tooltip_text(Some(client::hostcard_details_hint()));
        info.update_property(&[gtk::accessible::Property::Label(
            &client::hostcard_details_a11y(&m.name),
        )]);
        info.set_valign(gtk::Align::Center);
        info.add_css_class("flat");
        info.add_css_class("circular");
        let (sender, host) = (sender.clone(), host.clone());
        info.connect_clicked(move |_| sender.emit(HostsMsg::Act(Act::Details(host.clone()))));
        row.append(&info);
    } else {
        row.add_css_class("pf-discovered");
    }

    let child = gtk::FlowBoxChild::new();
    child.set_child(Some(&row));
    let said = format!("{}, {}", m.name, line_text(m));
    child.update_property(&[gtk::accessible::Property::Label(&said)]);
    if m.status.connecting() {
        child.set_sensitive(false);
    }
    {
        let (sender, m) = (sender.clone(), m.clone());
        child.connect_activate(move |_| sender.emit(HostsMsg::Act(click(&m))));
    }
    if let Some(host) = host {
        let (menu, actions) = menu(m, &host, presets, sender);
        row.insert_action_group("card", Some(&actions));
        attach_menu(&child, &row, &menu);
    }
    child
}

/// What a click on the card does. This device's own host has nothing to stream, so its games
/// open. An invite that ended joins nothing, so the host's page opens, which removes it.
fn click(m: &CardModel) -> Act {
    let ended = m.request.host.invite.as_ref().is_some_and(|i| i.ended);
    let req = m.request.clone();
    match saved_ref(m).filter(|_| ended) {
        Some(host) => Act::Details(host),
        None if m.local() => Act::Library(req),
        None if m.wake_first() => Act::WakeConnect(req),
        None => Act::Connect(req),
    }
}

/// A saved card's record, `None` for a discovered one.
fn saved_ref(m: &CardModel) -> Option<HostRef> {
    let CardKind::Saved { id, .. } = &m.kind else {
        return None;
    };
    Some(HostRef {
        id: id.clone(),
        addr: m.request.host.addr.clone(),
        port: m.request.host.port,
    })
}

/// The rounded square that stands for a host on its card, on its page (`large`) and in the
/// Library. It holds the OS mark, which says which machine this is better than its initials,
/// or the initials where there is no mark. `state` picks the fill; `None` is the plain grey of
/// a place that does not know whether the host answers.
pub(crate) fn host_face(os: &str, name: &str, state: Option<Tile>, large: bool) -> adw::Bin {
    let mark: gtk::Widget = if let Some(icon) = os_icon_name(os) {
        let image = gtk::Image::from_icon_name(&icon);
        image.set_pixel_size(if large { 36 } else { 24 });
        image.upcast()
    } else {
        gtk::Label::builder()
            .label(initials(name))
            .css_classes([if large { "title-1" } else { "title-3" }])
            .build()
            .upcast()
    };
    let face = face(&mark, state);
    if large {
        face.add_css_class("pf-large");
    }
    face
}

/// `mark` centred in the square, in `state`'s fill (data/style.css).
fn face(mark: &impl IsA<gtk::Widget>, state: Option<Tile>) -> adw::Bin {
    mark.set_halign(gtk::Align::Center);
    mark.set_valign(gtk::Align::Center);
    // A Bin gives the mark the whole square, and the mark centres itself in it.
    let face = adw::Bin::builder()
        .child(mark)
        .css_classes(["pf-host-tile"])
        .build();
    match state {
        Some(Tile::Lit) => face.add_css_class("pf-lit"),
        Some(Tile::Outline) => face.add_css_class("pf-outline"),
        Some(Tile::Asleep) => mark.add_css_class("dim-label"),
        None => {}
    }
    face
}

/// The card's tile: the host's square, a spinner in it while connecting, and on its corner the
/// profile this device plays as.
fn tile(m: &CardModel, state: Tile, identity: &(String, String)) -> gtk::Widget {
    let face = if m.status.connecting() {
        let spinner = adw::Spinner::new();
        spinner.set_size_request(24, 24);
        face(&spinner, Some(state))
    } else {
        host_face(&m.os, &m.name, Some(state), false)
    };
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&face));
    overlay.set_valign(gtk::Align::Center);
    if let CardKind::Saved {
        profile: Some(pick),
        pinned: None,
        ..
    } = &m.kind
    {
        let badge = adw::Avatar::new(20, Some(&pick.display_name), true);
        badge.set_halign(gtk::Align::End);
        badge.set_valign(gtk::Align::End);
        badge.set_tooltip_text(Some(&pick.display_name));
        if let Some(url) = &pick.avatar {
            super::picture::show(&badge, url, m.request.host.api(identity));
        }
        overlay.add_overlay(&badge);
    }
    overlay.upcast()
}

/// The most a card's line asks for, in characters. The grid fits its columns to the widest
/// card, so an unbounded game title would leave the page with one column.
const LINE_CHARS: i32 = 24;

/// Line one: the name, in quieter ink while the host sleeps, then the default host's star.
fn name_line(m: &CardModel, state: Tile) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let name = gtk::Label::builder()
        .label(&m.name)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(LINE_CHARS)
        .css_classes(["heading"])
        .build();
    if state == Tile::Asleep {
        name.add_css_class("dim-label");
    }
    line.append(&name);
    if matches!(
        m.kind,
        CardKind::Saved {
            is_default: true,
            pinned: None,
            ..
        }
    ) {
        let star = crate::widgets::lucide::icon("star", 12);
        star.add_css_class("pf-star");
        star.set_tooltip_text(Some(client::hostcard_default_host()));
        line.append(&star);
    }
    line
}

/// Line two's words, also the card's accessible description: a saved card's status, a found
/// card's address after "Pairing required" when a click pairs first ([`Found`]), then the host
/// screen.
fn line_text(m: &CardModel) -> String {
    let words = match &m.kind {
        CardKind::Saved { .. } => m.status.sentence(),
        CardKind::Discovered(_) if m.status.connecting() => m.status.sentence(),
        CardKind::Discovered(found) if found.pairs => format!(
            "{} \u{b7} {}",
            client::hostcard_status_pairing_required(),
            m.address
        ),
        CardKind::Discovered(_) => m.address.clone(),
    };
    match &m.screen {
        Some(screen) => format!("{words} \u{b7} {screen}"),
        None => words,
    }
}

/// Line two: a lock where a click pairs first, the words, and the preset chip at the line's
/// end. The chip says what a click connects with; the words shorten, never the chip. Only a
/// game up reads in colour: the tile says whether the host answers.
fn status_line(m: &CardModel) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    if matches!(m.kind, CardKind::Discovered(Found { pairs: true, .. })) && !m.status.connecting() {
        let lock = crate::widgets::lucide::icon("lock", 12);
        lock.add_css_class("dim-label");
        line.append(&lock);
    }
    let words = gtk::Label::builder()
        .label(line_text(m))
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(LINE_CHARS)
        .css_classes(["caption"])
        .build();
    words.add_css_class(if matches!(m.status, Status::Playing(_)) {
        "success"
    } else {
        "dim-label"
    });
    line.append(&words);
    if let Some(p) = &m.chip {
        line.append(&preset_pill(p));
    }
    line
}

/// At most five rows and one submenu (design/linux-client-overhaul.md §2.3), led by Resume while
/// this device's game runs there. A pinned card is a shortcut: it browses, hands out its link
/// and unpins itself. This device's own host offers no Connect with, no Wake and no Use as
/// controller. A host that answers offers Use as controller in the row a sleeping one gives
/// Wake. A host with an invite is only ever joined, so no row asks it anything, and once the
/// invite ended none connects.
fn menu(
    m: &CardModel,
    host: &HostRef,
    presets: &[Preset],
    sender: &relm4::Sender<HostsMsg>,
) -> (gio::Menu, gio::SimpleActionGroup) {
    let CardKind::Saved {
        paired,
        pinned,
        profile,
        local,
        ..
    } = &m.kind
    else {
        unreachable!("only saved cards carry a menu");
    };
    let invite = m.request.host.invite.as_ref();
    let actions = gio::SimpleActionGroup::new();
    let add = |name: &str, act: Box<dyn Fn() -> Act>| {
        let a = gio::SimpleAction::new(name, None);
        let sender = sender.clone();
        a.connect_activate(move |_, _| sender.emit(HostsMsg::Act(act())));
        actions.add_action(&a);
    };
    let pin_id = pinned.as_ref().map(|(id, _)| id.clone());
    if let Some(game) = &m.resume {
        let mut req = m.request.clone();
        req.launch = Some(game.id.clone());
        add("resume", Box::new(move || Act::Connect(req.clone())));
    }
    {
        let req = m.request.clone();
        add("library", Box::new(move || Act::Library(req.clone())));
    }
    {
        let (host, preset) = (host.clone(), pin_id.clone());
        add(
            "copy-link",
            Box::new(move || Act::CopyLink {
                host: host.clone(),
                preset: preset.clone(),
            }),
        );
    }
    {
        let req = m.request.clone();
        add(
            "switch-profile",
            Box::new(move || Act::SwitchProfile(req.clone())),
        );
    }
    {
        let host = host.clone();
        add("details", Box::new(move || Act::Details(host.clone())));
    }
    {
        let key = m.request.card_key();
        add("disconnect", Box::new(move || Act::Disconnect(key.clone())));
    }
    {
        let mut req = m.request.clone();
        req.controller = true;
        add("controller", Box::new(move || Act::Connect(req.clone())));
    }
    {
        let (mac, addr) = (m.request.host.mac.clone(), m.request.host.addr.clone());
        add(
            "wake",
            Box::new(move || Act::Wake {
                mac: mac.clone(),
                addr: addr.clone(),
            }),
        );
    }
    if let Some(preset_id) = pin_id.clone() {
        let host = host.clone();
        add(
            "unpin",
            Box::new(move || Act::Unpin {
                host: host.clone(),
                preset_id: preset_id.clone(),
            }),
        );
    }
    {
        // A one-off: it shapes this connect and never rebinds the host. `""` is Default
        // settings, a real choice on a bound host.
        let a = gio::SimpleAction::new("connect-with", Some(glib::VariantTy::STRING));
        let (sender, req, wake) = (sender.clone(), m.request.clone(), m.wake_first());
        a.connect_activate(move |_, param| {
            let mut req = req.clone();
            req.preset = Some(param.and_then(|p| p.str()).unwrap_or("").to_string());
            sender.emit(HostsMsg::Act(if wake {
                Act::WakeConnect(req)
            } else {
                Act::Connect(req)
            }));
        });
        actions.add_action(&a);
    }

    let menu = gio::Menu::new();
    if let Some(game) = &m.resume {
        menu.append(
            Some(&client::lib_resume_title(&game.title)),
            Some("card.resume"),
        );
    }
    if pinned.is_some() {
        if *paired && invite.is_none() {
            menu.append(
                Some(client::hostcard_browse_library()),
                Some("card.library"),
            );
        }
        if invite.is_none() {
            menu.append(Some(client::hostcard_copy_link()), Some("card.copy-link"));
        }
        menu.append(Some(client::hostcard_unpin_card()), Some("card.unpin"));
        return (menu, actions);
    }
    if matches!(m.status, Status::Streaming | Status::Controller) {
        menu.append(
            Some(pf_l10n::common::common_disconnect()),
            Some("card.disconnect"),
        );
    }
    if !presets.is_empty() && !local && !invite.is_some_and(|i| i.ended) {
        let with = gio::Menu::new();
        for (label, id) in std::iter::once((client::hostcard_default_settings(), ""))
            .chain(presets.iter().map(|p| (p.name.as_str(), p.id.as_str())))
        {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(Some("card.connect-with"), Some(&id.to_variant()));
            with.append_item(&item);
        }
        menu.append_submenu(Some(client::hostcard_connect_with()), &with);
    }
    if invite.is_some() {
        menu.append(Some(client::hostcard_details()), Some("card.details"));
        return (menu, actions);
    }
    // The library fetch authenticates as this device, so only a paired host serves it.
    if *paired {
        menu.append(
            Some(client::hostcard_browse_library()),
            Some("card.library"),
        );
    }
    if !m.status.live() && !m.request.host.mac.is_empty() && !local {
        menu.append(Some(client::hostcard_wake()), Some("card.wake"));
    }
    // A pad session needs the host up and this device free of a session with it.
    if *paired && !local && matches!(m.status, Status::Online | Status::Playing(_)) {
        menu.append(
            Some(client::hostcard_use_as_controller()),
            Some("card.controller"),
        );
    }
    if profile.is_some() {
        menu.append(
            Some(client::hostcard_switch_profile()),
            Some("card.switch-profile"),
        );
    }
    menu.append(Some(client::hostcard_copy_link()), Some("card.copy-link"));
    menu.append(Some(client::hostcard_details()), Some("card.details"));
    (menu, actions)
}

/// Right-click, a long press, or the Menu key (Shift+F10) opens the card's menu at the pointer.
fn attach_menu(child: &gtk::FlowBoxChild, anchor: &gtk::Box, menu: &gio::Menu) {
    let popover = gtk::PopoverMenu::from_model(Some(menu));
    popover.set_parent(anchor);
    popover.set_has_arrow(false);
    {
        let popover = popover.clone();
        anchor.connect_destroy(move |_| popover.unparent());
    }
    let at = |popover: &gtk::PopoverMenu, x: f64, y: f64| {
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.popup();
    };
    let right = gtk::GestureClick::builder().button(3).build();
    {
        let popover = popover.clone();
        right.connect_pressed(move |_, _, x, y| at(&popover, x, y));
    }
    anchor.add_controller(right);
    let long = gtk::GestureLongPress::new();
    long.set_touch_only(true);
    {
        let popover = popover.clone();
        long.connect_pressed(move |_, x, y| at(&popover, x, y));
    }
    anchor.add_controller(long);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |_, key, _, state| {
        let menu_key = key == gdk::Key::Menu
            || (key == gdk::Key::F10 && state.contains(gdk::ModifierType::SHIFT_MASK));
        if !menu_key {
            return glib::Propagation::Proceed;
        }
        popover.set_pointing_to(None);
        popover.popup();
        glib::Propagation::Stop
    });
    child.add_controller(keys);
}

/// The OS-icon tokens this shell ships symbolic art for (`data/icons/.../pf-os-<t>-symbolic.svg`,
/// embedded via gresource): the families a chain can land on, plus the distro leaves that earn
/// their own mark because "a Bazzite box" and "a Fedora box" are different machines to the person
/// reading the card. Chains walk most-specific-first, so a distro without a mark of its own still
/// lands on its family's and finally on plain Tux.
const OS_ICON_TOKENS: &[&str] = &[
    "windows", "apple", "linux", "steam", "ubuntu", "fedora", "arch", "debian", "nixos",
    "opensuse", "bazzite", "cachyos", "nobara", "omarchy",
];

/// The symbolic icon name for an advertised chain, or `None` when the host doesn't advertise
/// one / nothing in the chain is recognized-and-drawable.
pub fn os_icon_name(chain: &str) -> Option<String> {
    let token = crate::os::os_icon_tokens(chain)
        .into_iter()
        .find(|t| OS_ICON_TOKENS.contains(&t.as_str()))?;
    Some(format!("pf-os-{token}-symbolic"))
}

/// A preset chip in that preset's colour. `accent` is the field the catalog schema reserved
/// for this — without it every preset is the same grey. No colour keeps the neutral pill, so
/// the palette stays opt-in.
pub fn preset_pill(p: &Preset) -> gtk::Widget {
    let label = gtk::Label::new(Some(&p.name));
    label.add_css_class("pf-pill");
    label.set_valign(gtk::Align::Center);
    let Some(hex) = p.accent.as_deref().filter(|h| is_hex_colour(h)) else {
        label.add_css_class("pf-neutral");
        return label.upcast();
    };
    label.add_css_class(&tint_class(hex));
    label.upcast()
}

/// The CSS class that tints a pill with `hex`, registering its rule on the display the first
/// time that colour is seen. The colour is user data, so the rule is generated once per
/// distinct colour and added display-wide; a redraw reuses it.
fn tint_class(hex: &str) -> String {
    thread_local! {
        static REGISTERED: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    }
    let class = format!("pf-tint-{}", &hex[1..]);
    REGISTERED.with_borrow_mut(|seen| {
        if seen.contains(&class) {
            return;
        }
        if let Some(display) = gdk::Display::default() {
            let provider = gtk::CssProvider::new();
            provider.load_from_string(&format!(
                ".pf-pill.{class} {{ color: {hex}; background: alpha({hex}, 0.18); }}"
            ));
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            seen.insert(class.clone());
        }
    });
    class
}

/// `#RRGGBB` only — the value is interpolated into CSS, so anything else is refused rather
/// than injected.
fn is_hex_colour(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(status: Status, kind: CardKind, screen: Option<&str>) -> CardModel {
        CardModel {
            key: super::super::ConnectRequest::default().card_key(),
            name: "Desk".into(),
            address: "10.0.0.2:9777".into(),
            os: String::new(),
            status,
            chip: None,
            screen: screen.map(String::from),
            kind,
            request: super::super::ConnectRequest::default(),
            resume: None,
            last_used: None,
        }
    }

    /// One line under the name: the screen follows the sentence, and a found card says where
    /// it is.
    #[test]
    fn a_card_says_one_line() {
        let saved = CardKind::Saved {
            id: None,
            paired: true,
            pinned: None,
            is_default: false,
            profile: None,
            local: false,
        };
        let line = line_text(&card(Status::Online, saved, Some("LG TV")));
        assert_eq!(line, format!("{} \u{b7} LG TV", Status::Online.sentence()));
        let found = |pair_optional| CardKind::Discovered(Found::of(pair_optional, true));
        assert_eq!(
            line_text(&card(Status::Online, found(true), None)),
            "10.0.0.2:9777"
        );
        let pairs = line_text(&card(Status::Online, found(false), None));
        let lead = client::hostcard_status_pairing_required();
        assert_eq!(pairs, format!("{lead} \u{b7} 10.0.0.2:9777"));
    }

    /// The actions a card's menu offers, submenus by their label.
    fn offers(m: &CardModel) -> Vec<String> {
        let couch = Preset {
            id: "c".into(),
            name: "Couch".into(),
            accent: None,
            host_screen: None,
        };
        let (sender, _keep) = relm4::channel();
        let (menu, _) = menu(m, &saved_ref(m).unwrap(), &[couch], &sender);
        let word = |i, name| menu.item_attribute_value(i, name, None);
        (0..menu.n_items())
            .filter_map(|i| word(i, "action").or_else(|| word(i, "label")))
            .filter_map(|v| v.str().map(str::to_string))
            .collect()
    }

    /// A paired host that answers offers Use as controller, and one this device already has a
    /// session with does not.
    #[test]
    fn a_host_that_answers_offers_use_as_controller() {
        let of = |status, paired| {
            let saved = CardKind::Saved {
                id: Some("id".into()),
                paired,
                pinned: None,
                is_default: false,
                profile: None,
                local: false,
            };
            offers(&card(status, saved, None)).contains(&"card.controller".to_string())
        };
        assert!(of(Status::Online, true));
        assert!(of(Status::Playing("Hades".into()), true));
        assert!(!of(Status::Online, false));
        for taken in [Status::OfflineWakes, Status::Streaming, Status::Controller] {
            assert!(!of(taken, true));
        }
    }

    /// A host joined through an invite offers the join and its page, which removes it. Once the
    /// invite ended it offers the page alone, and a click opens it.
    #[test]
    fn an_invite_leaves_a_card_the_join_and_its_page() {
        let saved = |pinned: bool| CardKind::Saved {
            id: Some("id".into()),
            paired: true,
            pinned: pinned.then(|| ("c".into(), "Couch".into())),
            is_default: false,
            profile: None,
            local: false,
        };
        let of = |ended: Option<bool>, pinned| {
            let status = ended.map_or(Status::OfflineWakes, Status::of_invite);
            let mut m = card(status, saved(pinned), None);
            m.request.host.mac = vec!["aa:bb:cc:dd:ee:ff".into()];
            m.request.host.invite = ended.map(|ended| {
                Box::new(crate::trust::HostInvite {
                    server: "a.example".into(),
                    secret: [0; 10],
                    pq: [0; 32],
                    rejoin: None,
                    ended,
                })
            });
            m
        };
        let with = client::hostcard_connect_with();
        let all = [
            with,
            "card.library",
            "card.wake",
            "card.copy-link",
            "card.details",
        ];
        assert_eq!(offers(&of(None, false)), all);
        assert_eq!(offers(&of(Some(false), false)), [with, "card.details"]);
        assert_eq!(offers(&of(Some(true), false)), ["card.details"]);
        for ended in [false, true] {
            assert_eq!(offers(&of(Some(ended), true)), ["card.unpin"]);
        }
        assert!(matches!(click(&of(None, false)), Act::WakeConnect(_)));
        assert!(matches!(click(&of(Some(false), false)), Act::Connect(_)));
        for pinned in [false, true] {
            assert!(matches!(click(&of(Some(true), pinned)), Act::Details(_)));
        }
    }
}
