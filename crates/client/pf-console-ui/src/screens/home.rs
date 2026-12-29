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
//! The games are the Games tab's grid for that host, in one page with the row. The shell has
//! them fetched once the row settles on a paired, online host. Up from their top row returns to
//! the verbs.
//!
//! Discovery churns the list; focus follows the tile key, not the index. A press on
//! another card only focuses it; a second press connects. Pin with the tests in this
//! module: key-follow, confirm routing, verbs, pinned-card preset, trailing Add Host.
//!
//! This file says what each tile is and does. [`state`] holds what Home knows, [`view`] how it
//! looks, and [`tile`] draws a tile.

use crate::model::{ConsoleCmd, HostRow};
use crate::screens::card_menu::{Action, CardMenu};
use crate::screens::pair::{Offer, Pair};
use crate::screens::profiles::ProfilesScreen;
use crate::screens::{Ctx, Outbox, Screen};
use crate::theme::space;
use crate::view::Hosted;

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

#[cfg_attr(not(test), allow(dead_code))] // Home does not draw them yet.
mod rows;
mod state;
mod tile;
mod view;
#[cfg(test)]
mod walk;
pub(crate) use state::{Home, Msg};
use tile::*;

/// Home as the shell holds it.
pub(crate) type HomeScreen = Hosted<Home>;

impl HomeScreen {
    pub(crate) fn new() -> HomeScreen {
        Hosted::of(Home::default())
    }
}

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
    /// The host's invite ended, so nothing connects: its details remove it.
    Details(&'h HostRow),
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
        Slot::Host(h) if h.invite_ended == Some(true) => OnOk::Details(h),
        Slot::Host(h) if h.wakes_on_ok() => OnOk::WakeConnect(h),
        Slot::Host(h) => OnOk::Connect(h),
    }
}

/// What a card offers besides OK, each one press away under it, declared in the order the
/// buttons stand.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Verb {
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
        Verb::Pair => {
            let pair = Pair::new(h, &ctx.device.name, Offer::Any);
            fx.push(Screen::Pair(Hosted::of(pair)));
        }
        Verb::AddHost => super::card_menu::save_host(h, fx),
        Verb::Games => fx.tab = Some(crate::shell::Tab::Games),
        Verb::ConnectWith => fx.push(Screen::CardMenu(crate::view::Hosted::of(
            CardMenu::connect_with(h),
        ))),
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
        Verb::Details => fx.push(Screen::CardMenu(crate::view::Hosted::of(
            CardMenu::host_details(h),
        ))),
    }
}

/// The key of the card a bare launch opens on: the stored default where it names a paired
/// host's own card, else the only such card ([`pf_client_core::start::default_host`]).
pub(crate) fn default_key<'a>(
    hosts: &'a [HostRow],
    s: &pf_client_core::trust::Settings,
) -> Option<&'a str> {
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
        Slot::Host(h) if h.invite_ended.is_some() => return None,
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
    use crate::pointer::PointerKind;
    use crate::render::Work;
    use crate::screens::ScreenView;
    use crate::testbed::Testbed;
    use crate::theme::{Frame, Type, HALF_CAP};
    use crate::view::Drawn;
    use crate::widgets::avatar::{BADGE, BADGE_CORNER};
    use pf_client_core::host_status::{Status, Tile};
    use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
    use skia_safe::Rect;

    mod offers;

    impl HomeScreen {
        pub(crate) fn on_add_tile_for_test(&self) -> bool {
            self.key.as_deref() == Some(ADD_KEY)
        }

        /// The place of the row's tile among `hosts`.
        fn cursor(&self, hosts: &[HostRow]) -> usize {
            self.at(hosts)
        }

        /// The verb focus is on.
        fn verb(&self) -> Option<usize> {
            match self.on {
                state::Spot::Verb(i) => Some(i),
                _ => None,
            }
        }

        /// Where the games go.
        pub(crate) fn shelf_rect(&mut self) -> skia_safe::Rect {
            let room = self.tree().room_from(view::GAMES);
            room.expect("a frame was drawn")
        }

        /// Has the tree focus the tile of `key`, also before the first frame.
        fn focus_tile(&mut self, key: &str, ctx: &mut Ctx) {
            let mut fx = Outbox {
                focus: Some(crate::screens::Focus::On(key.into())),
                ..Outbox::default()
            };
            self.follow(ctx, &mut fx);
            assert_eq!(self.key.as_deref(), Some(key));
        }

        /// Home over the games of `host`, before they are listed.
        pub(crate) fn with_games(host: &HostRow) -> HomeScreen {
            let mut home = HomeScreen::new();
            let games = crate::screens::library::Library::embedded(host);
            home.state_mut().games = Some(Box::new(games));
            home
        }
    }

    fn host(key: &str, paired: bool, online: bool, can_wake: bool) -> HostRow {
        HostRow {
            fp_hex: if paired { "ab".into() } else { String::new() },
            paired,
            online,
            can_wake,
            ..HostRow::fixture(key, key)
        }
    }

    /// Home over `hosts`, in the part of the screen that the shell gives it.
    fn bed(hosts: &[HostRow]) -> Testbed<HomeScreen> {
        let mut bed = Testbed::new(HomeScreen::new(), hosts);
        bed.rect = Rect::from_xywh(0.0, 64.0, 1280.0, 650.0);
        bed
    }

    /// Focus on the tile of `key`, with no frame drawn for it.
    fn focus(bed: &mut Testbed<HomeScreen>, key: &str) {
        bed.with(|s, ctx, _| s.focus_tile(key, ctx));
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
        let a = host("a", true, true, false);
        let b = host("b", true, true, false);
        let mut bed = bed(&[a.clone(), b.clone()]);
        bed.frames(1);
        focus(&mut bed, "b");
        // A new host inserted in front; focus must stay on "b".
        let c = host("c", false, true, false);
        bed.hosts = vec![c, a, b];
        bed.frames(1);
        assert_eq!(bed.screen.cursor(&bed.hosts), 2);
    }

    /// The row's tile goes while no frame is drawn. Until Home is told, it stands for no host. Then
    /// the tile that took its place is the row's, and past the last host that is Rescan.
    #[test]
    fn a_tile_that_goes_leaves_its_place_to_the_next() {
        let hosts = ["a", "b", "c"].map(|key| host(key, true, true, false));
        let mut bed = bed(&hosts);
        focus(&mut bed, "b");
        let two = [hosts[0].clone(), hosts[2].clone()];
        for (left, heir) in [(&two[..], "c"), (&[], SCAN_KEY)] {
            bed.hosts = left.to_vec();
            assert!(bed.screen.wants_shelf(left, "").is_none());
            bed.with(|s, ctx, fx| s.catch_up(ctx, fx));
            assert_eq!(bed.screen.key.as_deref(), Some(heir));
        }
    }

    #[test]
    fn confirm_routes_by_host_state() {
        let mut bed = bed(&[
            host("paired-online", true, true, false),
            host("unpaired", false, true, false),
            host("asleep", true, false, true),
        ]);
        bed.pad(MenuEvent::Confirm);
        assert!(bed.fx.connect.take().is_some());

        focus(&mut bed, "unpaired");
        bed.pad(MenuEvent::Confirm);
        assert!(matches!(bed.fx.nav, Some(crate::screens::Nav::Push(_))));
        assert!(bed.fx.connect.is_none());

        focus(&mut bed, "asleep");
        bed.pad(MenuEvent::Confirm);
        assert!(matches!(
            bed.fx.cmds.first(),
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
        let mut bed = bed(&hosts);
        bed.device = device.clone();
        for _ in 0..3 {
            bed.go(MenuDir::Right);
        }
        assert_eq!(bed.screen.key.as_deref(), Some(UPDATE_KEY));
        let first = bed.with(|_, ctx, _| state::keys(ctx).next());
        assert_eq!(first.as_deref(), Some("desk"));
        bed.pad(MenuEvent::Confirm);
        assert!(matches!(bed.fx.nav, Some(crate::screens::Nav::Push(ref b))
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
        let mut s = bed(&[host("paired", true, true, false)]);
        s.device = crate::screens::Device {
            platform: crate::platform::Platform::Android,
            fallback_ui: true,
            ..crate::screens::Device::test()
        };
        let go = |bed: &mut Testbed<HomeScreen>, ev: MenuEvent| {
            (bed.pad(ev), std::mem::take(&mut bed.fx))
        };
        let (pulse, fx) = go(&mut s, MenuEvent::Move(MenuDir::Up));
        assert!(matches!(pulse, Some(MenuPulse::Boundary)) && fx.nav.is_none());
        let (pulse, _) = go(&mut s, MenuEvent::Move(MenuDir::Down));
        assert!(matches!(pulse, Some(MenuPulse::Move)) && s.screen.verb() == Some(0));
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
        assert_eq!(s.screen.verb(), None);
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
        let mut bed = bed(&hosts);
        bed.frames(1);
        assert_eq!(
            (bed.screen.wants_shelf(&hosts, "")).map(|h| h.key.as_str()),
            Some("desk")
        );
        bed.with(|s, ctx, fx| s.tell(Msg::Fetch, ctx, fx));
        assert!(matches!(
            &bed.fx.cmds[..],
            [ConsoleCmd::FetchLibrary { .. }]
        ));
        assert!(bed.screen.wants_shelf(&hosts, "d1").is_none(), "asked once");
        assert!(
            bed.screen.wants_shelf(&hosts, "other").is_some(),
            "the list became another host's"
        );
        focus(&mut bed, "asleep");
        assert!(
            bed.screen.wants_shelf(&hosts, "").is_none(),
            "the carousel is still moving"
        );
        bed.frames(60);
        assert!(
            bed.screen.wants_shelf(&hosts, "").is_none(),
            "a fetch would wake it"
        );
    }

    /// A pin's Confirm connects with that preset (one-off); the overlay title
    /// names the host and the preset.
    #[test]
    fn pinned_card_connects_with_its_preset() {
        let mut pinned = host("ab\0p1", true, true, false);
        pinned.name = "Tower".into();
        pinned.pin = Some(crate::model::PresetChip {
            id: "p1".into(),
            name: "Work".into(),
            accent: None,
            bitrate_kbps: None,
            host_screen: None,
        });
        let mut bed = bed(&[pinned]);
        bed.pad(MenuEvent::Confirm);
        let intent = bed.fx.connect.expect("a pinned card connects");
        assert_eq!(intent.preset.as_deref(), Some("p1"));
        assert_eq!(intent.title, "Tower · Work");
    }

    /// Connect on a host with a game up opens the desktop, and the takeover names the host.
    #[test]
    fn a_running_hosts_connect_names_the_host() {
        let mut bed = bed(&[HostRow {
            running: "Elden Ring".into(),
            ..host("busy", true, true, false)
        }]);
        bed.pad(MenuEvent::Confirm);
        let intent = bed.fx.connect.expect("a connect");
        assert_eq!(intent.title, "busy");
        assert_eq!(intent.launch, None, "Connect launches nothing");
    }

    #[test]
    fn add_tile_is_always_last() {
        let mut bed = bed(&[]);
        bed.pad(MenuEvent::Confirm);
        assert!(
            matches!(bed.fx.nav, Some(crate::screens::Nav::Push(b)) if matches!(*b, Screen::AddHost(_)))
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

    /// What a frame costs: nothing where nothing changed, the cards' and the verbs' attributes for
    /// a focus move, one card's nodes for a host that appears.
    #[test]
    fn a_frame_edits_what_changed_and_an_unchanged_one_nothing() {
        let host = |key: &str| HostRow {
            fp_hex: key.into(),
            ..HostRow::fixture(key, key)
        };
        let mut bed = Testbed::new(HomeScreen::new(), &[host("a"), host("b")]);
        let work = |bed: &mut Testbed<HomeScreen>| {
            bed.frames(1);
            bed.screen.tree().last()
        };
        work(&mut bed);
        assert_eq!(work(&mut bed), Work::default());
        let same = bed.with(|s, ctx, _| s.props(ctx) == s.props(ctx));
        assert!(same, "the component does not run");
        bed.go(MenuDir::Right);
        let moved = work(&mut bed);
        assert_eq!(work(&mut bed), Work::default(), "only motion");
        bed.hosts.insert(1, host("x"));
        let came = work(&mut bed);
        assert_eq!(work(&mut bed), Work::default());
        println!("a focus move: {moved:?}, a host appearing: {came:?}");
        assert_eq!((moved.edits, moved.layouts), (2, 0), "the two cards' lift");
        assert_eq!(bed.screen.key.as_deref(), Some("b"));
        assert_eq!(came.layouts, 1);
    }

    /// Right goes through the tree, three presses between frames included (the culled
    /// tiles are still targets), and the plate lands on the tile focus reached.
    #[test]
    fn the_row_moves_through_the_tree_and_the_plate_lands() {
        let mut bed = bed(&["a", "b", "c", "d"].map(|key| host(key, true, true, false)));
        bed.frames(60);
        for _ in 0..3 {
            bed.go(MenuDir::Right);
        }
        assert_eq!(
            bed.screen.cursor(&bed.hosts),
            3,
            "three presses in one frame reach the fourth tile"
        );
        let mut landed = false;
        for _ in 0..120 {
            bed.frames(1);
            landed |= !bed.screen.tree().plate_busy();
        }
        let (plate, _) = bed.screen.tree().plate_rect().unwrap();
        let tile = bed.screen.tree().rect("d").unwrap();
        assert!(
            (plate.center_x() - tile.center_x()).abs() < 0.5,
            "{plate:?} vs {tile:?}"
        );
        assert!(
            landed,
            "the plate lands and its sweep ends within two seconds"
        );
    }

    /// Home over one host, `desk`, with the hosts grouped by status. Its focus plate does not draw.
    fn grouped(home: HomeScreen, desk: HostRow) -> Testbed<HomeScreen> {
        let mut bed = bed(&[desk]);
        bed.screen = home;
        let group = (HOST_GROUPING_KEY.into(), "status".into());
        bed.settings.extra.extend([group]);
        bed.screen.tree().rests(true);
        bed
    }

    /// With the hosts grouped, the caption's room over the row moves the games down too: they
    /// keep their air under the verbs.
    #[test]
    fn grouped_hosts_keep_the_air_over_the_games() {
        let desk = host("desk", true, true, false);
        let mut bed = grouped(HomeScreen::with_games(&desk), desk);
        bed.frames(3);
        let verb = bed.screen.tree().rect(&state::verb_id(0));
        let air = bed.screen.shelf_rect().top - verb.expect("the first verb").bottom;
        assert!(
            (air - GAMES_AIR as f32).abs() < 0.01,
            "{air} over the games"
        );
    }

    /// A group's caption arrives with its card: on the entrance's first frame neither shows,
    /// and once the card has landed the caption stands over it.
    #[test]
    fn a_group_caption_fades_in_with_its_card() {
        let mut bed = grouped(HomeScreen::new(), host("desk", true, true, false));
        // Lit pixels between the screen's top and the card's: the caption alone stands there.
        let caption = |bed: &mut Testbed<HomeScreen>| {
            bed.surface.canvas().clear(skia_safe::Color::BLACK);
            bed.frames(1);
            let card = bed.screen.tree().rect("desk").unwrap();
            let px = bed.surface.peek_pixels().unwrap();
            let (top, bottom) = (bed.rect.top as i32, card.top as i32 - 2);
            (top..bottom)
                .flat_map(|y| (0..1280).map(move |x| (x, y)))
                .filter(|&p| px.get_color(p).r() > 40)
                .count()
        };
        assert_eq!(caption(&mut bed), 0, "the caption came before its card");
        bed.frames(60);
        assert!(caption(&mut bed) > 0, "the caption stands over its card");
    }

    /// The verbs' scroll spans the screen over the row; a card under it still takes the
    /// pointer. Hover focuses a card, and a press on the focused card connects.
    #[test]
    fn a_mouse_focuses_a_card_and_connects_on_it() {
        let mut bed = bed(&[host("a", true, true, false), host("b", true, true, false)]);
        bed.frames(60);
        let b = bed.screen.tree().rect("b").unwrap().center();
        assert!(bed.point(b, PointerKind::Move));
        assert_eq!(bed.screen.cursor(&bed.hosts), 1, "hover focuses the card");
        bed.point(b, PointerKind::Press);
        assert!(
            bed.fx.connect.is_some(),
            "a press on the focused card connects"
        );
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
