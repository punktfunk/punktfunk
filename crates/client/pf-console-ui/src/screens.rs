//! Console screens and the shared contract they answer.
//!
//! Each screen owns its focus and content. [`crate::shell::Shell`] owns the stack,
//! transitions, chrome, and overlays. A screen never draws its own background or
//! hint bar, so every screen animates and reads the same way.

pub(crate) mod add_controller;
pub(crate) mod add_host;
pub(crate) mod bind_preset;
pub(crate) mod card_menu;
pub(crate) mod change_order;
pub(crate) mod feel;
pub(crate) mod grants;
pub(crate) mod home;
pub(crate) mod input_test;
pub(crate) mod key_combo_editor;
pub(crate) mod library;
pub(crate) mod licenses;
pub(crate) mod map;

pub(crate) mod pair;
pub(crate) mod pin_hosts;
pub(crate) mod players;
pub(crate) mod power;
pub(crate) mod preset;
pub(crate) mod profiles;
pub(crate) mod prompt;
pub(crate) mod ring_editor;
pub(crate) mod settings;
pub(crate) mod shortcuts;
pub(crate) mod speed_test;
pub(crate) mod style;
pub(crate) mod title;
pub(crate) mod title_menu;
pub(crate) mod unlock;
pub(crate) mod update;

use crate::glyphs::Hint;
use crate::library::LibraryShared;
use crate::model::{ConsoleCmd, HostRow};
use crate::pointer::Pointer;
use crate::theme::Fonts;
use crate::view::shell::Foot;
use crate::view::Hosted;
use pf_client_core::console::OverlayAction;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use pf_client_core::{menu_nav::PadInfo, trust};
use skia_safe::{Image, Rect};
use std::borrow::Cow;

/// Backdrop the shell crossfades on push/pop.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bg {
    Aurora,
    /// Same mesh as [`Bg::Aurora`], calmed. The shell chases one `calm` uniform — not a second shader.
    Form,
}

/// This device, as its host describes it. The bridge's create JSON carries it flattened, each
/// field under its own key ([`crate::bridge::CreateOptions`]); a key left out reads as its
/// field's default. Fixed for the shell's life but for `av1_ok` (the overlay corrects it
/// before the first frame), `native_mode` (each frame), `code`
/// ([`crate::ConsoleShared::set_device_code`]) and `update`
/// ([`crate::ConsoleShared::set_update`]).
#[derive(Clone, Debug, serde::Deserialize)]
pub struct Device {
    /// Which settings rows exist. The host's constructor names it; the JSON never does.
    #[serde(skip, default = "desktop")]
    pub platform: crate::platform::Platform,
    /// What a test has the platform offer in place of its own facts.
    #[cfg(test)]
    #[serde(skip)]
    pub(crate) facts: Option<&'static crate::platform::PlatformFacts>,
    /// This device's own screen, for the Aspect row: the JSON's `screen` and `safe_area`.
    /// `None` where streams go to a window or a TV: only a panel of an unusual shape (a phone)
    /// changes what the row offers.
    #[serde(flatten, deserialize_with = "screen_keys")]
    pub screen: Option<crate::shell::DeviceScreen>,
    /// The mode a Native stream asks for here: the display the window is on, which the
    /// desktop overlay corrects each frame. `None` where nothing has said.
    #[serde(skip)]
    pub native_mode: Option<punktfunk_core::Mode>,
    /// The system's interface size over the console's own: Steam Game Mode's slider, which the
    /// desktop overlay corrects each frame. `1.0` where nothing has said.
    #[serde(skip, default = "one")]
    pub system_ui: f64,
    /// The device's own keyboard types into every open field, so this shell never raises its
    /// keyboard tray: Steam's on a Steam Deck, tvOS's on an Apple TV.
    #[serde(default)]
    pub system_keyboard: bool,
    /// A TV (Apple TV, Android TV): rows for a phone's sensors do nothing, nor do a clipboard's,
    /// bar Android TV's shared clipboard.
    #[serde(default)]
    pub tv: bool,
    /// A headset whose windows stand in a room (Apple Vision Pro): its audio can be placed
    /// there and its picture shown on more than a flat window.
    #[serde(default)]
    pub spatial: bool,
    /// The host has another interface when the console is off (a phone's touch shell), which
    /// gates the console-off row. False on a desktop and a TV: "off" would strand the player.
    #[serde(default)]
    pub fallback_ui: bool,
    /// The host answers [`ConsoleCmd::SetHidden`] and [`ConsoleCmd::FetchHidden`], so a title
    /// offers Hide for me where the box says this device may. False offers it nowhere.
    #[serde(default)]
    pub hides: bool,
    /// This device decodes PyroWave, by the probe that gates the client's `CODEC_PYROWAVE`
    /// advertisement. False marks the codec row's PyroWave value unsupported.
    #[serde(default)]
    pub pyrowave_ok: bool,
    /// This device decodes AV1 in hardware, the answer that gates the client's `CODEC_AV1`
    /// advertisement (`pf_client_core::video::av1_advertised`). False marks the codec row's AV1
    /// value unsupported. Absent reads as true; a host that learns it late corrects it.
    #[serde(default = "yes")]
    pub av1_ok: bool,
    /// The display lists HDR10 and the OS lights nothing above SDR white, so an HDR stream
    /// comes out darker than SDR. The HDR row then asks once before it turns on.
    #[serde(default)]
    pub hdr_no_headroom: bool,
    /// The host plays the menu's sounds ([`crate::shell::Shell::play_sounds_on`]), so the
    /// sound fonts are offered.
    #[serde(skip)]
    pub menu_sounds: bool,
    /// This device can keep its Wi-Fi on one access point for a stream
    /// (`pf_client_core::wifi_lock::offered`). The session says it; the JSON never does.
    #[serde(skip)]
    pub wifi_lock: bool,
    /// Where a controller is paired. The session says it; the JSON never does.
    #[serde(skip)]
    pub pairs: Pairs,
    /// The name the host stores this client under when pairing.
    #[serde(rename = "device_name")]
    pub name: String,
    /// The code a host lists this device under, as core reports it with a wait for approval
    /// (`punktfunk_core::client::ConnectParams::on_pending`). It is shown while the request
    /// waits; the host's web console shows the same one. `None` until a wait brings it: each new
    /// dial or request starts without one.
    #[serde(rename = "device_code", default)]
    pub code: Option<String>,
    /// The version Settings and the licenses screen show, verbatim: the app's own, with its
    /// build. Absent reads as this kit's release, which every canary shares.
    #[serde(default = "kit_version")]
    pub version: String,
    /// This app's updater. `None` where the platform has none: no update row, tile or screen.
    #[serde(skip)]
    pub update: Option<crate::model::AppUpdate>,
}

/// Where a controller is paired. The board's Add card searches only for `Here`: elsewhere it
/// says where to pair, in words that follow the platform ([`crate::platform::PlatformFacts`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pairs {
    /// In the system's own settings.
    #[default]
    Elsewhere,
    /// In this console: the session has Bluetooth to do it with.
    Here,
    /// In Steam: it owns Bluetooth in Game Mode.
    Steam,
}

impl Default for Device {
    /// What a host that says nothing describes, as the create JSON reads its absent keys: a
    /// desktop that claims AV1 and nothing else.
    fn default() -> Device {
        Device {
            platform: desktop(),
            #[cfg(test)]
            facts: None,
            screen: None,
            native_mode: None,
            system_ui: 1.0,
            system_keyboard: false,
            tv: false,
            spatial: false,
            fallback_ui: false,
            hides: false,
            pyrowave_ok: false,
            av1_ok: yes(),
            hdr_no_headroom: false,
            menu_sounds: false,
            wifi_lock: false,
            pairs: Pairs::default(),
            name: String::new(),
            code: None,
            version: kit_version(),
            update: None,
        }
    }
}

fn desktop() -> crate::platform::Platform {
    crate::platform::Platform::Desktop
}

fn one() -> f64 {
    1.0
}

fn yes() -> bool {
    true
}

fn kit_version() -> String {
    crate::VERSION.into()
}

/// [`Device::screen`] from the create JSON's `screen` and `safe_area`, each a landscape
/// `[w, h]`. A screen sent without a safe area is safe whole.
fn screen_keys<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<crate::shell::DeviceScreen>, D::Error> {
    #[derive(serde::Deserialize)]
    struct Keys {
        #[serde(default)]
        screen: Option<(u32, u32)>,
        #[serde(default)]
        safe_area: Option<(u32, u32)>,
    }
    let k = <Keys as serde::Deserialize>::deserialize(d)?;
    Ok(k.screen.map(|full| crate::shell::DeviceScreen {
        full,
        safe: k.safe_area.unwrap_or(full),
    }))
}

/// Per-event screen context. `settings` is mut — the settings screen persists in place.
pub struct Ctx<'a> {
    pub hosts: &'a [HostRow],
    /// Live library slot; the top screen owns it.
    pub library: &'a LibraryShared,
    /// What the host last said of its other input devices and of the Bluetooth adapter.
    pub(crate) console: &'a crate::model::ConsoleShared,
    pub settings: &'a mut trust::Settings,
    /// Persistence for `settings` and the preset catalog. A settings change goes through
    /// [`Ctx::write`].
    pub store: &'a dyn crate::store::SettingsStore,
    pub pads: &'a [PadInfo],
    /// A session streams from this process. Player numbers hold still until it ends.
    pub streaming: bool,
    /// This app's Bluetooth access is refused, as its host last said.
    pub(crate) bluetooth_off: bool,
    /// A keyboard is attached, as its host last said. One can come while a screen is up.
    pub(crate) keyboard: bool,
    pub device: &'a Device,
    /// Shell clock in seconds (spinners, pulses).
    pub t: f64,
    /// The time of day of this frame, ms since 1970: what says how long ago something was.
    pub(crate) now_ms: u64,
    /// What each paired host listed of its profiles this run.
    pub(crate) profiles: &'a profiles::ProfileBook,
    /// The sides of a split screen; `None` with no sides.
    pub(crate) split: Option<&'a map::Split>,
    /// This frame's ink, motion and inset. Input reads the last frame's.
    pub ui: &'a crate::theme::Frame,
}

impl Device {
    /// What this device's platform offers.
    pub(crate) fn facts(&self) -> &'static crate::platform::PlatformFacts {
        #[cfg(test)]
        if let Some(facts) = self.facts {
            return facts;
        }
        self.platform.facts()
    }

    /// Apple with no handheld screen, no TV and no room around it.
    pub(crate) fn is_mac(&self) -> bool {
        self.platform == crate::platform::Platform::Apple
            && self.screen.is_none()
            && !self.tv
            && !self.spatial
    }

    /// Whether the app may close itself: the platform's answer, and a Mac's, which the one
    /// Apple platform cannot give for the iPhone, the TV and the Vision Pro.
    pub(crate) fn can_quit(&self) -> bool {
        self.platform.can_quit() || self.is_mac()
    }
}

#[cfg(test)]
impl Device {
    /// The desktop session's device ([`crate::shell::ConsoleOptions::desktop`]), named `test`.
    pub(crate) fn test() -> Device {
        crate::shell::ConsoleOptions::desktop("test".into(), false).device
    }
}

/// The time of day at which every test and every dump starts, ms since 1970: a full minute, one for the
/// whole run. A title says how long before it somebody played, so its words are the same in each run.
#[cfg(test)]
pub(crate) static NOW_MS: std::sync::LazyLock<u64> =
    std::sync::LazyLock::new(|| crate::shell::system_ms() / 60_000 * 60_000);

#[cfg(test)]
impl<'a> Ctx<'a> {
    /// [`Device::test`] over the file store, with no hosts or pads. Tests override the rest
    /// by struct update.
    pub(crate) fn test(settings: &'a mut trust::Settings, library: &'a LibraryShared) -> Ctx<'a> {
        static DESKTOP: std::sync::LazyLock<Device> = std::sync::LazyLock::new(Device::test);
        Ctx {
            hosts: &[],
            library,
            console: Box::leak(Box::default()),
            settings,
            store: crate::store::file_store(),
            pads: &[],
            streaming: false,
            bluetooth_off: false,
            keyboard: false,
            device: &DESKTOP,
            t: 0.0,
            now_ms: *NOW_MS,
            profiles: &profiles::NO_PROFILES,
            split: None,
            ui: Box::leak(Box::default()),
        }
    }
}

impl Ctx<'_> {
    /// Rebases `settings` on the store, runs `f`, and saves when `f` reports a change.
    /// The store writes the whole file: a save without the rebase reverts another
    /// writer's. Returns what `f` returned.
    pub(crate) fn write(&mut self, f: impl FnOnce(&mut Self) -> bool) -> bool {
        *self.settings = self.store.load();
        let changed = f(self);
        if changed {
            self.store.save(self.settings);
        }
        changed
    }
}

/// The text field a screen has open, for a host whose own keyboard types into it
/// (an Apple TV's, where iPhone typing and dictation live).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct EditField {
    pub label: String,
    pub text: String,
    /// Digits only: a PIN, a port, a bitrate.
    pub digits: bool,
    /// A password: `text` is always empty, and the console's tray types it. A host keeps its
    /// own keyboard down for it, or opens one that hides and learns nothing.
    pub secure: bool,
}

/// Whether a text field takes a character after the text it holds.
pub(crate) type Admits = fn(&str, char) -> bool;

/// Which keyboard types into a screen's text field, and what the legend says of it: the device's own
/// ([`Device::system_keyboard`]), beside which the pad only confirms or closes, or the console's. A
/// password always has the console's ([`TextEntry::secret`]).
#[derive(Default)]
pub(crate) struct TextEntry {
    secret: bool,
}

impl TextEntry {
    /// The keyboard of a password field. Steam's keyboard has no password mode, and the tray
    /// types into the screen's one wiping buffer, with no copy in the host's text widget.
    pub(crate) fn secret() -> TextEntry {
        TextEntry { secret: true }
    }

    /// The device's own keyboard types into this field.
    fn system(&self, device: &Device) -> bool {
        device.system_keyboard && !self.secret
    }

    /// The legend while a field is open. Where the device's keyboard types, the pad only
    /// confirms (`done`) or closes; on a Steam Deck the legend also names Steam's chord.
    pub(crate) fn hints(&self, device: &Device, done: &'static str) -> Vec<Hint> {
        use crate::glyphs::HintKey;
        if !self.system(device) {
            return vec![
                Hint::new(HintKey::Confirm, pf_l10n::console::console_entry_type()),
                Hint::new(HintKey::Tertiary, pf_l10n::common::common_delete()),
                Hint::new(HintKey::Back, pf_l10n::common::common_done()),
            ];
        }
        let mut hints = vec![
            Hint::new(HintKey::Confirm, done),
            Hint::new(HintKey::Back, pf_l10n::common::common_done()),
        ];
        if device.platform.facts().steam_keyboard {
            hints.insert(
                0,
                Hint::new(HintKey::Key("STEAM + X"), pf_l10n::client::ring_keyboard()),
            );
        }
        hints
    }
}

/// Session the shell turns into `OverlayAction::Launch` plus the connecting overlay.
#[derive(Clone, Debug)]
pub(crate) struct ConnectIntent {
    pub addr: String,
    pub port: u16,
    pub fp_hex: String,
    /// Library title id; `None` streams the desktop.
    pub launch: Option<String>,
    pub title: String,
    /// One-off preset for this launch; `None` keeps the host's default binding.
    pub preset: Option<String>,
    /// The profile id to play as: the host's remembered pick, or the picker's. `None` names
    /// none.
    pub profile: Option<String>,
    /// Check the box's profiles before the dial (§10.1). `None` dials as it stands.
    pub ask: Option<ProfileAsk>,
    /// The picked profile's row, for the seat check before the dial (§9.2). `None` dials as it
    /// stands.
    pub seat: Option<Seated>,
    /// The player said yes to taking the profile over. Cleared once the host answers.
    pub take_over: bool,
    /// The host is this device's own ([`HostRow::local`]): `launch` starts there, no dial.
    pub local: bool,
    /// The dial goes through the host's invite ([`HostRow::invite_ended`]).
    pub joins: bool,
}

/// A picked profile as the host last listed it, and where to reach the host's management lane.
#[derive(Clone, Debug)]
pub(crate) struct Seated {
    pub row: pf_client_core::profiles::ListedProfile,
    pub mgmt: u16,
}

/// What the profile check before a dial needs: the card's host and its saved pick.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProfileAsk {
    /// [`HostRow::host_key`]: where a pick is saved.
    pub key: String,
    pub name: String,
    pub mgmt: u16,
    /// Remembered or not: only a remembered one skips the picker; any one leads it.
    pub saved: Option<pf_client_core::profiles::ProfilePick>,
}

impl ProfileAsk {
    /// The check of a card whose host answers and has a pin; the rest have no profiles to ask
    /// about.
    pub(crate) fn of(h: &HostRow) -> Option<ProfileAsk> {
        (h.answers() && !h.fp_hex.is_empty()).then(|| ProfileAsk {
            key: h.host_key().to_string(),
            name: h.name.clone(),
            mgmt: h.mgmt_port,
            saved: h.profile.clone(),
        })
    }
}

impl ConnectIntent {
    /// Stream `h`: launch `game` (id, title), else its desk; on this device's own host the
    /// game starts there instead. The takeover names the game, else the host. A pinned card's
    /// preset rides along and adds its name to the title.
    pub(crate) fn to_host(h: &HostRow, game: Option<(&str, &str)>) -> ConnectIntent {
        let subject = game.map_or(h.name.as_str(), |(_, title)| title);
        ConnectIntent {
            addr: h.addr.clone(),
            port: h.port,
            fp_hex: h.fp_hex.clone(),
            launch: game.map(|(id, _)| id.to_string()),
            title: match &h.pin {
                Some(p) => format!("{subject} \u{b7} {}", p.name),
                None => subject.to_string(),
            },
            preset: h.pin.as_ref().map(|p| p.id.clone()),
            profile: h.remembered().map(|p| p.id.clone()),
            ask: ProfileAsk::of(h),
            seat: None,
            take_over: false,
            local: h.local,
            joins: h.invite_ended.is_some(),
        }
    }

    /// The same connect with `preset` in place of the pin's: Connect with….
    pub(crate) fn with_preset(self, preset: Option<String>) -> ConnectIntent {
        ConnectIntent { preset, ..self }
    }
}

pub(crate) enum Nav {
    Push(Box<Screen>),
    /// Pop this screen; popping the root focuses its tab, and the tab's Back asks to exit.
    Pop,
    /// Swap in place, animated as a push. Pop+push would leave the old menu on the
    /// stack, so Back from the editor would describe the host as it was before the edit.
    Replace(Box<Screen>),
}

/// Per-event asks of the shell, applied after dispatch — no re-entrant stack mutation.
#[derive(Default)]
pub(crate) struct Outbox {
    /// What a press by pointer did, as the pad's press would play it. The shell plays it for a
    /// finger; [`ScreenView::menu`] returns its cue instead.
    pub cue: Option<MenuPulse>,
    /// The sound font this input's cue plays in, in place of the one in force.
    pub font: Option<pf_client_core::menu_sound::Font>,
    pub nav: Option<Nav>,
    pub connect: Option<ConnectIntent>,
    /// The password prompt's unlock: `connect` dials with it, past the profile and seat checks.
    pub unlock: Option<punktfunk_core::quic::v2::msg::ProfileUnlock>,
    pub cmds: Vec<ConsoleCmd>,
    pub toast: Option<String>,
    /// Clipboard text. Rides the run loop, not the command bus: SDL owns the clipboard.
    pub copy: Option<String>,
    /// Another device-local effect for the embedder: a home-screen shortcut, a launcher file.
    pub action: Option<OverlayAction>,
    /// Switch to this tab (a pad shortcut).
    pub tab: Option<crate::shell::Tab>,
    /// Browse games: focus the games under the Hosts row.
    pub browse: bool,
    /// Show this host's games on the Games tab.
    pub shelf: Option<HostRow>,
    /// Leave the console: the exit question's yes.
    pub quit: bool,
    /// Everyone on this side moves to this side, and this side closes.
    pub join: Option<pf_client_core::sides::SideId>,
    /// Where focus is to go in this [`Hosted`] screen, before its next input or frame.
    pub focus: Option<Focus>,
}

/// Where a step sends focus that no direction leads to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Focus {
    /// To the node with this id.
    On(String),
    /// To the one of these that shows nearest across from what has focus, as a step between two
    /// lines goes. With none of them on screen, or nothing in focus there, to `or`.
    #[cfg_attr(not(test), allow(dead_code))] // No screen sends it.
    Nearest { of: Vec<String>, or: String },
    /// Nowhere: the step finds nothing that way, and what has focus recoils from it.
    Refused(MenuDir),
}

impl Outbox {
    pub(crate) fn push(&mut self, screen: Screen) {
        self.nav = Some(Nav::Push(Box::new(screen)));
    }

    pub(crate) fn pop(&mut self) {
        self.nav = Some(Nav::Pop);
    }

    pub(crate) fn replace(&mut self, screen: Screen) {
        self.nav = Some(Nav::Replace(Box::new(screen)));
    }

    /// Raise the menu of the host that has focus. The menu owns the verbs.
    pub(crate) fn host_menu(&mut self, menu: card_menu::CardMenu) {
        self.push(Screen::CardMenu(Hosted::of(menu)));
    }
}

/// A saved host's `punktfunk://` link from the store (fingerprint + stable id a
/// screen does not hold). `launch` makes a game's link. `None` if the host has
/// left the store since the menu opened. The row's pin names the record; an unpinned
/// row is the placeholder at its address, never a host pinned there.
pub(crate) fn saved_host_link(
    store: &dyn crate::store::SettingsStore,
    fp_hex: &str,
    addr: &str,
    port: u16,
    preset: Option<&str>,
    launch: Option<&str>,
) -> Option<String> {
    pf_client_core::deeplink::saved_host_link(
        &store.known_hosts(),
        Some(fp_hex),
        addr,
        port,
        preset,
        launch,
    )
}

pub(crate) fn host_link(store: &dyn crate::store::SettingsStore, row: &HostRow) -> Option<String> {
    saved_host_link(
        store,
        &row.fp_hex,
        &row.addr,
        row.port,
        row.pin.as_ref().map(|p| p.id.as_str()),
        None,
    )
}

/// Declares [`Screen`], and has each variant answer as a [`ScreenView`]. A new screen is one line.
macro_rules! screens {
    ($($(#[$note:meta])* $name:ident($screen:ty)),* $(,)?) => {
        pub(crate) enum Screen {
            $($(#[$note])* $name($screen)),*
        }

        #[allow(unused_doc_comments)] // A variant's notes stand on its arm too, for a `cfg`.
        impl Screen {
            pub(crate) fn view(&self) -> &dyn ScreenView {
                match self {
                    $($(#[$note])* Screen::$name(s) => s),*
                }
            }

            pub(crate) fn view_mut(&mut self) -> &mut dyn ScreenView {
                match self {
                    $($(#[$note])* Screen::$name(s) => s),*
                }
            }
        }
    };
}

screens! {
    Home(home::HomeScreen),
    Library(library::LibraryScreen),
    Settings(Hosted<settings::SettingsScreen>),
    AddHost(Hosted<add_host::AddHost>),
    Pair(Hosted<pair::Pair>),
    PinHosts(Hosted<pin_hosts::PinHosts>),
    /// Which preset the host's primary tile connects with.
    BindPreset(Hosted<bind_preset::BindPreset>),
    /// The Controllers tab: attached pads, and the platform's grants and tests.
    Players(Hosted<players::PlayersScreen>),
    /// What the slots of the in-stream ring hold. Raised by the Quick actions settings row.
    RingEditor(Hosted<ring_editor::RingEditorScreen>),
    KeyComboEditor(Hosted<key_combo_editor::KeyComboEditorScreen>),
    /// A host's menu, and its details.
    CardMenu(Hosted<card_menu::CardMenu>),
    /// The network speed test of one host. Raised by a row of the host's page.
    SpeedTest(Hosted<speed_test::SpeedTest>),
    /// A title's page. Raised by X on its cover.
    Title(Hosted<title::TitlePage>),
    /// The Games tab's sections: order and switches.
    Customize(Hosted<library::Customize>),
    /// The Background row's cards. Raised by the Interface section.
    Style(Hosted<style::StyleScreen>),
    /// Every cue by its name, for a developer. Raised by Secondary on About's version row.
    Feel(Hosted<feel::FeelScreen>),
    /// Controller grants and tests. Raised by the Controllers tab's last row.
    Grants(Hosted<grants::Grants>),
    /// A question the app asks through the console ([`prompt::Prompt`]).
    Prompt(Hosted<prompt::Question>),
    /// Sleep, restart or shut down this device, or leave. Raised by Back at the root.
    Power(Hosted<power::PowerMenu>),
    /// The in-stream shortcuts. Raised by the Shortcuts settings row.
    Shortcuts(Hosted<shortcuts::ShortcutsScreen>),
    /// One shortcut: its action, buttons or keys, press or hold. Raised by a Shortcuts row.
    ShortcutRow(Hosted<shortcuts::ShortcutRowScreen>),
    /// Open-source licences. Raised by the About section.
    Licenses(Hosted<licenses::LicensesScreen>),
    /// This app's update on offer. Raised by the About section's Update row and the home tile.
    Update(Hosted<update::UpdateScreen>),
    /// A preset's menu: edit, rename, pin, delete. Raised by its Presets row.
    PresetMenu(Hosted<preset::PresetMenu>),
    /// Where a new preset starts: empty, or a starter. Raised by New preset.
    PresetStarter(Hosted<preset::PresetStarter>),
    /// A preset's name, new or renamed.
    PresetName(Hosted<preset::PresetName>),
    /// A preset's settings over the global ones.
    PresetEdit(Hosted<preset::PresetEdit>),
    /// The live controller test. Raised by a controller's row on the Controllers tab.
    InputTest(Hosted<input_test::InputTestScreen>),
    /// Every controller presses in turn to take the next number. Raised from the same place.
    ChangeOrder(Hosted<change_order::ChangeOrderScreen>),
    /// Who plays on a host. Raised by Switch profile, and by a connect that needs a pick.
    Profiles(Hosted<profiles::ProfilesScreen>),
    /// A locked profile's password. Raised by a connect to one, and by the host's refusal.
    Unlock(Hosted<unlock::Unlock>),
    /// The list screen that [`crate::testbed`] tries a console with.
    #[cfg(test)]
    Names(Hosted<crate::testbed::Names>),
}

/// What a [`Hosted`] screen knows and does. Its `step` is the only code that changes it or asks the
/// shell for something; how it looks is [`crate::view::Drawn`]'s. It names no canvas, no node and
/// no component. The optional methods are [`ScreenView`]'s of the same name.
pub(crate) trait ScreenState: 'static {
    /// What a component of this screen sends when a person acts on it.
    type Msg: 'static;

    /// Takes a message. The pulse of an input is its last message's.
    fn step(&mut self, msg: Self::Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse>;

    fn title(&self) -> String;

    /// A player's tag before the title, where the screen is one controller's.
    fn title_tag(&self, _ctx: &Ctx) -> Option<crate::widgets::Tag> {
        None
    }

    /// The Lucide name of the icon before the title: that of the row or the action that leads here.
    fn title_icon(&self) -> Option<&'static str> {
        None
    }

    /// One line of facts under the title, where the screen has them.
    fn title_line(&self, _ctx: &Ctx) -> Option<String> {
        None
    }

    /// A screen whose title line has another mark than a player's tag or an icon, or a dot, answers
    /// this one.
    fn titled(&self, ctx: &Ctx) -> crate::view::shell::Title {
        use crate::view::kit::Mark;
        let icon = || self.title_icon().and_then(crate::icons::by_name);
        crate::view::shell::Title {
            mark: (self.title_tag(ctx).map(Mark::Player)).or_else(|| icon().map(Mark::Icon)),
            name: self.title(),
            state: Vec::from_iter(self.title_line(ctx)),
            online: None,
        }
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint>;

    fn names_every_key(&self) -> bool {
        false
    }

    fn foot(&self, _ctx: &Ctx) -> Option<Cow<'static, str>> {
        None
    }

    /// `None` where the label of the node that has focus says it.
    fn announcement(&self, _ctx: &Ctx) -> Option<String> {
        None
    }
}

/// An input that is no menu event, no mouse and no tap.
#[derive(Clone, Copy)]
pub(crate) enum Raw<'a> {
    /// A finger held still or dragged: [`PointerKind::LongPress`](crate::pointer::PointerKind),
    /// `PanStart`, `Pan` and `Fling`.
    Finger(Pointer),
    /// Committed text for the open field.
    Text(&'a str),
    /// A key of a keyboard while a field is open.
    Key(crate::input::Key),
    /// An input method's text in progress, in place of the last. Empty ends it.
    Preedit(&'a str),
}

/// A [`Hosted`] screen as the shell has it, whatever its state is. The shell reaches the top one
/// through [`Screen::view`] and [`Screen::view_mut`].
pub(crate) trait ScreenView {
    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse>;

    /// Mouse/touch in device pixels. `true` if the point landed on this screen's
    /// furniture, even when the press is a no-op — a stray tap must not fall through.
    /// `false` only for the empty backdrop.
    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool;

    /// An input beside [`Self::menu`] and [`Self::pointer`]. `false` leaves it to the shell: a hold
    /// is the pad's Secondary then, a drag scrolls by ticks, a key steps the drawn keyboard.
    fn raw(&mut self, input: Raw, ctx: &mut Ctx, fx: &mut Outbox) -> bool;

    /// OK went down on a remote: what has focus dips now, before the release acts on it.
    fn press(&mut self);

    /// The console's data moved on. A screen that goes by one of its hosts finds that again, before
    /// the shell asks for it.
    fn catch_up(&mut self, ctx: &mut Ctx, fx: &mut Outbox);

    fn hints(&self, ctx: &Ctx) -> Vec<Hint>;

    /// The legend keeps OK, the directions and Back, which elsewhere the focus plate and the
    /// pad say alone: on a screen with no plate to say them, or whose rows step sideways.
    fn names_every_key(&self) -> bool;

    #[cfg(test)]
    fn title(&self) -> String;

    /// What stands in the place of the tabs while this screen is one that was pushed.
    fn titled(&self, ctx: &Ctx) -> crate::view::shell::Title;

    /// One explainer line under the list, painted on the shell's bottom tray.
    fn foot(&self, ctx: &Ctx) -> Option<Cow<'static, str>>;

    /// What a screen reader should speak for whatever this screen has focused. `None` where a screen
    /// does not answer: silence beats naming the wrong row.
    fn announcement(&self, ctx: &Ctx) -> Option<String>;

    /// From here on the screen is drawn in a scope of `tree`, the console's.
    fn join(&mut self, tree: &crate::view::SharedTree);

    /// That scope.
    fn scope(&self) -> crate::render::ScopeKey;

    /// The first part of a frame, `dt` seconds after the last one: the screen is laid out in `rect`,
    /// at scale `k`, and what moves in it goes on. The console's tree then paints it.
    fn lay(&mut self, rect: Rect, k: f64, dt: f64, fonts: &Fonts, ctx: &mut Ctx);

    /// How far the shell's trays are to reach in over the screen, px ([`crate::render::Tree::trays`]).
    fn trays(&self) -> (f32, f32);

    /// The last part, once it is painted.
    fn rested(&mut self, ctx: &mut Ctx);

    /// What this screen asked for while it drew, for the shell to take once the frame is drawn.
    fn asked(&mut self) -> &mut Outbox;

    /// Another frame would differ from the last though nobody acts.
    fn moves(&self) -> bool;

    /// A sheet or a menu is up over this page, so a step past its first row stays in it.
    fn has_sheet(&self) -> bool;

    /// The text field open on this screen, as a host's own keyboard sees it.
    fn edit_field(&self) -> Option<EditField>;

    /// A text field is open — the run loop keeps SDL text input started.
    fn editing(&self) -> bool {
        self.edit_field().is_some()
    }
}

/// A screen with a host's titles, for what the shell asks of either: where a launch leaves from, and
/// what its card shows.
pub(crate) trait Titles {
    /// The address, the management port and the fingerprint of their host.
    fn host(&self) -> Option<(&str, u16, &str)>;

    /// The pictures of title `id` that are here.
    fn pictures(&self, id: &str) -> title::Pictures;

    /// Keeps its cover, wherever its tile is.
    fn keep_cover(&mut self, id: &str);

    /// Warm-up only: shows `art` for the titles.
    fn warm(&mut self, art: &Image);
}

impl Titles for library::Library {
    fn host(&self) -> Option<(&str, u16, &str)> {
        Some((self.host_addr(), self.host_mgmt_port(), self.host_fp_hex()))
    }

    fn pictures(&self, id: &str) -> title::Pictures {
        self.pictures(id)
    }

    fn keep_cover(&mut self, id: &str) {
        self.keep_cover(id);
    }

    fn warm(&mut self, art: &Image) {
        self.warm(art);
    }
}

impl Screen {
    /// The titles a launch leaves from: those of the Games page, or Home's while they show.
    pub(crate) fn shelf(&self) -> Option<&dyn Titles> {
        match self {
            Screen::Library(l) => Some(&**l),
            Screen::Home(h) => h.shelf().map(|h| h as &dyn Titles),
            Screen::Title(t) => Some(&**t),
            _ => None,
        }
    }

    /// The titles this screen holds, for what the shell does to their covers.
    pub(crate) fn games_mut(&mut self) -> Option<&mut dyn Titles> {
        match self {
            Screen::Library(l) => Some(l.state_mut()),
            Screen::Home(h) => Some(h.state_mut()),
            Screen::Title(t) => Some(t.state_mut()),
            _ => None,
        }
    }

    /// The options of a title are up over this page, so the bar takes no step from it.
    pub(crate) fn has_menu(&self) -> bool {
        match self {
            Screen::Home(home) => home.menu.is_up(),
            Screen::Library(games) => games.menu.is_up(),
            Screen::Title(title) => title.menu.is_up(),
            _ => false,
        }
    }

    /// A title's picture lies behind the page, so the bar and the legend over it are dark glass.
    pub(crate) fn on_picture(&self) -> bool {
        match self {
            Screen::Home(home) => home.on_picture(),
            Screen::Title(title) => title.on_picture(),
            _ => false,
        }
    }

    /// [`ScreenView::raw`], but a finger never moves what is under an open field: it scrolls by
    /// ticks over the keyboard tray.
    pub(crate) fn raw(&mut self, input: Raw, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let under = matches!(input, Raw::Finger(_)) && self.view().editing();
        !under && self.view_mut().raw(input, ctx, fx)
    }

    /// Focus arrives from the shell's tabs above: a screen with its own strip lands there,
    /// the next thing down.
    pub(crate) fn enter_from_top(&mut self) {
        if let Screen::Settings(s) = self {
            s.state_mut().enter_from_top();
        }
    }

    /// What the shell writes at the screen's foot, over its tray.
    pub(crate) fn foot(&self, ctx: &Ctx) -> Option<Foot> {
        self.view().foot(ctx).map(|words| Foot {
            high: crate::widgets::FOOT_DETAIL_H,
            words: words.into_owned(),
        })
    }

    /// How far past the shell's bands at the top and at the foot its trays reach in, px, beside what
    /// it writes there itself.
    pub(crate) fn trays(&self) -> (f32, f32) {
        self.view().trays()
    }

    pub(crate) fn background(&self) -> Bg {
        match self {
            Screen::Home(_)
            | Screen::Library(_)
            | Screen::Players(_)
            | Screen::Title(_)
            | Screen::ChangeOrder(_) => Bg::Aurora,
            _ => Bg::Form,
        }
    }

    /// It is a sheet over the page that it was opened from, which stays drawn under it and takes no input.
    pub(crate) fn is_sheet(&self) -> bool {
        matches!(
            self,
            Screen::Prompt(_) | Screen::Power(_) | Screen::PresetMenu(_) | Screen::PresetStarter(_)
        )
    }

    /// The bar stays drawn over this page as over the tab under it, in place of a title, and is held:
    /// no focus goes into it, and L1 and R1 do nothing.
    pub(crate) fn keeps_bar(&self) -> bool {
        matches!(self, Screen::ChangeOrder(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyphs::HintKey;
    use crate::platform::Platform;

    /// A field's legend names Steam's chord on a Steam Deck only: an Apple TV's own
    /// keyboard is not Steam's, and the tray's legend types and deletes.
    #[test]
    fn only_a_steam_deck_names_the_steam_chord() {
        let keys = |system_keyboard, platform| {
            let device = Device {
                system_keyboard,
                platform,
                ..Device::test()
            };
            let hints = TextEntry::default().hints(&device, "Done");
            hints.into_iter().map(|h| h.key).collect::<Vec<_>>()
        };
        let steam = HintKey::Key("STEAM + X");
        assert!(keys(true, Platform::Desktop).contains(&steam));
        assert!(keys(true, Platform::Apple) == [HintKey::Confirm, HintKey::Back]);
        assert!(!keys(false, Platform::Desktop).contains(&steam));
        assert!(keys(false, Platform::Apple).contains(&HintKey::Tertiary));
    }

    /// The one Apple platform quits on a Mac and nowhere else it runs: an iPhone or iPad
    /// (it has a screen), an Apple TV and a Vision Pro close from the system, not the app.
    #[test]
    fn only_a_mac_among_the_apple_devices_can_quit() {
        let apple = Device {
            platform: Platform::Apple,
            ..Device::test()
        };
        let handheld = Some(crate::shell::DeviceScreen {
            full: (2868, 1320),
            safe: (2868, 1320),
        });
        assert!(apple.can_quit(), "Mac");
        for (name, device) in [
            (
                "iOS",
                Device {
                    screen: handheld,
                    ..apple.clone()
                },
            ),
            (
                "tvOS",
                Device {
                    tv: true,
                    ..apple.clone()
                },
            ),
            (
                "visionOS",
                Device {
                    spatial: true,
                    ..apple.clone()
                },
            ),
        ] {
            assert!(!device.can_quit(), "{name}");
        }
        assert!(Device::test().can_quit(), "desktop");
    }
}
