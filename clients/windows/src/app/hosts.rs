//! The Hosts destination: saved hosts as cards in the bands the device's host sort asks for
//! (`host_order`), the hosts found on this network under them, and the Add host sheet. A click
//! on a card connects; its ⓘ opens the host's page ([`super::host_page`]), where everything
//! about the host that is not "connect to it" lives.

use super::connect::initiate;
use super::library::open_library;
use super::style::*;
use super::{lucide, saved, AsyncSetState, ConnectRequest, Svc};
use crate::trust::{HostEdit, KnownHosts, Settings};
use pf_client_core::discovery::Adverts;
use pf_client_core::display_targets::{self, BoundPreset, DisplayTarget, Pick, Targets};
use pf_client_core::host_list::{self, HostEntry};
use pf_client_core::host_order::{self, Arrangeable};
use pf_client_core::host_status::{Found, Status};
use pf_client_core::orchestrate::HostTarget;
use pf_client_core::trust::KnownHost;
use pf_fluent::{Palette, Token};
use pf_l10n::{client, common, desktop};
use std::cell::RefCell;
use std::rc::Rc;
use windows_reactor::*;

/// The narrowest a card gets before the grid drops a column, and the gap between cards.
const CARD_MIN_WIDTH: f64 = 280.0;
const CARD_GAP: f64 = 12.0;
/// The card's tile, the inset round it, and the width the trailing ⓘ takes from the text.
const TILE: f64 = 44.0;
const PAD: f64 = 14.0;
const INFO_WIDTH: f64 = 36.0;

/// Which saved record a per-host action means. NOT the fingerprint: a host added by address
/// has none, and keying on `""` matched the first such record. `addr`/`port` are the fallback
/// for a record older than the minted ids, and are also why the id is the durable key: the
/// host's page can change them under itself.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct HostRef {
    pub(crate) id: Option<String>,
    pub(crate) addr: String,
    pub(crate) port: u16,
    pub(crate) name: String,
}

impl HostRef {
    pub(super) fn of(h: &KnownHost) -> Self {
        Self {
            id: h.id.clone(),
            addr: h.addr.clone(),
            port: h.port,
            name: h.name.clone(),
        }
    }

    /// The record this names, if it is still in the store.
    pub(super) fn index(&self, known: &KnownHosts) -> Option<usize> {
        known.index_of_card(self.id.as_deref(), &self.addr, self.port)
    }

    /// One string per record — the minted id, or addr:port for a record older than ids.
    pub(super) fn seed_key(&self) -> String {
        self.id
            .clone()
            .unwrap_or_else(|| format!("{}:{}", self.addr, self.port))
    }
}

/// The hosts page's props: the services, the root's discovery and probe state, and the Add
/// host sheet's root state. Equal on the values alone.
#[derive(Clone)]
pub(crate) struct HostsProps {
    pub(crate) svc: Svc,
    pub(crate) hosts: Adverts,
    /// Who answered the last probe sweep as themselves: the whole of a lit tile. A routed
    /// host (Tailscale/VPN) that never advertises reads Online here, and a sleeping one whose
    /// advert has not aged out yet reads Offline.
    pub(crate) probed: crate::trust::Presence,
    pub(crate) show_add: bool,
    /// The Add host sheet's entrance (0 → 1): opacity and rise.
    pub(crate) add_anim: f64,
    /// Bumped when an action changes what the page should SHOW without changing any state it
    /// already reads: a pin, a screen pick, a new record.
    pub(crate) hosts_rev: u64,
    /// The width the page has beside the pane, which the card columns follow.
    pub(crate) width: f64,
    pub(crate) set_show_add: AsyncSetState<bool>,
}

impl PartialEq for HostsProps {
    fn eq(&self, other: &Self) -> bool {
        self.svc == other.svc
            && self.hosts == other.hosts
            && self.probed == other.probed
            && self.show_add == other.show_add
            && self.add_anim == other.add_anim
            && self.hosts_rev == other.hosts_rev
            && self.width == other.width
    }
}

/// A text box's live value and the value it opened with. The box shows `seed` and writes
/// every keystroke to `live`, which a click reads; re-declaring the live value would move
/// the caret on every redraw.
#[derive(Default)]
pub(super) struct Draft<T> {
    pub(super) seed: T,
    pub(super) live: Rc<RefCell<T>>,
}

impl<T: Clone> Draft<T> {
    pub(super) fn reset(&mut self, value: T) {
        *self.live.borrow_mut() = value.clone();
        self.seed = value;
    }
}

/// The Add host sheet's fields.
#[derive(Default)]
struct AddDrafts {
    name: Draft<String>,
    addr: Draft<String>,
    port: Draft<String>,
    mac: Draft<String>,
}

/// The hosts page. Its own state is the Add host sheet: the drafts, and what the last Add
/// was refused for.
pub(crate) struct HostsPage {
    add: AddDrafts,
    refused: String,
    /// The sheet was up at the last props, so its next opening starts it afresh.
    was_open: bool,
}

impl HostsPage {
    fn fresh_sheet(&mut self) {
        let a = &mut self.add;
        a.name.reset(String::new());
        a.addr.reset(String::new());
        a.port
            .reset(pf_client_core::deeplink::DEFAULT_PORT.to_string());
        a.mac.reset(String::new());
        self.refused.clear();
    }
}

impl Component for HostsPage {
    type Input = HostsProps;
    /// What an Add was refused for; empty clears it.
    type Message = String;

    fn create(props: &HostsProps, _cx: &ComponentContext<Self>) -> Self {
        let mut page = HostsPage {
            add: AddDrafts::default(),
            refused: String::new(),
            was_open: props.show_add,
        };
        page.fresh_sheet();
        page
    }

    fn input_changed(&mut self, props: &HostsProps, _cx: &ComponentContext<Self>) {
        if props.show_add && !self.was_open {
            self.fresh_sheet();
        }
        self.was_open = props.show_add;
    }

    fn update(&mut self, refused: String, _cx: &ComponentContext<Self>) {
        self.refused = refused;
    }

    fn view(&self, props: &HostsProps, cx: &mut ViewContext<Self>) -> View {
        hosts_page(self, props, cx.callback(|refused: String| refused))
    }
}

/// Re-query mDNS. The browse runs for the app's lifetime, and `mdns-sd` backs its re-query
/// interval off to as much as an hour — so a host that appeared since startup, or whose
/// announcement was lost to multicast, may need an actual ask.
pub(super) fn rescan(svc: &Svc) {
    if let Some(r) = svc.ctx.shared.rescan.lock().unwrap().as_ref() {
        r.request();
    }
    svc.note(client::hosts_scanning().to_string());
}

/// A click on a saved host: a wake packet first when the probe did not reach it and it has a
/// MAC, then the dial at once. Looking unreachable is not unreachable (a routed host answers
/// a dial it never advertised for); only a failed dial falls into the "Waking…" wait. This
/// device's own host has nothing to stream: the click opens its library.
pub(super) fn connect_saved(svc: &Svc, target: ConnectRequest, online: bool) {
    if is_here(&target.host) {
        open_library(svc, target);
    } else {
        initiate(&svc.ctx, target, !online, &svc.set_screen, &svc.set_status);
    }
}

/// Whether `k` is the default host the player chose: the saved pointer names it. With one paired
/// host and nothing chosen there is none, though Start in opens that host.
pub(super) fn chose_default(settings: &Settings, k: &KnownHost) -> bool {
    k.id.is_some() && settings.default_host == k.id
}

/// Whether `host` is this device's own host, by the probe sweep's loopback ask.
pub(super) fn is_here(host: &HostTarget) -> bool {
    (host.pin()).is_some_and(pf_client_core::trust::local::is_this_device)
}

/// What a saved host's card says under its name, from the probe sweep and what the host has
/// up. This shell covers its window while it connects, so no card shows a session.
pub(super) fn status_of(k: &KnownHost, online: bool, auto_wake: bool) -> Status {
    let playing = match online && k.answers() {
        true => pf_client_core::library::now_playing(&k.fp_hex),
        false => String::new(),
    };
    let here = pf_client_core::trust::local::is_this_device(&k.fp_hex);
    Status::of(k, online, None, &playing, auto_wake, here)
}

/// The status sentence, then `detail` after a dot: "Online · Streams LG TV", cut at its end.
/// A running game reads in green; the tile says whether the host answers.
pub(super) fn status_line(pal: &Palette, status: &Status, detail: Option<&str>) -> TextBlock {
    let ink = match status {
        Status::Playing(_) => Token::SystemSuccess,
        _ => Token::SecondaryText,
    };
    text(joined(&status.sentence(), detail))
        .font_size(12.0)
        .text_trimming(TextTrimming::CharacterEllipsis)
        .vertical_alignment(VerticalAlignment::Center)
        .foreground(pal.get(ink))
}

/// `lead`, then `rest` after a dot where there is one.
fn joined(lead: &str, rest: Option<&str>) -> String {
    match rest.filter(|r| !r.is_empty()) {
        Some(rest) => format!("{lead} \u{b7} {rest}"),
        None => lead.to_string(),
    }
}

/// The preset a click connects with, as a pill: a dot in the preset's own colour and its name
/// on a tint of it. A value that is no colour falls back to grey rather than being trusted.
/// A pinned card's is `strong`: the preset is what that card is.
fn preset_chip(pal: &Palette, name: &str, accent: Option<&str>, strong: bool) -> View {
    let colour = accent
        .and_then(super::settings::hex_color)
        .unwrap_or(Color::rgb(128, 128, 128));
    let tint = Color {
        a: if strong { 56 } else { 30 },
        ..colour
    };
    let label = muted(pal, name)
        .font_size(12.0)
        .vertical_alignment(VerticalAlignment::Center);
    Border::new()
        .content(
            hstack((
                blank(7.0, 7.0)
                    .background(colour)
                    .corner_radius(3.5)
                    .vertical_alignment(VerticalAlignment::Center),
                match strong {
                    true => label.font_weight(FontWeight::SEMI_BOLD),
                    false => label,
                },
            ))
            .spacing(5.0),
        )
        .background(tint)
        .corner_radius(10.0)
        .padding(edges(8.0, 2.0, 9.0, 3.0))
        .vertical_alignment(VerticalAlignment::Center)
        .into()
}

/// The saved profile's disc on the tile's top corner.
fn tile_badge(face: impl Into<View>) -> View {
    Border::new()
        .content(face)
        .background(ThemeBrush::SolidBackground)
        .corner_radius(9.0)
        .padding(uniform(1.5))
        .horizontal_alignment(HorizontalAlignment::Right)
        .vertical_alignment(VerticalAlignment::Top)
        .margin(edges(0.0, -4.0, -4.0, 0.0))
        .into()
}

/// What one card shows: a saved host's or a found one's.
pub(super) struct Face<'a> {
    pub(super) name: &'a str,
    pub(super) os: &'a str,
    pub(super) tile: Tile,
    /// Under the name: the status with the preset chip whole at its end, or the address.
    pub(super) line: View,
    /// The default host's star, after its name.
    pub(super) star: bool,
    pub(super) profile: Option<View>,
    /// address:port, on hover.
    pub(super) tooltip: String,
    /// Found on the network and not saved: no fill until the pointer is over it.
    pub(super) found: bool,
}

/// The card's chrome as a WinUI button's resources: a card's corners, and a hairline that
/// lifts with the fill under the pointer. High contrast keeps the system button.
fn card_chrome(pal: &Palette, found: bool) -> ResourceOverrides {
    let corners = corners(RADIUS_CARD);
    let (Brush::Solid(line), Brush::Solid(lift)) =
        (pal.get(Token::DividerStroke), pal.get(Token::SurfaceStroke))
    else {
        return corners;
    };
    let chrome = corners
        .set("ButtonBorderBrush", line)
        .set("ButtonBorderBrushPointerOver", lift)
        .set("ButtonBorderBrushPressed", line);
    match found {
        true => chrome.set("ButtonBackground", Color::transparent()),
        false => chrome,
    }
}

/// One host card: the tile, then the name over one line, all one button, so the card takes
/// focus, Enter and the button's hover and pressed states. The text never stands taller than
/// the tile, so the tile's inset is the same on three sides. `info` is the trailing ⓘ, a
/// SIBLING of the button so a click on it never also connects; `menu` opens on a right-click,
/// a long press or Shift+F10.
pub(super) fn host_card(
    pal: &Palette,
    face: Face,
    click: impl Fn() + 'static,
    info: Option<(String, Box<dyn Fn()>)>,
    menu: Option<Menu>,
) -> View {
    let mut tile: Vec<View> = vec![host_tile(pal, face.name, face.os, face.tile, TILE).into()];
    tile.extend(face.profile.map(tile_badge));

    // A host that doesn't answer steps back with its tile.
    let name = text(face.name)
        .font_size(15.0)
        .font_weight(FontWeight::SEMI_BOLD)
        .text_trimming(TextTrimming::CharacterEllipsis);
    let name = match face.tile {
        Tile::Asleep => name.foreground(pal.get(Token::SecondaryText)),
        _ => name,
    };
    // Left-aligned, the grid is as wide as the name and its star: the star stays beside a
    // short name, and a long one gives way to it.
    let name: View = match face.star {
        true => Grid::new()
            .children((
                name.grid_column(0)
                    .vertical_alignment(VerticalAlignment::Center),
                lucide::mark("star")
                    .font_size(11.0)
                    .foreground(ThemeBrush::AccentText)
                    .automation_name(client::hostcard_default_host())
                    .grid_column(1)
                    .vertical_alignment(VerticalAlignment::Center)
                    .tooltip(client::hostcard_default_host()),
            ))
            .columns([GridLength::STAR, GridLength::Auto])
            .column_spacing(6.0)
            .horizontal_alignment(HorizontalAlignment::Left)
            .into(),
        false => name.into(),
    };
    // The button's border and padding (1 + 11, 5 and 6) leave the rest of PAD to this margin.
    let row = Grid::new()
        .children((
            Grid::new()
                .children(tile)
                .width(TILE)
                .height(TILE)
                .grid_column(0),
            vstack((name, face.line))
                .spacing(3.0)
                .grid_column(1)
                .vertical_alignment(VerticalAlignment::Center),
        ))
        .columns([GridLength::Auto, GridLength::STAR])
        .column_spacing(12.0)
        .height(TILE)
        .margin(edges(
            PAD - 12.0,
            PAD - 6.0,
            if info.is_some() {
                INFO_WIDTH
            } else {
                PAD - 12.0
            },
            PAD - 7.0,
        ));
    let card = Button::new()
        .content(row)
        .resource_overrides(card_chrome(pal, face.found))
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .vertical_alignment(VerticalAlignment::Stretch)
        .automation_name(face.name)
        .on_click(click)
        .tooltip(face.tooltip);
    let mut layers: Vec<View> = vec![card];
    if let Some((name, open)) = info {
        layers.push(
            mark_button("info", &name)
                .style(ButtonStyle::Subtle)
                .on_click(open)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Center)
                .margin(edges(0.0, 0.0, 6.0, 0.0))
                .tooltip(client::hostcard_details_hint()),
        );
    }
    let card = Grid::new().children(layers);
    match menu {
        Some(menu) => card.menu(menu),
        None => card.into(),
    }
}

thread_local! {
    /// Picks made in any menu so far. A key carries it, so a menu built after a pick is new
    /// to the reconciler and mounts a fresh flyout: one shown again after a pick swallows
    /// its first click.
    static PICKS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A [`MenuRows`] key's row: `picks:index`.
fn row_index(key: &Key) -> Option<usize> {
    let (_, i) = key.as_str()?.split_once(':')?;
    i.parse().ok()
}

/// A menu whose rows are keyed by their index into an action table, so two rows may carry
/// the same label. Each key also carries [`PICKS`].
pub(super) struct MenuRows<A> {
    pub(super) items: Vec<MenuItem>,
    actions: Vec<A>,
    separators: usize,
}

impl<A: 'static> MenuRows<A> {
    pub(super) fn new() -> Self {
        MenuRows {
            items: Vec::new(),
            actions: Vec::new(),
            separators: 0,
        }
    }

    /// A row, for the top level or a submenu's leaves.
    pub(super) fn row(&mut self, label: impl Into<std::rc::Rc<str>>, action: A) -> MenuItem {
        self.actions.push(action);
        let picks = PICKS.with(std::cell::Cell::get);
        MenuItem::item(format!("{picks}:{}", self.actions.len() - 1), label)
    }

    pub(super) fn push(&mut self, label: impl Into<std::rc::Rc<str>>, action: A) {
        let item = self.row(label, action);
        self.items.push(item);
    }

    pub(super) fn separator(&mut self) {
        self.separators += 1;
        self.items
            .push(MenuItem::separator(format!("sep{}", self.separators)));
    }

    /// The menu, `on_pick` running the clicked row's action. `refresh` re-renders whatever
    /// owns the menu, so it rebuilds with the new keys even when the pick changed nothing it
    /// reads.
    pub(super) fn build(self, refresh: AsyncSetState<()>, on_pick: impl Fn(&A) + 'static) -> Menu {
        let actions = self.actions;
        Menu::new(self.items, move |key: Key| {
            if let Some(a) = row_index(&key).and_then(|i| actions.get(i)) {
                PICKS.with(|p| p.set(p.get().wrapping_add(1)));
                on_pick(a);
                refresh.call(());
            }
        })
    }
}

/// The header's Sort and Group flyout over the device's `host_sort` and `host_grouping` keys,
/// the order the GTK shell and the console show.
fn arrange_button(props: &HostsProps, settings: &Settings) -> View {
    let groups = [
        (
            client::hosts_sort(),
            host_order::HOST_SORT_KEY,
            host_order::sort(settings),
            &host_order::HOST_SORTS,
        ),
        (
            client::hosts_group(),
            host_order::HOST_GROUPING_KEY,
            host_order::grouping(settings),
            &host_order::HOST_GROUPINGS,
        ),
    ]
    .into_iter()
    .map(|(title, key, current, values)| {
        let bump = props.svc.bump_hosts.clone();
        choice_group(
            title,
            values
                .iter()
                .map(|(_, label)| label().to_string())
                .collect(),
            values.iter().position(|(value, _)| *value == current),
            move |i| {
                let Some((value, _)) = values.get(i) else {
                    return;
                };
                Settings::update(|s| {
                    s.extra.insert(key.into(), (*value).into());
                    true
                });
                bump.call(());
            },
        )
    })
    .collect();
    arrange_flyout(client::hosts_arrange(), groups)
}

/// A preset as the cards read it.
#[derive(Clone)]
pub(super) struct CardPreset {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) accent: Option<String>,
    /// The host screen it pins.
    host_screen: Option<String>,
}

impl CardPreset {
    /// Every preset in the catalog: one read per render, shared by every card.
    pub(super) fn catalog() -> Vec<CardPreset> {
        Self::of(pf_client_core::presets::PresetsFile::load())
    }

    /// Every preset in `catalog`, in its order.
    pub(super) fn of(catalog: pf_client_core::presets::PresetsFile) -> Vec<CardPreset> {
        catalog
            .presets
            .into_iter()
            .map(|p| CardPreset {
                id: p.id,
                name: p.name,
                accent: p.accent,
                host_screen: p.overrides.host_screen,
            })
            .collect()
    }

    #[cfg(test)]
    pub(super) fn named(id: &str, name: &str) -> CardPreset {
        CardPreset {
            id: id.into(),
            name: name.into(),
            accent: None,
            host_screen: None,
        }
    }

    /// This preset as core's Screen rows read it, when it pins the host screen.
    fn bound(&self) -> Option<BoundPreset<'_>> {
        Some(BoundPreset {
            name: &self.name,
            host_screen: self.host_screen.as_deref()?,
        })
    }
}

/// The host's binding as core's Screen rows read it, when its preset pins the host screen.
pub(super) fn bound_screen_preset<'a>(
    k: &KnownHost,
    presets: &'a [CardPreset],
) -> Option<BoundPreset<'a>> {
    let id = k.preset_id.as_ref()?;
    presets
        .iter()
        .find(|p| &p.id == id)
        .and_then(CardPreset::bound)
}

/// One saved-host card as the order sees it: a host's own card or a pinned one.
struct SavedCard<'a> {
    host: &'a KnownHost,
    /// What a click dials: the record, with the management port its advert names.
    target: &'a HostTarget,
    status: Status,
    /// A pinned card's preset; `None` on the host's own.
    pinned: Option<&'a CardPreset>,
    /// What a plain click connects with: the pinned preset, else the host's binding.
    preset: Option<&'a CardPreset>,
}

impl Arrangeable for SavedCard<'_> {
    fn name(&self) -> &str {
        &self.host.name
    }
    fn online(&self) -> bool {
        self.status.live()
    }
    fn last_used(&self) -> Option<u64> {
        self.host.last_used
    }
    fn preset_name(&self) -> Option<&str> {
        self.preset.map(|p| p.name.as_str())
    }
}

/// A saved host's cards: its own, then its pinned host+preset cards in pin order. A pin whose
/// preset is gone has none. This device's own host has its own card alone, with no preset. A
/// host only advertised has none here.
fn saved_cards<'a>(
    e: &'a HostEntry,
    presets: &'a [CardPreset],
    auto_wake: bool,
) -> Vec<SavedCard<'a>> {
    let Some(k) = &e.record else {
        return Vec::new();
    };
    // Online is the sweep's answer alone: an advert outlives a sleeping host, and every wake
    // gate reads `!online`.
    let status = status_of(k, e.online, auto_wake);
    let preset = |id: &String| presets.iter().find(|p| &p.id == id).filter(|_| !e.local);
    let mut cards = vec![SavedCard {
        host: k,
        target: &e.host,
        status: status.clone(),
        pinned: None,
        preset: k.preset_id.as_ref().and_then(preset),
    }];
    for p in k.pinned_presets.iter().filter_map(preset) {
        cards.push(SavedCard {
            host: k,
            target: &e.host,
            status: status.clone(),
            pinned: Some(p),
            preset: Some(p),
        });
    }
    cards
}

/// What a row of a saved host's menu does.
#[derive(Clone)]
enum MenuAction {
    /// Back into the game this device left running there, by its title id.
    Resume(String),
    /// A one-off connect with this preset id; `""` forces Default settings on a bound host.
    ConnectWith(String),
    /// Write a Screen row's pick on the host, with the row's name.
    Screen(Pick, String),
    Library,
    Wake,
    /// A pad session: this device's controllers play on the host.
    Controller,
    Profile,
    CopyLink,
    Details,
    Unpin,
}

/// The Screen submenu from core's rows: the roles, then the rows from the first header on in a
/// submenu under it. A leaf reads name · detail · why it is greyed, else its hint; the checked
/// one carries ✓ and writes nothing. Under a note, the row the host or the card's `preset`
/// leaves, greyed, then the note. `None` when there is nothing to show.
fn screen_submenu(
    rows: &mut MenuRows<MenuAction>,
    t: &Targets,
    preset: Option<BoundPreset>,
) -> Option<MenuItem> {
    let (mut leaves, mut group, mut monitor_checked) = (Vec::new(), None, false);
    for r in t.rows_under(preset) {
        let mut label = [Some(r.label.as_str()), Some(r.detail.as_str())]
            .into_iter()
            .chain([r.reason.as_deref().or(r.hint)])
            .flatten()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" \u{b7} ");
        if r.checked {
            label.push_str(" \u{2713}");
        }
        // A key that is not an index runs nothing.
        let key = format!("screen:{}", r.id);
        let leaf = match r.pick {
            Some(pick) => rows.row(label, MenuAction::Screen(pick, r.label)),
            None if r.pickable => MenuItem::item(key, label),
            None => MenuItem::disabled(key, label),
        };
        if let Some(header) = r.header {
            group = Some((header, Vec::new()));
        }
        monitor_checked |= group.is_some() && r.checked;
        match &mut group {
            Some((_, monitors)) => monitors.push(leaf),
            None => leaves.push(leaf),
        }
    }
    if let Some((header, monitors)) = group {
        // The pick shows one level up too, or a streamed monitor would hide inside the submenu.
        let header = match monitor_checked {
            true => format!("{header} \u{2713}"),
            false => header.to_string(),
        };
        leaves.push(MenuItem::separator("sep:screen"));
        leaves.push(MenuItem::submenu("sub:screen:monitors", header, monitors));
    }
    leaves.extend(
        t.note_under(preset)
            .map(|n| MenuItem::disabled("screen:note", n)),
    );
    (!leaves.is_empty())
        .then(|| MenuItem::submenu("sub:screen", client::hostcard_section_screen(), leaves))
}

/// The menu's rows so far: Resume, while this device's game runs on the card's host.
fn resume_row(k: &KnownHost, online: bool) -> MenuRows<MenuAction> {
    let mut rows = MenuRows::new();
    let here = pf_client_core::trust::local::is_this_device(&k.fp_hex);
    let game = (online && k.answers() && !here)
        .then(|| pf_client_core::library::resume_game(&k.fp_hex))
        .flatten();
    if let Some(g) = game {
        rows.push(client::lib_resume_title(&g.title), MenuAction::Resume(g.id));
    }
    rows
}

/// The rows of a host's own card: Resume, what a connect uses, then where else the card leads.
/// What configures the host is on its page. This device's own host offers no Connect with, Screen,
/// Wake or Use as controller: nothing connects to it. A paired host that answers offers Use as
/// controller in the row a sleeping one gives Wake. A host with an invite offers the join and its
/// page, and once the invite ended its page alone.
fn saved_menu_rows(c: &SavedCard, presets: &[CardPreset]) -> MenuRows<MenuAction> {
    use MenuAction as A;
    let (k, online) = (c.host, c.status.live());
    let streams = !pf_client_core::trust::local::is_this_device(&k.fp_hex);
    let mut rows = resume_row(k, online);
    // One-off connects: "Connect with" NEVER rebinds the host.
    if !presets.is_empty() && streams && k.joins() {
        let mut leaves = vec![rows.row(
            client::hostcard_default_settings(),
            A::ConnectWith(String::new()),
        )];
        for p in presets {
            leaves.push(rows.row(p.name.as_str(), A::ConnectWith(p.id.clone())));
        }
        rows.items.push(MenuItem::submenu(
            "sub:with",
            client::hostcard_connect_with(),
            leaves,
        ));
    }
    // Which screen a connect streams, under the binding's preset. Only a reachable host can
    // take a pick.
    if let Some(t) = display_targets::cached(&k.fp_hex).filter(|_| k.answers() && online && streams)
    {
        let screen = screen_submenu(&mut rows, &t, bound_screen_preset(k, presets));
        rows.items.extend(screen);
    }
    if k.invite.is_some() {
        rows.push(client::hostcard_details(), A::Details);
        return rows;
    }
    // The library needs the paired identity.
    if k.paired {
        rows.push(client::hostcard_browse_library(), A::Library);
    }
    if !online && !k.mac.is_empty() && streams {
        rows.push(client::hostcard_wake(), A::Wake);
    }
    if online && k.paired && streams {
        rows.push(client::hostcard_use_as_controller(), A::Controller);
    }
    // Re-pick who plays on this host, only where a pick is saved.
    if k.paired && k.profile.is_some() {
        rows.push(client::hostcard_switch_profile(), A::Profile);
    }
    rows.push(client::hostcard_copy_link(), A::CopyLink);
    rows.push(client::hostcard_details(), A::Details);
    rows
}

/// A pinned card is a shortcut: its menu resumes a game with its preset, opens its library,
/// copies its link or unpins it. A host with an invite is only joined, so its pin has Unpin.
fn pinned_menu_rows(k: &KnownHost, online: bool) -> MenuRows<MenuAction> {
    use MenuAction as A;
    let mut rows = resume_row(k, online);
    if k.answers() {
        rows.push(client::hostcard_browse_library(), A::Library);
    }
    if k.invite.is_none() {
        rows.push(client::hostcard_copy_link(), A::CopyLink);
        rows.separator();
    }
    rows.push(client::hostcard_unpin_card(), A::Unpin);
    rows
}

/// One saved card: the host's own, or a pinned host+preset one. Its tile says whether the host
/// answers; its line is the status, the screen and the preset. This device's own host names no
/// screen, and its click opens its library ([`connect_saved`]).
fn saved_card(props: &HostsProps, c: &SavedCard, presets: &[CardPreset], default: bool) -> View {
    let (svc, pal) = (&props.svc, &props.svc.pal);
    let (k, online) = (c.host, c.status.live());
    let who = HostRef::of(k);
    // A pinned card connects with its own preset; the host's own honors the binding.
    let target = ConnectRequest {
        host: c.target.clone(),
        preset: c.pinned.map(|p| p.id.clone()),
        ..ConnectRequest::default()
    };
    let rows = match c.pinned {
        Some(_) => pinned_menu_rows(k, online),
        None => saved_menu_rows(c, presets),
    };
    let menu = {
        let (svc, target, who) = (svc.clone(), target.clone(), who.clone());
        let (link_host, pin_id) = (k.clone(), c.pinned.map(|p| p.id.clone()));
        let (saved_pick, pin) = (k.profile.clone(), crate::trust::parse_hex32(&k.fp_hex));
        rows.build(svc.bump_hosts.clone(), move |action| match action {
            MenuAction::Resume(id) => {
                let target = ConnectRequest {
                    launch: Some(id.clone()),
                    ..target.clone()
                };
                initiate(&svc.ctx, target, false, &svc.set_screen, &svc.set_status)
            }
            MenuAction::ConnectWith(id) => {
                let target = ConnectRequest {
                    preset: Some(id.clone()),
                    ..target.clone()
                };
                // A one-off preset is still a connect: a sleeping host wakes as on a click.
                initiate(&svc.ctx, target, !online, &svc.set_screen, &svc.set_status)
            }
            MenuAction::Screen(pick, name) => set_host_screen(&svc, &target, pick, name),
            MenuAction::Library => open_library(&svc, target.clone()),
            MenuAction::Wake => crate::wol::wake(&target.host.mac, target.host.addr.parse().ok()),
            MenuAction::Controller => {
                let target = ConnectRequest {
                    controller: true,
                    ..target.clone()
                };
                initiate(&svc.ctx, target, false, &svc.set_screen, &svc.set_status)
            }
            MenuAction::Profile => {
                let bump = svc.bump_hosts.clone();
                super::profiles::switch(
                    &svc.ctx,
                    target.clone(),
                    saved_pick.clone(),
                    pin,
                    move || bump.call(()),
                );
            }
            MenuAction::CopyLink => {
                let link = pf_client_core::deeplink::DeepLink::for_host(
                    &link_host,
                    None,
                    pin_id.as_deref(),
                );
                pf_client_core::clipboard::set_text(&link.to_url());
                svc.note(client::hostcard_link_copied().to_string());
            }
            MenuAction::Details => svc.set_host_page.call(Some(who.clone())),
            MenuAction::Unpin => {
                if let Some(id) = &pin_id {
                    pin_card(&svc, &who, id, false);
                }
            }
        })
    };

    // Core's screen line after the status: "Streams LG TV", "Second screen". The only screen
    // adds nothing.
    let screen = display_targets::cached(&k.fp_hex)
        .filter(|_| k.answers() && !is_here(&target.host))
        .and_then(|t| {
            t.card_line_under(match c.pinned {
                Some(p) => p.bound(),
                None => bound_screen_preset(k, presets),
            })
        });
    let status = status_line(pal, &c.status, screen.as_deref());
    // The chip stays whole: it says what a click does, and the page has the whole status.
    let line: View = match c.preset {
        Some(p) => Grid::new()
            .children((
                status.grid_column(0),
                Border::new()
                    .content(preset_chip(
                        pal,
                        &p.name,
                        p.accent.as_deref(),
                        c.pinned.is_some(),
                    ))
                    .grid_column(1),
            ))
            .columns([GridLength::STAR, GridLength::Auto])
            .column_spacing(8.0)
            .into(),
        None => status.into(),
    };
    // The saved profile: its picture, which the host serves, else its initials on the app accent.
    let profile = k.profile.as_ref().filter(|_| k.answers()).map(|p| {
        let bump = svc.bump_hosts.clone();
        let picture = super::profiles::card_picture(&svc.ctx, k, move |_| bump.call(()));
        profile_face(pal, &p.display_name, picture, 15.0, None)
            .tooltip(client::hostcard_playing_as(&p.display_name))
    });
    let face = Face {
        name: &k.name,
        os: &k.os,
        // A pin that was only trusted on first use is still this device's host.
        tile: c.status.tile(!k.fp_hex.is_empty()),
        line,
        star: default && c.pinned.is_none(),
        profile,
        // A host joined through an invite has no address in use.
        tooltip: match k.invite {
            Some(_) => k.name.clone(),
            None => format!("{}:{}", k.addr, k.port),
        },
        found: false,
    };
    let click = {
        let (svc, target, who, joins) = (svc.clone(), target.clone(), who.clone(), k.joins());
        // An ended invite joins nothing: the click opens the page that removes the host.
        move || match joins {
            true => connect_saved(&svc, target.clone(), online),
            false => svc.set_host_page.call(Some(who.clone())),
        }
    };
    // Everything that configures the host is on its own card's page.
    let info: Option<(String, Box<dyn Fn()>)> = c.pinned.is_none().then(|| {
        let (set, who) = (svc.set_host_page.clone(), who.clone());
        let open: Box<dyn Fn()> = Box::new(move || set.call(Some(who.clone())));
        (client::hostcard_details_a11y(&k.name), open)
    });
    host_card(pal, face, click, info, Some(menu))
}

/// Pin (`on`) or unpin preset `id`'s card on the host `who` names.
pub(super) fn pin_card(svc: &Svc, who: &HostRef, id: &str, on: bool) {
    tracing::info!(pin = %id, host = %who.name, on, "pin toggle");
    let r = KnownHosts::update(|known| {
        if let Some(h) = who.index(known).and_then(|i| known.hosts.get_mut(i)) {
            h.set_pinned(id, on);
        }
    });
    saved(r, &svc.set_status, None);
    svc.bump_hosts.call(());
}

/// Writes a Screen row's pick on a worker thread. `set_pick` reads the host's rows back, so
/// the status line says the pick and the cards redraw from them; a refusal says why.
pub(super) fn set_host_screen(svc: &Svc, target: &ConnectRequest, pick: &Pick, name: &str) {
    let identity = svc.ctx.identity.clone();
    let (svc, target, pick) = (svc.clone(), target.clone(), pick.clone());
    let picked = match &pick.screen {
        DisplayTarget::Own => name.to_string(),
        DisplayTarget::Monitor(_) => client::screen_streams(name),
    };
    let name = name.to_string();
    let _ = std::thread::Builder::new()
        .name("punktfunk-screen".into())
        .spawn(move || {
            let h = &target.host;
            let fp = h.pin_or_empty();
            let mgmt = h
                .mgmt_port
                .unwrap_or(pf_client_core::library::DEFAULT_MGMT_PORT);
            match display_targets::set_pick(&h.addr, mgmt, h.port, &identity, fp, &pick, None) {
                Ok(()) => svc.report(Ok(picked)),
                Err(e) => {
                    tracing::warn!(?pick, error = %e, "screen pick refused");
                    svc.report(Err(client::hostcard_action_failed(&name, e)));
                }
            }
            svc.bump_hosts.call(());
        });
}

/// A host found on this network and not saved, its line its address: the one fact the
/// section's title doesn't give, after "Pairing required" and a lock unless its advert offers
/// trust on first use ([`Found`]). A click saves and connects it, through the trust gate. Its
/// tile reads asleep while it does not answer the probe sweep.
fn discovered_card(props: &HostsProps, e: &HostEntry) -> View {
    let (svc, pal) = (&props.svc, &props.svc.pal);
    let target = ConnectRequest {
        host: e.host.clone(),
        pair_optional: e.pair_optional,
        ..ConnectRequest::default()
    };
    let address = format!("{}:{}", e.host.addr, e.host.port);
    let found = Found::of(e.pair_optional, e.online);
    let words = muted(pal, found_line(found.pairs, &address))
        .font_size(12.0)
        .text_trimming(TextTrimming::CharacterEllipsis)
        .vertical_alignment(VerticalAlignment::Center);
    let line: View = match found.pairs {
        true => Grid::new()
            .children((
                lucide::mark("lock")
                    .font_size(12.0)
                    .foreground(pal.get(Token::SecondaryText))
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(0),
                words.grid_column(1),
            ))
            .columns([GridLength::Auto, GridLength::STAR])
            .column_spacing(5.0)
            .into(),
        false => words.into(),
    };
    let face = Face {
        name: &e.host.name,
        os: &e.os,
        tile: found.tile,
        line,
        star: false,
        profile: None,
        tooltip: address.clone(),
        found: true,
    };
    let click = {
        let svc = svc.clone();
        move || {
            initiate(
                &svc.ctx,
                target.clone(),
                false,
                &svc.set_screen,
                &svc.set_status,
            )
        }
    };
    host_card(pal, face, click, None, None)
}

/// A found card's line: its address, after "Pairing required" when a click `pairs` first.
fn found_line(pairs: bool, address: &str) -> String {
    match pairs {
        true => joined(client::hostcard_status_pairing_required(), Some(address)),
        false => address.to_string(),
    }
}

fn hosts_page(page: &HostsPage, props: &HostsProps, refuse: Callback<String>) -> View {
    let (svc, pal) = (&props.svc, &props.svc.pal);
    let known = KnownHosts::load();
    let settings = Settings::load();
    let here = pf_client_core::trust::local::is_this_device;
    let entries = host_list::entries(&known, &props.hosts, |k| props.probed.online(k), here);
    let found: Vec<&HostEntry> = entries.iter().filter(|e| e.record.is_none()).collect();

    let mut actions: Vec<View> = vec![icon_button("plus", client::hosts_add())
        .style(ButtonStyle::Accent)
        .on_click({
            let sa = props.set_show_add.clone();
            move || sa.call(true)
        })
        .into()];
    actions.push(
        mark_button("refresh-cw", client::hosts_rescan())
            .on_click({
                let svc = svc.clone();
                move || rescan(&svc)
            })
            .tooltip(client::hosts_rescan_hint()),
    );
    if known.hosts.len() > 1 {
        actions.push(arrange_button(props, &settings));
    }
    let header = page_header(client::hosts_tab(), actions);

    // Nothing saved and nothing found: the page says what a host is and how one gets here.
    if known.hosts.is_empty() && found.is_empty() {
        let lead = lucide::mark("monitor")
            .font_size(40.0)
            .foreground(pal.get(Token::SecondaryText))
            .horizontal_alignment(HorizontalAlignment::Center);
        let add = icon_button("plus", client::hosts_add())
            .style(ButtonStyle::Accent)
            .on_click({
                let sa = props.set_show_add.clone();
                move || sa.call(true)
            });
        let scan = button(client::hosts_rescan()).on_click({
            let svc = svc.clone();
            move || rescan(&svc)
        });
        let empty = notice_page(
            pal,
            Some(lead.into()),
            client::hosts_empty_title(),
            client::hosts_empty_body(),
            vec![hstack((add, scan))
                .spacing(8.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .into()],
        );
        let body = Grid::new()
            .children((
                Border::new()
                    .content(header)
                    .margin(edges(GUTTER, 20.0, GUTTER, 0.0)),
                Border::new().content(empty).grid_row(1),
            ))
            .rows([GridLength::Auto, GridLength::STAR]);
        return Grid::new()
            .children((body, add_host_slot(page, props, refuse)))
            .into();
    }

    // As many CARD_MIN_WIDTH columns as fit the page, at least one.
    let content_w = (props.width - 2.0 * GUTTER).max(CARD_MIN_WIDTH);
    let cols = (((content_w + CARD_GAP) / (CARD_MIN_WIDTH + CARD_GAP)).floor() as usize).max(1);
    let mut body: Vec<View> = vec![header];

    // Saved hosts — reachable even when mDNS isn't, in the order and bands the device's host
    // sort asks for.
    if !known.hosts.is_empty() {
        let presets = CardPreset::catalog();
        let mut cards: Vec<SavedCard> = (entries.iter())
            .flat_map(|e| saved_cards(e, &presets, settings.auto_wake))
            .collect();
        host_order::arrange(&mut cards, &settings);
        let grouping = host_order::grouping(&settings);
        let mut bands: Vec<(Option<host_order::Band>, Vec<View>)> = Vec::new();
        for c in &cards {
            let band = host_order::band_of(c, grouping);
            let card = saved_card(props, c, &presets, chose_default(&settings, c.host));
            match bands.last_mut() {
                Some((b, cards)) if *b == band => cards.push(card),
                _ => bands.push((band, vec![card])),
            }
        }
        for (band, cards) in bands {
            // An ungrouped list is the page's own subject and needs no heading.
            body.extend(band.map(|b| group_heading(&b.label())));
            body.push(tile_grid(cards, cols, CARD_GAP));
        }
    }

    if !found.is_empty() {
        body.push(group_heading(client::hosts_section_discovered()));
        let cards = found.iter().map(|e| discovered_card(props, e)).collect();
        body.push(tile_grid(cards, cols, CARD_GAP));
    }
    Grid::new()
        .children((page_fill(body), add_host_slot(page, props, refuse)))
        .into()
}

/// The width of the Add host sheet's port box: five digits.
const PORT_WIDTH: f64 = 104.0;

/// One field of a sheet: a box under its label, the box's name for a screen reader too, that
/// keeps what is typed in `draft`. It shows the live text, so a render while someone types
/// leaves their typing alone.
fn sheet_field(label: &str, draft: &Draft<String>, hint: &str) -> TextBox {
    let live = draft.live.clone();
    TextBox::new()
        .header(label)
        .text(&*draft.live.borrow())
        .placeholder_text(hint)
        .on_text_changed(move |t: Rc<str>| *live.borrow_mut() = t.to_string())
}

/// "Add host": the name, the address beside its port, and the Wake-on-LAN MAC. Add, or Enter
/// in a field, closes the sheet and asks who answers at the address
/// ([`pf_client_core::trust::add_typed`]): a saved host's address joins that host's card.
/// Anything else, a host that is off too, is saved as a card whose first click runs the trust
/// gate. What the fields refuse shows under them and the sheet stays up.
fn add_host_slot(page: &HostsPage, props: &HostsProps, refuse: Callback<String>) -> View {
    if !props.show_add {
        return Border::new().into();
    }
    let (svc, pal) = (&props.svc, &props.svc.pal);
    let d = &page.add;
    let add: Rc<dyn Fn()> = {
        let (svc, sa, refuse) = (svc.clone(), props.set_show_add.clone(), refuse.clone());
        let (name, addr, port, mac) = (
            d.name.live.clone(),
            d.addr.live.clone(),
            d.port.live.clone(),
            d.mac.live.clone(),
        );
        Rc::new(move || {
            if let Some(link) = pf_client_core::deeplink::typed_link(&addr.borrow()) {
                sa.call(false);
                return crate::deeplink::queue(link.to_string());
            }
            let edit = match HostEdit::parse(&addr.borrow(), &port.borrow(), &mac.borrow()) {
                Ok(edit) => HostEdit {
                    name: Some(name.borrow().trim().to_string()),
                    ..edit
                },
                Err(e) => return refuse.call(e.message),
            };
            let shown = match edit.name.as_deref() {
                Some(name) if !name.is_empty() => name.to_string(),
                _ => edit.addr.clone().unwrap_or_default(),
            };
            sa.call(false);
            let svc = svc.clone();
            let _ = std::thread::Builder::new()
                .name("punktfunk-addhost".into())
                .spawn(move || {
                    use pf_client_core::trust::{add_typed, TypedAdd};
                    svc.report(match add_typed(&edit) {
                        Ok(TypedAdd::Joined { name, .. }) => {
                            Ok(client::hosts_address_joined(&name))
                        }
                        Ok(TypedAdd::Saved(_)) => Ok(desktop::desktop_hosts_added_click(&shown)),
                        Err(e) => Err(desktop::desktop_hosts_save_failed(format!("{e:#}"))),
                    });
                    svc.bump_hosts.call(());
                });
        })
    };
    let address = Grid::new()
        .children((
            sheet_field(
                client::hosts_field_address(),
                &d.addr,
                client::hosts_field_address_placeholder(),
            )
            .grid_column(0),
            sheet_field(client::hosts_field_port(), &d.port, "").grid_column(1),
        ))
        .columns([GridLength::STAR, GridLength::Pixel(PORT_WIDTH)])
        .column_spacing(12.0);
    let fields = vstack((
        sheet_field(
            client::hosts_field_name(),
            &d.name,
            client::hosts_field_name_placeholder(),
        ),
        address,
        sheet_field(
            client::hosts_field_mac(),
            &d.mac,
            client::hosts_field_mac_placeholder(),
        ),
    ))
    .spacing(12.0);
    let on_enter = add.clone();
    let mut body: Vec<View> = vec![
        sheet_title(client::hosts_add_title()),
        muted(pal, client::hosts_add_hint())
            .text_wrapping(TextWrapping::Wrap)
            .into(),
        muted(pal, client::hosts_add_invite_hint())
            .text_wrapping(TextWrapping::Wrap)
            .into(),
        Border::new()
            .content(fields)
            .margin(edges(0.0, 4.0, 0.0, 0.0))
            .on_preview_key_down(RoutedCallback::new(move |k: KeyEventInfo| {
                let enter = k.key == VirtualKey::ENTER;
                if enter {
                    on_enter();
                }
                enter
            }))
            .into(),
    ];
    if !page.refused.is_empty() {
        body.push(
            InfoBar::new()
                .message(&page.refused)
                .severity(InfoBarSeverity::Error)
                .is_open(true)
                .is_closable(false)
                .into(),
        );
    }
    body.push(sheet_actions(vec![
        icon_button("plus", client::hosts_add_confirm())
            .style(ButtonStyle::Accent)
            .on_click(move || add())
            .into(),
        button(common::common_cancel())
            .on_click({
                let sa = props.set_show_add.clone();
                move || sa.call(false)
            })
            .into(),
    ]));
    let sa = props.set_show_add.clone();
    sheet(
        pal,
        vstack(body).spacing(12.0),
        460.0,
        props.add_anim,
        move || sa.call(false),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(paired: bool, profile: bool, mac: bool) -> KnownHost {
        KnownHost {
            name: "Desk".into(),
            addr: "10.0.0.2".into(),
            port: 9777,
            fp_hex: if paired { "ab".into() } else { String::new() },
            paired,
            mac: if mac {
                vec!["aa:bb:cc:dd:ee:ff".into()]
            } else {
                Vec::new()
            },
            profile: profile.then(|| pf_client_core::profiles::ProfilePick {
                id: "p1".into(),
                display_name: "Ada".into(),
                ..Default::default()
            }),
            ..KnownHost::default()
        }
    }

    fn labels(rows: &MenuRows<MenuAction>) -> usize {
        rows.items.len()
    }

    /// A menu built after a pick has keys the one before it lacked, so the reconciler mounts
    /// a fresh flyout; the row each key names stays the same.
    #[test]
    fn a_pick_gives_the_next_menu_new_keys() {
        let key = |item: MenuItem| match item {
            MenuItem::Item { key, .. } => key,
            _ => unreachable!("a row is an item"),
        };
        let before = key(MenuRows::new().row("Play", ()));
        PICKS.with(|p| p.set(p.get() + 1));
        let after = key(MenuRows::new().row("Play", ()));
        assert_ne!(before, after);
        assert_eq!(row_index(&before), Some(0));
        assert_eq!(row_index(&after), Some(0));
    }

    /// The card's menu is the short one: what a connect uses and where the card leads. The
    /// rows that configure, power or remove the host are its page's.
    #[test]
    fn a_cards_menu_offers_only_what_its_host_can_do() {
        let presets = [CardPreset {
            id: "couch".into(),
            name: "Couch".into(),
            accent: None,
            host_screen: None,
        }];
        let card = |k: &KnownHost, status: Status| {
            let c = SavedCard {
                host: k,
                target: &HostTarget::from(k),
                status,
                pinned: None,
                preset: None,
            };
            labels(&saved_menu_rows(&c, &presets))
        };
        // Paired and online with a saved profile: connect with, library, controller, profile,
        // link, details.
        assert_eq!(card(&host(true, true, true), Status::Online), 6);
        // Offline with a MAC, Wake is in the controller's place; no screens are asked of a host
        // that is away.
        assert_eq!(card(&host(true, true, true), Status::Offline), 6);
        // Offline without one has neither row.
        assert_eq!(card(&host(true, true, false), Status::Offline), 5);
        // Not paired: no library, no controller, no profile.
        assert_eq!(card(&host(false, false, false), Status::NotPaired), 3);
        // No presets: library, controller, link, details.
        let k = host(true, false, false);
        let c = SavedCard {
            host: &k,
            target: &HostTarget::from(&k),
            status: Status::Online,
            pinned: None,
            preset: None,
        };
        assert_eq!(labels(&saved_menu_rows(&c, &[])), 4);
        // A pinned card: library, link, the separator, unpin.
        assert_eq!(
            labels(&pinned_menu_rows(&host(true, false, false), true)),
            4
        );
        assert_eq!(
            labels(&pinned_menu_rows(&host(false, false, false), true)),
            3
        );
        // Joined through an invite: Connect with and the page, and the page alone once the
        // invite ended. A pin has only Unpin.
        for (ended, rows) in [(false, 2), (true, 1)] {
            let mut k = host(true, true, true);
            k.invite = Some(Box::new(pf_client_core::trust::HostInvite {
                server: "a.example".into(),
                code: [0; 20],
                pq: [0; 32],
                rejoin: None,
                ended,
            }));
            assert_eq!(card(&k, Status::of_invite(ended)), rows);
            assert_eq!(labels(&pinned_menu_rows(&k, false)), 1);
        }
    }

    /// The star and the host page's switch mark the host the player chose, never the only paired
    /// host nobody chose, nor a record without an id.
    #[test]
    fn the_default_is_the_host_a_player_chose() {
        let k = host(true, false, false);
        assert!(!chose_default(&Settings::default(), &k), "nothing chosen");
        let chosen = Settings {
            default_host: k.id.clone(),
            ..Settings::default()
        };
        assert!(chose_default(&chosen, &k));
        let old = KnownHost { id: None, ..k };
        assert!(!chose_default(&Settings::default(), &old));
    }

    /// A card's second line is one text: the status, then what follows it after a dot. A
    /// found card's is its address, after the pairing it needs.
    #[test]
    fn a_cards_line_joins_after_a_dot() {
        assert_eq!(
            joined("Online", Some("Streams LG TV")),
            "Online \u{b7} Streams LG TV"
        );
        assert_eq!(joined("Online", None), "Online");
        assert_eq!(joined("Online", Some("")), "Online");
        assert_eq!(found_line(false, "10.0.0.2:9777"), "10.0.0.2:9777");
        assert_eq!(
            found_line(true, "10.0.0.2:9777"),
            format!(
                "{} \u{b7} 10.0.0.2:9777",
                client::hostcard_status_pairing_required()
            )
        );
    }
}
