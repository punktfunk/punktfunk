//! Which platform the shell fronts. Screens are the same everywhere; which
//! settings rows mean something is not.
//! Ask this enum so the row tables stay one union and no screen carries a `cfg`.
//! What follows from the platform alone is one [`PlatformFacts`] literal per variant.
//! See `design/android-skia-console-port.md`.

use crate::glyphs::GlyphStyle;
use crate::screens::players::Text;
use crate::screens::settings::rows::{
    device_keys, webos_keys, CODECS, CODECS_KODI, CODECS_PS5, CODECS_TIZEN, CODECS_WEBOS,
    CUSTOM_MAX_MBPS, PAD_TYPES, PAD_TYPES_KEPT,
};
use pf_client_core::overlay_actions::RingPlatform;
use pf_client_core::settings::Label;
use pf_client_core::shortcuts::Client;
use pf_client_core::trust::{HudCorner, Settings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    /// Vulkan session binary (Linux/Windows, Steam Deck included).
    Desktop,
    /// Android client's GL host.
    Android,
    /// LG webOS TV client's GL host (`design/webos-skia-console-port.md`). A TV remote and a
    /// pad, no touch and no window manager — so it shares Android's glyph legend but none of
    /// its phone-sensor rows.
    WebOS,
    /// The browser client (`design/web-client.md`). Keyboard, mouse and pad like the desktop,
    /// so it takes the desktop's glyphs and ring. The page binds core's [`Client::Web`]
    /// shortcuts, key chords included.
    Web,
    /// The Apple clients' Metal host: iPhone, iPad, Mac and Apple TV behind one shell. Touch and
    /// pads like Android, but the OS answers for motion and text, so those rows are not the shell's
    /// to offer.
    Apple,
    /// The browser client packaged as a Samsung TV app (`design/tizen-client-implementation-plan.md`).
    /// The same page and the same rows as [`Platform::Web`], but held by a remote, so it takes
    /// the TV glyph legend — and Samsung requires Back at the root to exit, so it can quit.
    Tizen,
    /// The PS5 homebrew title (`punktfunk/client-ps5`): DualSense only, no touch, no window,
    /// the console's one 4K output. PlayStation glyphs, PyroWave decodes, and the title quits.
    Ps5,
    /// The Switch homebrew title (`punktfunk/client-switch`): up to four pads, no touch, no window.
    /// Its shortcuts name the buttons in the Nintendo legend; otherwise it offers the PS5's rows.
    Switch,
    /// The Kodi add-on on a CoreELEC box (`clients/kodi`): a TV remote, pads and a keyboard, no
    /// touch, no window. The console draws on the CPU, over the box's hardware video plane.
    Kodi,
}

impl Platform {
    /// Every variant. A platform absent from a universal row list offers no settings
    /// row at all, which is a blank screen rather than a missing control — walk this
    /// instead of retyping the set.
    pub const ALL: [Platform; 9] = [
        Platform::Desktop,
        Platform::Android,
        Platform::WebOS,
        Platform::Web,
        Platform::Apple,
        Platform::Tizen,
        Platform::Ps5,
        Platform::Switch,
        Platform::Kodi,
    ];

    /// Whether the app may close itself. A Mac is Apple and quits, which only the device
    /// knows: ask [`crate::screens::Device::can_quit`].
    pub fn can_quit(self) -> bool {
        self.facts().can_quit
    }

    /// How many sides of the screen this device offers: the platform's most, and no more than
    /// `playable`, the streams the device can play at once. Never fewer than one.
    pub fn sides(self, playable: usize) -> usize {
        self.facts().sides.min(playable).max(1)
    }

    /// Every answer that follows from the platform alone.
    pub(crate) const fn facts(self) -> &'static PlatformFacts {
        match self {
            Platform::Desktop => &DESKTOP,
            Platform::Android => &ANDROID,
            Platform::WebOS => &WEBOS,
            Platform::Web => &WEB,
            Platform::Apple => &APPLE,
            Platform::Tizen => &TIZEN,
            Platform::Ps5 => &PS5,
            Platform::Switch => &SWITCH,
            Platform::Kodi => &KODI,
        }
    }
}

/// A yes or no that one flag of the device decides: `off` where the flag is clear, `on`
/// where it is set. Each field names its flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ByFlag {
    pub off: bool,
    pub on: bool,
}

impl ByFlag {
    const fn both(answer: bool) -> ByFlag {
        ByFlag {
            off: answer,
            on: answer,
        }
    }

    pub(crate) const fn given(self, flag: bool) -> bool {
        if flag {
            self.on
        } else {
            self.off
        }
    }
}

/// What a platform offers. A capability a host must report is a field of
/// [`crate::screens::Device`] instead.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlatformFacts {
    /// Whose settings row lists this platform reads: its own, or those of the platform whose
    /// page or title it runs.
    pub rows_like: Platform,
    /// The app may close itself.
    pub can_quit: bool,
    /// The key device the legend draws when no pad drives.
    pub keys: GlyphStyle,
    /// The shortcuts' bindings family.
    pub client: Client,
    /// The ring's default and its catalogue's notes.
    pub ring: RingPlatform,
    /// The ring editor's preview: the stream sits in a desktop window (Fullscreen, Minimize).
    pub windowed: bool,
    /// The ring editor's preview: the client captures the mouse and keyboard.
    pub captures_pointer: bool,
    /// A window the stream can follow (Match window), by [`crate::screens::Device::tv`].
    pub has_window: ByFlag,
    /// A Native (safe area) resolution that clears the cutout.
    pub safe_area: bool,
    /// The highest fixed bitrate, in kbps.
    pub bitrate_ceiling_kbps: u32,
    /// The codecs this platform decodes.
    pub codecs: &'static [(&'static str, Label)],
    /// The pad types this platform can ask a host for.
    pub pad_types: &'static [(&'static str, Label)],
    /// The corner the stats overlay sits in until the player picks one.
    pub stats_corner: HudCorner,
    /// The `extra` key the reduced interface is stored under.
    pub reduce_ui_key: &'static str,
    /// The reduced interface's default, by [`crate::screens::Device::fallback_ui`].
    pub reduce_ui: ByFlag,
    /// The reduced interface draws the backdrop smaller and leaves the surface alone.
    pub reduce_ui_backdrop_only: bool,
    /// The CPU draws the interface. The field's shader costs it several frames, so the field
    /// is rendered once per look and stands still.
    pub cpu_drawn: bool,
    /// The interface the console falls back to is a cursor shell, not a touch home.
    pub cursor_shell: bool,
    /// Its players have a keyboard at hand, so a settings hint may name a key chord.
    pub keyboard_at_hand: bool,
    /// The console's own keyboard types into a stream, unless the device's has to for its language.
    /// The player's keyboard row stands on it, and Quick actions edits that.
    pub keyboard_row: bool,
    /// What a fresh install stores other than the shared defaults.
    pub fresh: fn(&mut Settings),
    /// A system keyboard here is Steam's, raised by `STEAM + X`.
    pub steam_keyboard: bool,
    /// A Back button to press, by [`crate::screens::Device::tv`].
    pub back_button: ByFlag,
    /// The host sends a pad's readings for the input test.
    pub pad_test: bool,
    /// The host holds a pad's handle and can pulse its motor.
    pub pad_rumble: bool,
    /// The console hears a pad's ⧉ and its triggers
    /// ([`View`](pf_client_core::menu_nav::MenuEvent::View) and the two page events). A legend
    /// names neither where it does not.
    pub pad_view: bool,
    pub pad_triggers: bool,
    /// USB and Bluetooth controllers need a grant the console can ask for: the Controllers tab
    /// ends in "Not showing?", which lists them.
    pub pad_grants: bool,
    /// A title's link goes to the home screen or a launcher file, by
    /// [`crate::screens::Device::tv`].
    pub launcher_files: ByFlag,
    /// A session shares the clipboard, by [`crate::screens::Device::tv`].
    pub clipboard: ByFlag,
    /// A host card can keep its address.
    pub keep_address: bool,
    /// The card menu runs the whole network check, not the speed test alone.
    pub network_check: bool,
    /// A host card offers Use as controller: the shell can run a pad session. By
    /// [`crate::screens::Device::tv`].
    pub pad_session: ByFlag,
    /// The host keeps player numbers by the player rules, and a controller can rest without
    /// one. Elsewhere every forwarded controller is numbered in list order.
    pub player_rules: bool,
    /// Where a controller is paired when the console does not pair it, as the Add card says it.
    pub pair_where: Text,
    /// OK on the Add card also opens the system's Bluetooth settings, where the console does not
    /// pair.
    pub pair_opens_settings: bool,
    /// The most sides of the screen this platform offers. One is a device that plays one stream
    /// at a time, and the map says so; a platform whose host has no sides yet offers one too.
    pub sides: usize,
}

/// The console is built for the device it runs on, so a Mac's build is what tells it from
/// an iPad.
const MAC: bool = cfg!(target_os = "macos");

/// A session off a TV shares the clipboard; on a TV, only Android TV's does.
const CLIPBOARD_OFF_TV: ByFlag = ByFlag {
    off: true,
    on: false,
};

/// An Apple TV's remote and a controller's B both leave the app's connected screen, so a TV
/// offers no pad session.
const PAD_SESSION_OFF_TV: ByFlag = ByFlag {
    off: true,
    on: false,
};

const DESKTOP: PlatformFacts = PlatformFacts {
    rows_like: Platform::Desktop,
    can_quit: true,
    keys: GlyphStyle::Keyboard,
    client: Client::Desktop,
    ring: RingPlatform::Desktop,
    windowed: true,
    captures_pointer: true,
    has_window: ByFlag::both(true),
    safe_area: false,
    bitrate_ceiling_kbps: CUSTOM_MAX_MBPS * 1_000,
    codecs: &CODECS,
    pad_types: &PAD_TYPES,
    stats_corner: HudCorner::TopLeft,
    reduce_ui_key: device_keys::REDUCE_UI_RES,
    reduce_ui: ByFlag::both(false),
    reduce_ui_backdrop_only: false,
    cpu_drawn: false,
    cursor_shell: false,
    keyboard_at_hand: true,
    keyboard_row: false,
    fresh: |_| {},
    // The one desktop session whose own keyboard types is a Steam Deck's.
    steam_keyboard: true,
    back_button: ByFlag::both(true),
    pad_test: true,
    pad_rumble: false,
    pad_view: true,
    pad_triggers: true,
    pad_grants: false,
    launcher_files: ByFlag::both(false),
    clipboard: CLIPBOARD_OFF_TV,
    keep_address: true,
    network_check: true,
    pad_session: ByFlag::both(true),
    player_rules: true,
    pair_where: pf_l10n::console::console_pad_add_where_settings,
    pair_opens_settings: false,
    sides: 4,
};

const ANDROID: PlatformFacts = PlatformFacts {
    rows_like: Platform::Android,
    can_quit: true,
    keys: GlyphStyle::Remote,
    client: Client::Android,
    // Glass: a phone's screen.
    ring: RingPlatform::Touch,
    windowed: false,
    captures_pointer: false,
    has_window: ByFlag::both(false),
    safe_area: true,
    bitrate_ceiling_kbps: CUSTOM_MAX_MBPS * 1_000,
    codecs: &CODECS,
    pad_types: &PAD_TYPES,
    stats_corner: HudCorner::TopLeft,
    reduce_ui_key: device_keys::REDUCE_UI_RES,
    // A host without the touch fallback is a box plugged into a panel far faster than its GPU.
    reduce_ui: ByFlag {
        off: true,
        on: false,
    },
    reduce_ui_backdrop_only: false,
    cpu_drawn: false,
    cursor_shell: false,
    keyboard_at_hand: false,
    keyboard_row: false,
    fresh: |s| s.mouse_mode = "desktop".into(),
    steam_keyboard: false,
    back_button: ByFlag::both(true),
    pad_test: true,
    pad_rumble: true,
    pad_view: true,
    pad_triggers: true,
    pad_grants: true,
    launcher_files: ByFlag {
        off: true,
        on: false,
    },
    // Android TV's sessions share one too.
    clipboard: ByFlag::both(true),
    keep_address: true,
    network_check: false,
    pad_session: ByFlag::both(true),
    player_rules: true,
    pair_where: pf_l10n::console::console_pad_add_where_settings,
    pair_opens_settings: true,
    sides: 1,
};

const WEBOS: PlatformFacts = PlatformFacts {
    rows_like: Platform::WebOS,
    can_quit: true,
    keys: GlyphStyle::Remote,
    client: Client::WebOS,
    // A pad or the remote's D-pad drives the ring. The Magic Remote is a pointer, but it never
    // makes the ring a touch surface.
    ring: RingPlatform::Desktop,
    windowed: false,
    captures_pointer: false,
    has_window: ByFlag::both(false),
    safe_area: false,
    // The client tells the player when a fixed rate is more than the set decodes.
    bitrate_ceiling_kbps: 400_000,
    codecs: CODECS_WEBOS,
    pad_types: &PAD_TYPES_KEPT,
    stats_corner: HudCorner::TopRight,
    reduce_ui_key: webos_keys::REDUCE_UI_RES,
    // A TV set always is the weak GPU behind a large panel.
    reduce_ui: ByFlag::both(true),
    // The compositor already hands a 1080p buffer.
    reduce_ui_backdrop_only: true,
    cpu_drawn: false,
    cursor_shell: true,
    keyboard_at_hand: false,
    keyboard_row: false,
    fresh: |_| {},
    steam_keyboard: false,
    back_button: ByFlag::both(true),
    pad_test: true,
    pad_rumble: false,
    pad_view: true,
    pad_triggers: true,
    pad_grants: false,
    launcher_files: ByFlag::both(false),
    clipboard: CLIPBOARD_OFF_TV,
    keep_address: false,
    network_check: false,
    pad_session: ByFlag::both(false),
    player_rules: false,
    pair_where: pf_l10n::console::console_pad_add_where_settings,
    pair_opens_settings: false,
    sides: 1,
};

const WEB: PlatformFacts = PlatformFacts {
    rows_like: Platform::Web,
    can_quit: false,
    keys: GlyphStyle::Keyboard,
    client: Client::Web,
    ring: RingPlatform::Desktop,
    windowed: false,
    captures_pointer: false,
    has_window: ByFlag::both(true),
    safe_area: false,
    bitrate_ceiling_kbps: CUSTOM_MAX_MBPS * 1_000,
    codecs: &CODECS,
    pad_types: &PAD_TYPES,
    stats_corner: HudCorner::TopRight,
    reduce_ui_key: device_keys::REDUCE_UI_RES,
    reduce_ui: ByFlag::both(false),
    reduce_ui_backdrop_only: false,
    cpu_drawn: false,
    cursor_shell: false,
    keyboard_at_hand: true,
    keyboard_row: false,
    fresh: |_| {},
    steam_keyboard: false,
    back_button: ByFlag::both(true),
    // The page has its own recorder, so its console never gets a pad's readings.
    pad_test: false,
    pad_rumble: false,
    pad_view: true,
    pad_triggers: true,
    pad_grants: false,
    launcher_files: ByFlag::both(false),
    clipboard: CLIPBOARD_OFF_TV,
    keep_address: false,
    network_check: false,
    pad_session: ByFlag::both(false),
    player_rules: false,
    pair_where: pf_l10n::console::console_pad_add_where_settings,
    pair_opens_settings: false,
    sides: 1,
};

const APPLE: PlatformFacts = PlatformFacts {
    rows_like: Platform::Apple,
    can_quit: false,
    // This shell's key device is the Siri Remote.
    keys: GlyphStyle::Remote,
    client: if MAC { Client::Mac } else { Client::Apple },
    // Glass either way: a phone or iPad's screen, and the Siri Remote's trackpad.
    ring: RingPlatform::Touch,
    windowed: false,
    captures_pointer: false,
    // Every Apple device but the TV.
    has_window: ByFlag {
        off: true,
        on: false,
    },
    safe_area: false,
    bitrate_ceiling_kbps: CUSTOM_MAX_MBPS * 1_000,
    codecs: &CODECS,
    pad_types: &PAD_TYPES,
    stats_corner: HudCorner::TopRight,
    reduce_ui_key: device_keys::REDUCE_UI_RES,
    reduce_ui: ByFlag::both(false),
    reduce_ui_backdrop_only: false,
    cpu_drawn: false,
    cursor_shell: false,
    keyboard_at_hand: MAC,
    keyboard_row: false,
    fresh: |s| s.vsync = false,
    steam_keyboard: false,
    // Only a TV has the Siri Remote: a Vision Pro, a phone or a Mac with no pad has nothing
    // to press for Back.
    back_button: ByFlag {
        off: false,
        on: true,
    },
    pad_test: true,
    pad_rumble: true,
    pad_view: true,
    pad_triggers: true,
    pad_grants: false,
    launcher_files: ByFlag::both(false),
    clipboard: CLIPBOARD_OFF_TV,
    keep_address: true,
    network_check: false,
    pad_session: PAD_SESSION_OFF_TV,
    player_rules: true,
    pair_where: pf_l10n::console::console_pad_add_where_settings,
    pair_opens_settings: false,
    sides: 1,
};

const TIZEN: PlatformFacts = PlatformFacts {
    // The browser's page, so the browser's rows.
    rows_like: Platform::Web,
    // Back at the root is how a Samsung app exits.
    can_quit: true,
    keys: GlyphStyle::Remote,
    client: Client::Tizen,
    ring: RingPlatform::Desktop,
    windowed: false,
    captures_pointer: false,
    has_window: ByFlag::both(true),
    safe_area: false,
    bitrate_ceiling_kbps: CUSTOM_MAX_MBPS * 1_000,
    codecs: CODECS_TIZEN,
    pad_types: &PAD_TYPES,
    stats_corner: HudCorner::TopRight,
    reduce_ui_key: device_keys::REDUCE_UI_RES,
    // A TV set always is the weak GPU behind a large panel.
    reduce_ui: ByFlag::both(true),
    reduce_ui_backdrop_only: false,
    cpu_drawn: false,
    cursor_shell: false,
    keyboard_at_hand: false,
    keyboard_row: false,
    fresh: |_| {},
    steam_keyboard: false,
    back_button: ByFlag::both(true),
    // The page has its own recorder, so its console never gets a pad's readings.
    pad_test: false,
    pad_rumble: false,
    pad_view: true,
    pad_triggers: true,
    pad_grants: false,
    launcher_files: ByFlag::both(false),
    clipboard: CLIPBOARD_OFF_TV,
    keep_address: false,
    network_check: false,
    pad_session: ByFlag::both(false),
    player_rules: false,
    pair_where: pf_l10n::console::console_pad_add_where_settings,
    pair_opens_settings: false,
    sides: 1,
};

const PS5: PlatformFacts = PlatformFacts {
    rows_like: Platform::Ps5,
    can_quit: true,
    keys: GlyphStyle::Remote,
    client: Client::Ps5,
    ring: RingPlatform::Desktop,
    windowed: false,
    captures_pointer: false,
    has_window: ByFlag::both(false),
    safe_area: false,
    bitrate_ceiling_kbps: CUSTOM_MAX_MBPS * 1_000,
    codecs: &CODECS_PS5,
    pad_types: &PAD_TYPES_KEPT,
    stats_corner: HudCorner::TopLeft,
    reduce_ui_key: device_keys::REDUCE_UI_RES,
    reduce_ui: ByFlag::both(false),
    reduce_ui_backdrop_only: false,
    cpu_drawn: false,
    cursor_shell: false,
    keyboard_at_hand: false,
    keyboard_row: true,
    fresh: |_| {},
    steam_keyboard: false,
    back_button: ByFlag::both(true),
    pad_test: true,
    pad_rumble: false,
    // The console keeps Create for itself.
    pad_view: false,
    pad_triggers: true,
    pad_grants: false,
    launcher_files: ByFlag::both(false),
    clipboard: CLIPBOARD_OFF_TV,
    keep_address: false,
    network_check: false,
    pad_session: ByFlag::both(false),
    player_rules: false,
    pair_where: pf_l10n::console::console_pad_add_where_controllers,
    pair_opens_settings: false,
    sides: 1,
};

const SWITCH: PlatformFacts = PlatformFacts {
    // A console title like the PS5's, reading the same settings.
    rows_like: Platform::Ps5,
    can_quit: true,
    keys: GlyphStyle::Remote,
    client: Client::Switch,
    ring: RingPlatform::Desktop,
    windowed: false,
    captures_pointer: false,
    has_window: ByFlag::both(false),
    safe_area: false,
    bitrate_ceiling_kbps: CUSTOM_MAX_MBPS * 1_000,
    codecs: &CODECS_PS5,
    pad_types: &PAD_TYPES_KEPT,
    stats_corner: HudCorner::TopLeft,
    reduce_ui_key: device_keys::REDUCE_UI_RES,
    reduce_ui: ByFlag::both(false),
    reduce_ui_backdrop_only: false,
    cpu_drawn: false,
    cursor_shell: false,
    keyboard_at_hand: false,
    keyboard_row: true,
    fresh: |_| {},
    steam_keyboard: false,
    back_button: ByFlag::both(true),
    pad_test: true,
    pad_rumble: false,
    pad_view: true,
    pad_triggers: true,
    pad_grants: false,
    launcher_files: ByFlag::both(false),
    clipboard: CLIPBOARD_OFF_TV,
    keep_address: false,
    network_check: false,
    pad_session: ByFlag::both(false),
    player_rules: false,
    pair_where: pf_l10n::console::console_pad_add_where_controllers,
    pair_opens_settings: false,
    sides: 1,
};

const KODI: PlatformFacts = PlatformFacts {
    // It runs the consoles' shared program, which reads the same settings.
    rows_like: Platform::Ps5,
    can_quit: true,
    keys: GlyphStyle::Remote,
    client: Client::Kodi,
    ring: RingPlatform::Desktop,
    windowed: false,
    captures_pointer: false,
    has_window: ByFlag::both(false),
    safe_area: false,
    bitrate_ceiling_kbps: CUSTOM_MAX_MBPS * 1_000,
    codecs: CODECS_KODI,
    pad_types: &PAD_TYPES_KEPT,
    stats_corner: HudCorner::TopLeft,
    reduce_ui_key: device_keys::REDUCE_UI_RES,
    reduce_ui: ByFlag::both(true),
    reduce_ui_backdrop_only: false,
    cpu_drawn: true,
    cursor_shell: false,
    keyboard_at_hand: false,
    keyboard_row: true,
    fresh: |_| {},
    steam_keyboard: false,
    back_button: ByFlag::both(true),
    pad_test: true,
    pad_rumble: false,
    pad_view: true,
    pad_triggers: true,
    pad_grants: false,
    launcher_files: ByFlag::both(false),
    clipboard: CLIPBOARD_OFF_TV,
    keep_address: false,
    network_check: false,
    pad_session: ByFlag::both(false),
    player_rules: false,
    pair_where: pf_l10n::console::console_pad_add_where_settings,
    pair_opens_settings: false,
    sides: 1,
};
