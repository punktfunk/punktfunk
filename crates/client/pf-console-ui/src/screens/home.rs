//! Console home: a row of host cards plus trailing Add Host and Rescan actions, and an
//! update tile while a newer version of this app is on offer; the focused card's verbs under
//! the row, and under those the focused host's games.
//!
//! Every card and verb is a focus target in one [`crate::render::Tree`], so the plate travels
//! from card to verb. The row keeps the focused card on the shared margin until its end reaches
//! the screen's. OK connects, wakes, or pairs; Down reaches the verbs (Games, Connect
//! with…, who plays, Wake, Details…), then the games; Y (OK held on a remote) opens the
//! card's menu; X jumps to Settings; Up from the row, or B, is the tab strip's.
//!
//! The games are the Games tab's grid for that host ([`LibraryScreen::embedded`]). The
//! shell fetches them once the row settles on a paired, online host. With focus in them
//! the row and verbs slide up out of the way; Up from their top row returns to the verbs.
//!
//! Discovery churns the list; focus follows the tile key, not the index. A press on
//! another card only focuses it; a second press connects. Pin with the tests in this
//! module: key-follow, confirm routing, verbs, pinned-card preset, trailing Add Host.
//!
//! This file says what each tile is and does. [`state`] holds what Home knows, [`view`] how it
//! looks, [`tile`] draws a tile, and [`screen`] has the games under the row, which are a screen
//! of their own.

use crate::glyphs::Hint;
use crate::model::{ConsoleCmd, HostRow};
use crate::pointer::{Pointer, PointerKind};
use crate::screens::card_menu::{Action, CardMenu};
use crate::screens::library::LibraryScreen;
use crate::screens::profiles::ProfilesScreen;
use crate::screens::{Ctx, Outbox, Screen, ScreenView};
use crate::theme::{space, Fonts};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use skia_safe::{Canvas, Rect};

/// How much the focused card grows over its neighbours.
const FOCUS_LIFT: f64 = 0.04;
/// Air above the row: the plate's outset and a breath.
const ROW_AIR: f64 = 16.0;
/// The air above the verbs.
const VERB_AIR: f64 = 16.0;
/// Air between the verbs and the games: a section break, wider than the air in the row.
const GAMES_AIR: f64 = space::CARD_GAP;

/// Air over the row for a group's caption, when the hosts are grouped.
const GROUP_AIR: f64 = 24.0;

mod screen;
mod state;
mod tile;
mod view;
#[cfg(test)]
mod walk;
pub(crate) use screen::HomeScreen;
use tile::*;

// The device's host order, shared with the desktop shell through one settings file.
pub(crate) use pf_client_core::host_order::arrange;
use pf_client_core::host_order::{group_of, grouping};
pub(crate) use pf_client_core::host_order::{
    HOST_GROUPINGS, HOST_GROUPING_KEY, HOST_SORTS, HOST_SORT_KEY,
};

/// A pinned card goes with the preset it connects with, the host's own card with its binding.
impl pf_client_core::host_order::Arrangeable for HostRow {
    fn name(&self) -> &str {
        &self.name
    }
    fn online(&self) -> bool {
        self.online
    }
    fn last_used(&self) -> Option<u64> {
        self.last_used
    }
    fn preset_name(&self) -> Option<&str> {
        self.pin
            .as_ref()
            .or(self.bound_preset.as_ref())
            .map(|p| p.name.as_str())
    }
}

/// Sentinel. Host keys are fingerprints or `addr:port`; neither starts with `\0`.
const ADD_KEY: &str = "\0add";
/// Sentinel for the trailing Rescan tile; same `\0` prefix as [`ADD_KEY`].
const SCAN_KEY: &str = "\0scan";
/// Sentinel for the update tile after Rescan.
const UPDATE_KEY: &str = "\0update";

/// Do not use `hosts.get(i)`: `None` is every trailing action.
enum Slot<'h> {
    Host(&'h HostRow),
    AddHost,
    /// Re-run discovery. A pad has no pull-to-refresh.
    Rescan,
    /// Opens the update screen. Only a row that holds the tile reaches past Rescan.
    Update,
}

fn slot_at(i: usize, hosts: &[HostRow]) -> Slot<'_> {
    match hosts.get(i) {
        Some(h) => Slot::Host(h),
        None if i == hosts.len() => Slot::AddHost,
        None if i == hosts.len() + 1 => Slot::Rescan,
        None => Slot::Update,
    }
}

/// The version the update tile offers: a check found it, Later did not set it aside, and no
/// stream runs.
fn offer<'c>(ctx: &'c Ctx) -> Option<&'c str> {
    let u = (ctx.device.update.as_ref()).filter(|u| u.notice && !ctx.streaming)?;
    u.offer.as_ref().map(|o| o.version.as_str())
}

/// What OK does on a tile. The press and the legend's word for it both read [`on_ok`].
enum OnOk<'h> {
    Add,
    Rescan,
    Update,
    Pair(&'h HostRow),
    /// This device's own host has nothing to stream: OK opens its games.
    Games,
    /// Wake first; the overlay connects once the host answers.
    WakeConnect(&'h HostRow),
    /// Dial even when the pips say offline: a routed or VPN host can miss mDNS and still
    /// answer.
    Connect(&'h HostRow),
}

fn on_ok<'h>(slot: &Slot<'h>) -> OnOk<'h> {
    match *slot {
        Slot::AddHost => OnOk::Add,
        Slot::Rescan => OnOk::Rescan,
        Slot::Update => OnOk::Update,
        Slot::Host(h) if !h.paired => OnOk::Pair(h),
        Slot::Host(h) if h.local => OnOk::Games,
        Slot::Host(h) if h.wakes_on_ok() => OnOk::WakeConnect(h),
        Slot::Host(h) => OnOk::Connect(h),
    }
}

/// What a card offers besides OK, each one press away under it, declared in the order the
/// buttons stand.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Verb {
    Pair,
    /// Save a found host.
    AddHost,
    Games,
    ConnectWith,
    /// Who plays: the remembered profile, or Who's playing? where each connect asks.
    Profile,
    Wake,
    Details,
}

impl Verb {
    fn label(self, h: &HostRow) -> String {
        match self {
            Verb::Pair => pf_l10n::console::console_card_pair().into(),
            Verb::AddHost => pf_l10n::console::console_card_add_host().into(),
            Verb::Games => pf_l10n::console::console_verb_games().into(),
            Verb::ConnectWith => pf_l10n::console::console_card_connect_with().into(),
            Verb::Profile => match h.remembered() {
                Some(p) => pf_l10n::client::hostcard_playing_as(&p.display_name),
                None => pf_l10n::console::console_verb_whos_playing().into(),
            },
            Verb::Wake => pf_l10n::console::console_verb_wake().into(),
            Verb::Details => pf_l10n::console::console_verb_details().into(),
        }
    }

    /// The button a row of the card's hold menu stands for. The hold's Browse games is
    /// Games here, which opens the Games tab, not the games under the row. The rest of the
    /// hold has no button.
    fn of(a: Action) -> Option<Verb> {
        Some(match a {
            Action::Pair => Verb::Pair,
            Action::AddHost => Verb::AddHost,
            Action::Browse => Verb::Games,
            Action::ConnectWith => Verb::ConnectWith,
            Action::SwitchProfile => Verb::Profile,
            Action::Wake => Verb::Wake,
            Action::Details => Verb::Details,
            _ => return None,
        })
    }
}

/// The verbs under a card: the rows of its hold menu that have a button. The action tiles
/// have none: OK is all they do. Home keeps apart from the hold where the filter below
/// says, and reads a pinned card as its host's own card.
fn verbs(slot: &Slot<'_>, ctx: &Ctx) -> Vec<Verb> {
    let Slot::Host(h) = slot else {
        return Vec::new();
    };
    let own = HostRow {
        pin: None,
        ..(*h).clone()
    };
    let hold = CardMenu::for_host(&own).actions(ctx.store, ctx.profiles, ctx.device);
    let mut v: Vec<Verb> = (hold.into_iter().filter_map(Verb::of))
        // A host that does not answer has no games or stream to offer here; one that is
        // not paired has no Wake.
        .filter(|v| match v {
            Verb::Games | Verb::ConnectWith | Verb::Profile => h.online,
            Verb::Wake => h.paired,
            Verb::Pair | Verb::AddHost | Verb::Details => true,
        })
        .collect();
    v.sort();
    v
}

fn run_verb(verb: Verb, h: &HostRow, ctx: &mut Ctx, fx: &mut Outbox) {
    match verb {
        Verb::Pair => fx.push(Screen::Pair(super::pair::PairScreen::new(
            h,
            &ctx.device.name,
            super::pair::Offer::Any,
        ))),
        Verb::AddHost => super::card_menu::save_host(h, fx),
        Verb::Games => fx.tab = Some(crate::shell::Tab::Games),
        Verb::ConnectWith => fx.push(Screen::CardMenu(CardMenu::connect_with(h))),
        Verb::Profile => {
            if let Some(s) = ProfilesScreen::switch(h, ctx.profiles) {
                let screen = s.opened(h, fx);
                fx.push(screen);
            }
        }
        // The button stays on screen, so it says the host is waking; the hold's Wake closes.
        Verb::Wake => {
            fx.cmds.push(ConsoleCmd::wake(&h.key, false));
            fx.toast = Some(pf_l10n::client::dial_waking(&h.name));
        }
        Verb::Details => fx.push(Screen::CardMenu(CardMenu::host_details(h))),
    }
}

/// The key of the card a bare launch opens on: the stored default where it names a paired
/// host's own card, else the only such card ([`pf_client_core::start::default_host`]).
fn default_key<'a>(hosts: &'a [HostRow], s: &pf_client_core::trust::Settings) -> Option<&'a str> {
    let usable = || super::profiles::paired_hosts(hosts).filter(|h| !h.fp_hex.is_empty());
    let want = s.default_host.as_deref().filter(|w| !w.is_empty());
    if let Some(h) = want.and_then(|w| usable().find(|h| h.id.as_deref() == Some(w))) {
        return Some(&h.key);
    }
    let mut usable = usable();
    match (usable.next(), usable.next()) {
        (Some(h), None) => Some(&h.key),
        _ => None,
    }
}

/// `h` is the default host's own card, as [`default_key`] named it.
fn is_default(h: &HostRow, default: Option<&str>) -> bool {
    h.pin.is_none() && default == Some(h.key.as_str())
}

/// What stands where the games would when the focused card has none to show.
fn no_games(slot: &Slot<'_>) -> Option<String> {
    Some(match slot {
        Slot::Host(h) if !h.paired => pf_l10n::console::console_home_pair_for_games_body(&h.name),
        Slot::Host(h) if !h.online && h.can_wake => {
            pf_l10n::console::console_home_asleep_body(&h.name)
        }
        Slot::Host(h) if !h.online => pf_l10n::console::console_home_offline_body(&h.name),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyphs::HintKey;
    use crate::theme::{Frame, Type, HALF_CAP};
    use crate::widgets::avatar::{BADGE, BADGE_CORNER};
    use pf_client_core::host_status::{Status, Tile};

    mod offers;

    fn host(key: &str, paired: bool, online: bool, can_wake: bool) -> HostRow {
        HostRow {
            fp_hex: if paired { "ab".into() } else { String::new() },
            paired,
            online,
            can_wake,
            ..HostRow::fixture(key, key)
        }
    }

    /// `frames` frames of `s` over `hosts`, on the fake clock.
    fn draw(s: &mut HomeScreen, hosts: &[HostRow], frames: usize) {
        let mut settings = ctx_settings();
        let library = crate::library::LibraryShared::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        let mut ctx = Ctx {
            hosts,
            ..Ctx::test(&mut settings, &library)
        };
        for _ in 0..frames {
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        }
    }

    /// Focus on the tile of `key`, with no frame drawn for it.
    fn focus(s: &mut HomeScreen, hosts: &[HostRow], key: &str) {
        let mut settings = ctx_settings();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts,
            ..Ctx::test(&mut settings, &library)
        };
        s.focus_tile(key, &mut ctx);
    }

    fn ctx_settings() -> pf_client_core::trust::Settings {
        pf_client_core::trust::Settings::default()
    }

    fn line(h: &HostRow) -> String {
        status(&Frame::default(), h, &host_status(h), None).0
    }

    /// The card names a monitor this device streams, or its role when that is not the only
    /// screen; the default adds nothing, as a host without the route adds nothing.
    #[test]
    fn a_card_says_which_screen_it_streams() {
        use pf_client_core::display_targets::{DisplayTarget, Role, RoleInfo, Target, Targets};
        let plain = host("a", true, true, false);
        assert_eq!(line(&plain), "Online");
        let tv = Target {
            id: "HDMI-A-1".into(),
            label: "LG TV".into(),
            ..Target::default()
        };
        let mut screened = HostRow {
            screens: Some(Targets {
                yours: Some(DisplayTarget::Monitor("HDMI-A-1".into())),
                targets: vec![tv],
                ..Targets::default()
            }),
            ..plain
        };
        assert_eq!(line(&screened), "Online \u{b7} Streams LG TV");
        screened.screens.as_mut().unwrap().yours = None;
        assert_eq!(line(&screened), "Online");
        let role = |yours| RoleInfo {
            yours,
            host_default: Role::Only,
            offered: Role::ALL.to_vec(),
        };
        screened.screens.as_mut().unwrap().role = Some(role(Some(Role::Second)));
        assert_eq!(line(&screened), "Online \u{b7} Second screen");
        screened.screens.as_mut().unwrap().role = Some(role(None));
        assert_eq!(line(&screened), "Online");
    }

    /// The badge carries the state: lit while a paired host answers, asleep while it doesn't,
    /// an outline until it is paired or while it is only found. Only a game up reads green.
    #[test]
    fn the_badge_says_whether_the_host_answers() {
        let tile = |h: &HostRow| tile_of(h, &host_status(h));
        assert_eq!(tile(&host("a", true, true, false)), Tile::Lit);
        assert_eq!(tile(&host("a", true, false, true)), Tile::Asleep);
        assert_eq!(tile(&host("a", false, true, false)), Tile::Outline);
        let found = HostRow {
            saved: false,
            ..host("a", true, true, false)
        };
        assert_eq!(tile(&found), Tile::Outline);
        assert_eq!(
            line(&host("a", true, false, true)),
            "Offline \u{b7} wakes on connect"
        );
        let ui = Frame::default();
        let playing = HostRow {
            running: "Hades".into(),
            ..host("a", true, true, false)
        };
        let ink = |h: &HostRow| status(&ui, h, &host_status(h), None).1;
        assert_eq!(line(&playing), "Playing Hades");
        assert_eq!(ink(&playing), ui.live());
        assert_ne!(ink(&host("a", true, true, false)), ui.live());
    }

    /// A found card's line is its address, after "Pairing required" while OK pairs first;
    /// a preset sits apart from the sentence, the card's own on a pinned card.
    #[test]
    fn a_found_card_shows_its_address_and_a_preset_stands_apart() {
        let found = HostRow {
            saved: false,
            ..host("a", false, true, false)
        };
        assert_eq!(line(&found), "Pairing required \u{b7} 10.0.0.9:9777");
        let paired = HostRow {
            paired: true,
            ..found
        };
        assert_eq!(line(&paired), "10.0.0.9:9777");
        let chip = |name: &str| crate::model::PresetChip {
            id: name.into(),
            name: name.into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        };
        let bound = HostRow {
            bound_preset: Some(chip("Couch")),
            ..host("a", true, true, false)
        };
        assert_eq!(line(&bound), "Online");
        let s = host_status(&bound);
        assert_eq!(
            preset(&bound, &s).map(|(p, own)| (&*p.name, own)),
            Some(("Couch", false))
        );
        let pinned = HostRow {
            pin: Some(chip("4K")),
            ..bound
        };
        assert_eq!(line(&pinned), "Online");
        assert_eq!(
            preset(&pinned, &s).map(|(p, own)| (&*p.name, own)),
            Some(("4K", true))
        );
    }

    /// The star goes to the stored default where it names a paired host's own card, else to
    /// the only paired card, and to no pinned card.
    #[test]
    fn the_default_hosts_card_carries_the_star() {
        let mut settings = ctx_settings();
        let with_id = |key: &str| HostRow {
            id: Some(format!("id-{key}")),
            ..host(key, true, true, false)
        };
        let one = [with_id("a"), host("b", false, true, false)];
        assert_eq!(
            default_key(&one, &settings),
            Some("a"),
            "the only paired host"
        );
        let two = [with_id("a"), with_id("b")];
        assert_eq!(default_key(&two, &settings), None, "two and no choice");
        settings.default_host = Some("id-b".into());
        assert_eq!(default_key(&two, &settings), Some("b"));
        let pinned = HostRow {
            pin: Some(crate::model::PresetChip {
                id: "p".into(),
                name: "4K".into(),
                accent: None,
                bitrate_kbps: None,
                host_screen: None,
            }),
            ..with_id("b")
        };
        assert!(is_default(&two[1], Some("b")));
        assert!(!is_default(&pinned, Some("b")));
    }

    /// The badge sits at the same inset on its three free sides, the card's corners run
    /// with its own, and the name, the line and the chip stand inside the badge's height.
    #[test]
    fn a_card_keeps_its_text_inside_the_badge() {
        assert_eq!(2.0 * PAD + BADGE, TILE_H);
        assert_eq!(
            TILE_CORNER,
            BADGE_CORNER + PAD,
            "the badge's corner is the block's"
        );
        assert_eq!(TILE_CORNER, 34.0);
        let fonts = crate::theme::build_fonts().unwrap();
        let span = |t: Type, base: f64| {
            let (_, m) = fonts.font(t.weight, t.size).metrics();
            (base + f64::from(m.ascent), base + f64::from(m.descent))
        };
        let half = BADGE / 2.0;
        let name = span(NAME, NAME_BASE);
        let words = span(LINE, LINE_BASE);
        let chip_mid = LINE_BASE - LINE.size * HALF_CAP;
        let chip = (chip_mid - CHIP_H / 2.0, chip_mid + CHIP_H / 2.0);
        assert!(name.0 >= -half, "the name stands in the badge: {name:?}");
        assert!(
            words.1 <= half && chip.1 <= half,
            "the line stands in it: {words:?} {chip:?}"
        );
        assert!(
            name.1 <= words.0 && name.1 <= chip.0,
            "{name:?} {words:?} {chip:?}"
        );
    }

    #[test]
    fn cursor_follows_the_key_through_churn() {
        let mut s = HomeScreen::new();
        let a = host("a", true, true, false);
        let b = host("b", true, true, false);
        draw(&mut s, &[a.clone(), b.clone()], 1);
        focus(&mut s, &[a.clone(), b.clone()], "b");
        // A new host inserted in front; focus must stay on "b".
        let c = host("c", false, true, false);
        let hosts = [c, a, b];
        draw(&mut s, &hosts, 1);
        assert_eq!(s.cursor(&hosts), 2);
    }

    /// The row's tile goes while no frame is drawn. Until Home is told, it stands for no host. Then
    /// the tile that took its place is the row's, and past the last host that is Rescan.
    #[test]
    fn a_tile_that_goes_leaves_its_place_to_the_next() {
        let mut settings = ctx_settings();
        let library = crate::library::LibraryShared::default();
        let hosts = ["a", "b", "c"].map(|key| host(key, true, true, false));
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = HomeScreen::new();
        s.focus_tile("b", &mut ctx);
        let two = [hosts[0].clone(), hosts[2].clone()];
        for (left, heir) in [(&two[..], "c"), (&[], SCAN_KEY)] {
            ctx.hosts = left;
            assert!(s.wants_shelf(left, "").is_none());
            s.catch_up(&mut ctx, &mut Outbox::default());
            assert_eq!(s.focused_key(), Some(heir));
        }
    }

    #[test]
    fn confirm_routes_by_host_state() {
        let mut settings = ctx_settings();
        let hosts = [
            host("paired-online", true, true, false),
            host("unpaired", false, true, false),
            host("asleep", true, false, true),
        ];

        let mut s = HomeScreen::new();
        let mut fx = Outbox::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(fx.connect.is_some());

        let mut fx = Outbox::default();
        s.focus_tile("unpaired", &mut ctx);
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(matches!(fx.nav, Some(crate::screens::Nav::Push(_))));
        assert!(fx.connect.is_none());

        let mut fx = Outbox::default();
        s.focus_tile("asleep", &mut ctx);
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(matches!(
            fx.cmds.first(),
            Some(ConsoleCmd::Wake {
                then_connect: true,
                ..
            })
        ));
    }

    /// A version on offer adds a tile after Rescan, whose OK opens the update screen. Later
    /// and a running stream take the tile away; the hosts never move for it.
    #[test]
    fn an_update_on_offer_is_the_last_tile() {
        use crate::model::{AppUpdate, UpdateHow, UpdateOffer};
        let mut settings = ctx_settings();
        let hosts = [host("desk", true, true, false)];
        let library = crate::library::LibraryShared::default();
        let update = AppUpdate {
            offer: Some(UpdateOffer {
                version: "1.2.0".into(),
                notes: Vec::new(),
                how: UpdateHow::Install,
                restarts_host: false,
            }),
            notice: true,
            ..AppUpdate::default()
        };
        let device = crate::screens::Device {
            update: Some(update.clone()),
            ..crate::screens::Device::test()
        };
        let mut ctx = Ctx {
            hosts: &hosts,
            device: &device,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = HomeScreen::new();
        let mut fx = Outbox::default();
        for _ in 0..3 {
            s.menu(MenuEvent::Move(MenuDir::Right), &mut ctx, &mut fx);
        }
        assert_eq!(s.focused_key(), Some(UPDATE_KEY));
        assert_eq!(state::keys(&ctx).next().as_deref(), Some("desk"));
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(matches!(fx.nav, Some(crate::screens::Nav::Push(ref b))
            if matches!(**b, Screen::Update(_))));

        let later = crate::screens::Device {
            update: Some(AppUpdate {
                notice: false,
                ..update
            }),
            ..crate::screens::Device::test()
        };
        for (device, streaming) in [(&later, false), (&device, true)] {
            let mut settings = ctx_settings();
            let ctx = Ctx {
                hosts: &hosts,
                device,
                streaming,
                ..Ctx::test(&mut settings, &library)
            };
            assert_eq!(offer(&ctx), None);
        }
    }

    /// Up from the row is the tab strip's. Down reaches the card's verbs, which run on OK;
    /// the last is Details. The hold (Secondary), which a remote reaches by holding OK, opens
    /// the card's whole menu instead.
    #[test]
    fn down_reaches_the_verbs_and_every_verb_is_one_press_away() {
        let mut settings = ctx_settings();
        let hosts = [host("paired", true, true, false)];
        let library = crate::library::LibraryShared::default();
        let device = crate::screens::Device {
            platform: crate::platform::Platform::Android,
            fallback_ui: true,
            ..crate::screens::Device::test()
        };
        let mut ctx = Ctx {
            hosts: &hosts,
            device: &device,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = HomeScreen::new();
        let mut go = |s: &mut HomeScreen, ev: MenuEvent| {
            let mut fx = Outbox::default();
            (s.menu(ev, &mut ctx, &mut fx), fx)
        };
        let (pulse, fx) = go(&mut s, MenuEvent::Move(MenuDir::Up));
        assert!(matches!(pulse, Some(MenuPulse::Boundary)) && fx.nav.is_none());
        let (pulse, _) = go(&mut s, MenuEvent::Move(MenuDir::Down));
        assert!(matches!(pulse, Some(MenuPulse::Move)) && s.verb() == Some(0));
        let (_, fx) = go(&mut s, MenuEvent::Confirm);
        assert_eq!(
            fx.tab,
            Some(crate::shell::Tab::Games),
            "Games opens its tab"
        );
        // Games, Connect with…, Details…, and no further.
        for _ in 0..2 {
            go(&mut s, MenuEvent::Move(MenuDir::Right));
        }
        let (pulse, _) = go(&mut s, MenuEvent::Move(MenuDir::Right));
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));
        let (_, fx) = go(&mut s, MenuEvent::Confirm);
        assert!(
            matches!(fx.nav, Some(crate::screens::Nav::Push(ref sc)) if matches!(**sc, Screen::CardMenu(_))),
            "Details… is the host's details"
        );
        // No games here yet: Down past the verbs refuses, Up returns to the card.
        let (pulse, _) = go(&mut s, MenuEvent::Move(MenuDir::Down));
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));
        go(&mut s, MenuEvent::Move(MenuDir::Up));
        assert_eq!(s.verb(), None);
        let (_, fx) = go(&mut s, MenuEvent::Secondary);
        assert!(
            matches!(fx.nav, Some(crate::screens::Nav::Push(ref sc)) if matches!(**sc, Screen::CardMenu(_))),
            "the hold opens the host options menu"
        );
    }

    /// The row asks for the games of the host it rests on, once, and again only when the
    /// shared list became another host's. A card in flight, a sleeping host and an
    /// unpaired one ask for nothing.
    #[test]
    fn the_row_asks_for_the_games_of_the_host_it_rests_on() {
        let mut desk = host("desk", true, true, false);
        desk.fp_hex = "d1".into();
        let asleep = host("asleep", true, false, true);
        let hosts = [desk.clone(), asleep];
        let mut s = HomeScreen::new();
        draw(&mut s, &hosts, 1);
        assert_eq!(
            s.wants_shelf(&hosts, "").map(|h| h.key.as_str()),
            Some("desk")
        );
        let shelf = LibraryScreen::embedded(&desk);
        let (mut settings, library) = (ctx_settings(), crate::library::LibraryShared::default());
        let ctx = &mut Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        s.set_shelf(shelf, ctx, &mut Outbox::default());
        assert!(s.wants_shelf(&hosts, "d1").is_none(), "asked once");
        assert!(
            s.wants_shelf(&hosts, "other").is_some(),
            "the list became another host's"
        );
        focus(&mut s, &hosts, "asleep");
        assert!(
            s.wants_shelf(&hosts, "").is_none(),
            "the carousel is still moving"
        );
        draw(&mut s, &hosts, 60);
        assert!(s.wants_shelf(&hosts, "").is_none(), "a fetch would wake it");
    }

    /// A pin's Confirm connects with that preset (one-off); the overlay title
    /// names the host and the preset.
    #[test]
    fn pinned_card_connects_with_its_preset() {
        let mut settings = ctx_settings();
        let mut pinned = host("ab\0p1", true, true, false);
        pinned.name = "Tower".into();
        pinned.pin = Some(crate::model::PresetChip {
            id: "p1".into(),
            name: "Work".into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        });
        let hosts = [pinned];
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = HomeScreen::new();
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        let intent = fx.connect.expect("a pinned card connects");
        assert_eq!(intent.preset.as_deref(), Some("p1"));
        assert_eq!(intent.title, "Tower · Work");
    }

    /// Connect on a host with a game up opens the desktop, and the takeover names the host.
    #[test]
    fn a_running_hosts_connect_names_the_host() {
        let mut settings = ctx_settings();
        let hosts = [HostRow {
            running: "Elden Ring".into(),
            ..host("busy", true, true, false)
        }];
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = HomeScreen::new();
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        let intent = fx.connect.expect("a connect");
        assert_eq!(intent.title, "busy");
        assert_eq!(intent.launch, None, "Connect launches nothing");
    }

    #[test]
    fn add_tile_is_always_last() {
        let mut settings = ctx_settings();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        let mut s = HomeScreen::new();
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(
            matches!(fx.nav, Some(crate::screens::Nav::Push(b)) if matches!(*b, Screen::AddHost(_)))
        );
    }

    /// With Auto-wake off a sleeping card reads Offline and promises no wake. Its Wake verb,
    /// the explicit one, stays.
    #[test]
    fn a_sleeping_card_promises_no_wake_with_auto_wake_off() {
        let asleep = HostRow {
            online: false,
            can_wake: true,
            ..HostRow::fixture("aa", "Tower")
        };
        assert_eq!(host_status(&asleep), Status::OfflineWakes);
        let off = HostRow {
            auto_wake_off: true,
            ..asleep
        };
        assert_eq!(host_status(&off), Status::Offline);
        let mut settings = ctx_settings();
        let library = crate::library::LibraryShared::default();
        let ctx = Ctx::test(&mut settings, &library);
        assert!(verbs(&Slot::Host(&off), &ctx).contains(&Verb::Wake));
    }

    /// What a saved card reads for each set of flags its row carries. A card that is not
    /// paired reads Not paired whatever its pin: the console has no first-use trust, so OK on
    /// it pairs.
    #[test]
    fn a_saved_cards_status_follows_its_row() {
        let online = HostRow::fixture("aa", "Tower");
        let asleep = HostRow {
            online: false,
            ..online.clone()
        };
        let wakes = HostRow {
            can_wake: true,
            ..asleep.clone()
        };
        let unpaired = HostRow {
            paired: false,
            ..online.clone()
        };
        let up = |h: &HostRow| HostRow {
            running: "Hades".into(),
            ..h.clone()
        };
        let here = |h: &HostRow| HostRow {
            local: true,
            ..h.clone()
        };
        let unpinned = |h: &HostRow| HostRow {
            fp_hex: String::new(),
            ..h.clone()
        };
        let hades = || Status::Playing("Hades".into());
        let rows = [
            ("asleep", asleep.clone(), Status::Offline),
            ("asleep with a MAC", wakes.clone(), Status::OfflineWakes),
            (
                "asleep, Auto-wake off",
                HostRow {
                    auto_wake_off: true,
                    ..wakes.clone()
                },
                Status::Offline,
            ),
            ("asleep, this device's own", here(&wakes), Status::Offline),
            (
                "asleep beats not paired",
                HostRow {
                    paired: false,
                    ..unpinned(&up(&wakes))
                },
                Status::OfflineWakes,
            ),
            ("not paired", unpinned(&unpaired), Status::NotPaired),
            (
                "not paired, with a pin",
                here(&up(&unpaired)),
                Status::NotPaired,
            ),
            ("paired, without a pin", unpinned(&online), Status::Online),
            ("a game up", up(&online), hades()),
            (
                "a game up on this device's own",
                here(&up(&online)),
                hades(),
            ),
            ("this device's own", here(&online), Status::Here),
            (
                "online with a MAC",
                HostRow {
                    can_wake: true,
                    ..online.clone()
                },
                Status::Online,
            ),
        ];
        for (why, h, want) in rows {
            assert_eq!(host_status(&h), want, "{why}");
        }
    }

    /// Back offers Quit only where the app can close itself.
    #[test]
    fn quit_is_hinted_only_where_the_app_can_quit() {
        let mut settings = ctx_settings();
        let library = crate::library::LibraryShared::default();
        for (platform, tv, quits) in [
            (crate::platform::Platform::Android, false, true),
            (crate::platform::Platform::Apple, false, true),
            (crate::platform::Platform::Apple, true, false),
        ] {
            let device = crate::screens::Device {
                platform,
                tv,
                ..crate::screens::Device::test()
            };
            let ctx = Ctx {
                device: &device,
                ..Ctx::test(&mut settings, &library)
            };
            let hints = HomeScreen::new().hints(&ctx);
            assert_eq!(
                hints.iter().any(|h| h.key == HintKey::Back),
                quits,
                "{platform:?} tv={tv}"
            );
        }
    }

    /// Right goes through the tree, three presses between frames included (the culled
    /// tiles are still targets), and the plate lands on the tile focus reached.
    #[test]
    fn the_row_moves_through_the_tree_and_the_plate_lands() {
        let mut settings = ctx_settings();
        let hosts = [
            host("a", true, true, false),
            host("b", true, true, false),
            host("c", true, true, false),
            host("d", true, true, false),
        ];
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        let mut s = HomeScreen::new();
        let frame = |s: &mut HomeScreen, ctx: &mut Ctx, surface: &mut skia_safe::Surface| {
            ctx.t += 1.0 / 60.0;
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, ctx);
        };
        for _ in 0..60 {
            frame(&mut s, &mut ctx, &mut surface);
        }
        let mut fx = Outbox::default();
        for _ in 0..3 {
            s.menu(MenuEvent::Move(MenuDir::Right), &mut ctx, &mut fx);
        }
        assert_eq!(
            s.cursor(&hosts),
            3,
            "three presses in one frame reach the fourth tile"
        );
        let mut landed = false;
        for _ in 0..120 {
            frame(&mut s, &mut ctx, &mut surface);
            landed |= !s.tree().plate_busy();
        }
        let (plate, _) = s.tree().plate_rect().unwrap();
        let tile = s.tree().rect("d").unwrap();
        assert!(
            (plate.center_x() - tile.center_x()).abs() < 0.5,
            "{plate:?} vs {tile:?}"
        );
        assert!(
            landed,
            "the plate lands and its sweep ends within two seconds"
        );
    }

    /// Settings that group the hosts by status, and a ui whose focus plate does not draw.
    fn grouped() -> (pf_client_core::trust::Settings, &'static Frame) {
        let mut settings = ctx_settings();
        settings
            .extra
            .insert(HOST_GROUPING_KEY.into(), "status".into());
        let ui: &'static Frame = Box::leak(Box::default());
        ui.el.set_dormant(true);
        (settings, ui)
    }

    /// With the hosts grouped, the caption's room over the row moves the games down too: they
    /// keep their air under the verbs.
    #[test]
    fn grouped_hosts_keep_the_air_over_the_games() {
        let desk = host("desk", true, true, false);
        let hosts = [desk.clone()];
        let (mut settings, ui) = grouped();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ui,
            ..Ctx::test(&mut settings, &library)
        };
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        let mut s = HomeScreen::with_games(&desk);
        for _ in 0..3 {
            ctx.t += 1.0 / 60.0;
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        }
        let verb = s.tree().rect(&state::verb_id(0)).expect("the first verb");
        let air = s.shelf_rect().top - verb.bottom;
        assert!(
            (air - GAMES_AIR as f32).abs() < 0.01,
            "{air} over the games"
        );
    }

    /// A group's caption arrives with its card: on the entrance's first frame neither shows,
    /// and once the card has landed the caption stands over it.
    #[test]
    fn a_group_caption_fades_in_with_its_card() {
        let hosts = [host("desk", true, true, false)];
        let (mut settings, ui) = grouped();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ui,
            ..Ctx::test(&mut settings, &library)
        };
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        let mut s = HomeScreen::new();
        // Lit pixels between the screen's top and the card's: the caption alone stands there.
        let mut caption = |s: &mut HomeScreen, ctx: &mut Ctx| {
            surface.canvas().clear(skia_safe::Color::BLACK);
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, ctx);
            let card = s.tree().rect("desk").unwrap();
            let px = surface.peek_pixels().unwrap();
            let (top, bottom) = (rect.top as i32, card.top as i32 - 2);
            (top..bottom)
                .flat_map(|y| (0..1280).map(move |x| (x, y)))
                .filter(|&p| px.get_color(p).r() > 40)
                .count()
        };
        assert_eq!(
            caption(&mut s, &mut ctx),
            0,
            "the caption came before its card"
        );
        for _ in 0..60 {
            ctx.t += 1.0 / 60.0;
            caption(&mut s, &mut ctx);
        }
        assert!(
            caption(&mut s, &mut ctx) > 0,
            "the caption stands over its card"
        );
    }

    /// The verbs' scroll spans the screen over the row; a card under it still takes the
    /// pointer. Hover focuses a card, and a press on the focused card connects.
    #[test]
    fn a_mouse_focuses_a_card_and_connects_on_it() {
        let mut settings = ctx_settings();
        let hosts = [host("a", true, true, false), host("b", true, true, false)];
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        let mut s = HomeScreen::new();
        for _ in 0..60 {
            ctx.t += 1.0 / 60.0;
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        }
        let b = s.tree().rect("b").unwrap();
        let at = |kind| Pointer {
            x: f64::from(b.center_x()),
            y: f64::from(b.center_y()),
            kind,
        };
        let mut fx = Outbox::default();
        assert!(s.pointer(at(PointerKind::Move), &mut ctx, &mut fx));
        assert_eq!(s.cursor(&hosts), 1, "hover focuses the card");
        s.pointer(at(PointerKind::Press), &mut ctx, &mut fx);
        assert!(fx.connect.is_some(), "a press on the focused card connects");
    }

    /// The row follows Settings: a sort inside bands, Online before Offline, presets by name
    /// with "No preset" last, and a host never connected to last under Last connected. Ties
    /// keep the order the host sent.
    #[test]
    fn the_row_follows_the_order_settings() {
        let chip = |name: &str| crate::model::PresetChip {
            id: name.into(),
            name: name.into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        };
        let row = || {
            let mut c = host("charlie", true, false, false);
            c.last_used = Some(30);
            c.bound_preset = Some(chip("Travel"));
            let mut a = host("alpha", true, true, false);
            a.last_used = Some(10);
            let b = host("Bravo", true, true, false);
            vec![c, a, b]
        };
        let order = |sort: &str, grouping: &str| -> Vec<String> {
            let mut s = pf_client_core::trust::Settings::default();
            s.extra.insert(HOST_SORT_KEY.into(), sort.into());
            s.extra.insert(HOST_GROUPING_KEY.into(), grouping.into());
            let mut hosts = row();
            arrange(&mut hosts, &s);
            hosts.into_iter().map(|h| h.key).collect()
        };
        assert_eq!(order("added", "none"), ["charlie", "alpha", "Bravo"]);
        assert_eq!(order("name", "none"), ["alpha", "Bravo", "charlie"]);
        assert_eq!(
            order("lastConnected", "none"),
            ["charlie", "alpha", "Bravo"]
        );
        assert_eq!(order("name", "status"), ["alpha", "Bravo", "charlie"]);
        assert_eq!(order("added", "status"), ["alpha", "Bravo", "charlie"]);
        assert_eq!(order("name", "preset"), ["charlie", "alpha", "Bravo"]);
        // Apple's older spelling of the preset grouping still groups.
        assert_eq!(order("name", "profile"), ["charlie", "alpha", "Bravo"]);
        let travel = row().remove(0);
        assert_eq!(group_of(&travel, "preset").as_deref(), Some("Travel"));
        assert_eq!(group_of(&travel, "status").as_deref(), Some("Offline"));
        assert_eq!(group_of(&travel, "none"), None);
    }
}
