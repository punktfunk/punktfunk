//! Every setting row the dialog shows, as data: the key it stores, its label and caption, its
//! page, whether it waits behind Show advanced, and which layer it edits. Rows take their text
//! from here, and the catalog test holds this table to `clients/shared/settings-catalog.json`.

use super::shortcuts::{chord, chords};
use super::tables::{
    resolution_caption, MOUSE_MODE_CAPTIONS, PRESENT_PRIORITY_CAPTIONS, SCREENS_CAPTIONS,
    TOUCH_MODE_CAPTIONS, VIDEO_FIT_CAPTIONS,
};
use pf_client_core::overlay_actions::SlotId;
use pf_client_core::shortcuts::{Action, Device};
use pf_l10n::{client, desktop};
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Display,
    Input,
    Audio,
    Controllers,
}

impl Page {
    /// The category the settings catalogue files the page under, and the page's name in the
    /// dialog. Not for display: see [`Page::title`].
    pub fn id(self) -> &'static str {
        match self {
            Page::General => "general",
            Page::Display => "display",
            Page::Input => "input",
            Page::Audio => "audio",
            Page::Controllers => "controllers",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Page::General => client::prefs_category_general(),
            Page::Display => client::prefs_category_display(),
            Page::Input => client::prefs_category_input(),
            Page::Audio => client::prefs_category_audio(),
            Page::Controllers => client::prefs_category_controllers(),
        }
    }
}

/// Which layer a row edits, and so in which scope it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// A stream setting: the defaults, or in preset scope that preset's override.
    Stream,
    /// This device's. Shown in the defaults scope only.
    Device,
    /// This device's, shown in both scopes: it changes the dialog, not a stream.
    Dialog,
    /// A stream setting with no defaults-scope row of its own: the fullscreen switch's is a
    /// device variant, and Host screen's default is the host card.
    PresetOnly,
}

impl Layer {
    /// Whether a preset can override the row.
    pub fn presetable(self) -> bool {
        matches!(self, Layer::Stream | Layer::PresetOnly)
    }

    /// Whether the row shows in this scope.
    pub fn shown(self, preset_scope: bool) -> bool {
        match self {
            Layer::Stream | Layer::Dialog => true,
            Layer::Device => !preset_scope,
            Layer::PresetOnly => preset_scope,
        }
    }
}

#[derive(Debug)]
pub struct Spec {
    /// The catalog key, and the name a preset pins it under.
    pub key: &'static str,
    title: fn() -> &'static str,
    caption: fn() -> Cow<'static, str>,
    pub page: Page,
    pub advanced: bool,
    pub layer: Layer,
}

impl Spec {
    pub fn title(&self) -> &'static str {
        (self.title)()
    }

    pub fn caption(&self) -> Cow<'static, str> {
        (self.caption)()
    }
}

/// `base`, then `sentence` naming the key bound to `slot` in the dialog's scope, when one is.
fn and_keys(base: &str, slot: SlotId, sentence: fn(&str) -> String) -> String {
    match chord(Action::Slot(slot), Device::Keyboard) {
        Some(keys) => format!("{base} {}", sentence(&keys)),
        None => base.into(),
    }
}

/// A row's title and caption are read each time the row is built, so a message such as
/// `client::player_stats_scale_pct()` reads in the language `pf_l10n` settled on. A caption
/// may be a message or a few joined, so it is a `Cow`.
macro_rules! specs {
    ($($name:ident: $key:literal, $title:expr, $caption:expr, $page:ident, $advanced:literal, $layer:ident;)*) => {
        $(pub const $name: Spec = Spec {
            key: $key,
            title: || $title,
            caption: || Cow::from($caption),
            page: Page::$page,
            advanced: $advanced,
            layer: Layer::$layer,
        };)*
        #[cfg(test)]
        pub const SPECS: &[Spec] = &[$($name),*];
    };
}

specs! {
    FULLSCREEN: "fullscreen", client::player_fullscreen(),
        and_keys(desktop::desktop_fullscreen_hint(), SlotId::Fullscreen,
            |k| desktop::desktop_fullscreen_exit_hint(k)), General, false, Device;
    FULLSCREEN_ON_STREAM: "fullscreen_on_stream", client::player_fullscreen_on_stream(),
        chords(Action::Slot(SlotId::Fullscreen), Action::Slot(SlotId::ReleaseInput))
            .map(|(k, pad)| desktop::desktop_fullscreen_on_stream_exit_hint(k, pad))
            .unwrap_or_default(),
        General, false, PresetOnly;
    AUTO_WAKE: "auto_wake", client::player_auto_wake(), client::player_auto_wake_hint(),
        General, false, Device;
    WIFI_LOCK: "wifi_lock", client::player_wifi_lock(), client::player_wifi_lock_hint(),
        General, false, Device;
    START_IN: "start_in", client::player_start_in(), "", General, false, Device;
    GAMEPAD_UI: "gamepad_ui_enabled", client::player_gamepad_ui_enabled(),
        client::player_gamepad_ui_enabled_hint(), General, false, Device;
    GAMEPAD_UI_MODE: "gamepad_ui_mode", client::player_gamepad_ui_mode(),
        client::player_gamepad_ui_mode_hint(), General, false, Device;
    FOLLOW_OS_THEME: "follow_os_theme", client::player_follow_os_theme(),
        client::player_follow_os_theme_hint(), General, false, Device;
    OMARCHY_MENU: "omarchy_menu", desktop::desktop_omarchy_menu(),
        desktop::desktop_omarchy_menu_hint("Super+Space"), General, false, Device;
    STATS: "stats_verbosity", client::player_stats_verbosity(),
        and_keys(client::player_stats_verbosity_hint(), SlotId::Stats,
            |k| client::player_stats_verbosity_cycle_hint(k)),
        General, false, Stream;
    SHOW_ADVANCED: "show_advanced", client::player_show_advanced(),
        client::player_show_advanced_hint(), General, false, Dialog;
    UI_SIZE: "ui_scale_pct", client::player_ui_scale_pct(), client::player_ui_scale_pct_hint(),
        General, true, Device;
    ADVANCED_STATS: "advanced_stats", client::player_advanced_stats(),
        client::player_advanced_stats_hint(), General, true, Device;
    STATS_POSITION: "hud_placement", client::player_hud_placement(),
        client::player_hud_placement_hint(), General, true, Device;
    STATS_SIZE: "stats_scale_pct", client::player_stats_scale_pct(),
        client::player_stats_scale_pct_hint(), General, true, Stream;
    EXIT_HINT: "exit_hint", client::player_exit_hint(), client::player_exit_hint_hint(),
        General, true, Device;

    RESOLUTION: "resolution", client::player_resolution(), resolution_caption(0),
        Display, false, Stream;
    REFRESH: "refresh_hz", client::player_refresh_hz(), client::player_refresh_hz_hint(),
        Display, false, Stream;
    BITRATE: "bitrate_kbps", client::player_bitrate_kbps(),
        desktop::desktop_bitrate_kbps_hint(), Display, false, Stream;
    VIDEO_FIT: "video_fit", client::player_video_fit(), VIDEO_FIT_CAPTIONS[0](),
        Display, false, Stream;
    SCREENS: "screens", client::player_screens(), SCREENS_CAPTIONS[0](), Display, false, Stream;
    HOST_SCREEN: "host_screen", client::preset_host_screen(), "", Display, false, PresetOnly;
    HDR: "hdr_enabled", client::player_hdr_enabled(), client::player_hdr_enabled_hint(),
        Display, false, Stream;
    PRESENT: "present_priority", client::player_present_priority(),
        PRESENT_PRIORITY_CAPTIONS[0](), Display, false, Stream;
    SMOOTH_BUFFER: "smooth_buffer", client::player_smooth_buffer(),
        client::player_smooth_buffer_hint(), Display, true, Stream;
    RENDER_SCALE: "render_scale", client::player_render_scale(),
        client::player_render_scale_hint(), Display, true, Stream;
    UPSCALE: "upscale", client::player_upscale(), client::player_upscale_hint(),
        Display, true, Stream;
    CODEC: "codec", client::player_codec(), client::player_codec_hint(), Display, false, Stream;
    PYROWAVE_QUALITY: "pyrowave_bpp", client::player_pyrowave_bpp(), "", Display, false, Stream;
    CHROMA: "enable_444", client::player_enable_444(), client::player_enable_444_hint(),
        Display, true, Stream;
    TEN_BIT_SDR: "ten_bit_sdr", client::player_ten_bit_sdr(), client::player_ten_bit_sdr_hint(),
        Display, true, Stream;
    VSYNC: "vsync", "V-Sync", client::player_vsync_hint(), Display, true, Stream;
    VRR: "allow_vrr", client::player_allow_vrr(), client::player_allow_vrr_hint(),
        Display, true, Stream;
    COMPOSITOR: "compositor", client::player_compositor(), client::player_compositor_hint(),
        Display, true, Stream;
    DECODER: "decoder", client::player_decoder(), client::player_decoder_hint(),
        Display, true, Device;
    ADAPTER: "adapter", desktop::desktop_adapter(), desktop::desktop_adapter_hint(),
        Display, true, Device;
    KEEP_AWAKE: "keep_awake", client::player_keep_awake(), client::player_keep_awake_hint(),
        Display, true, Device;

    TOUCH: "touch_mode", client::player_touch_mode(), TOUCH_MODE_CAPTIONS[0](),
        Input, false, Stream;
    MOUSE: "mouse_mode", client::player_mouse_mode(), MOUSE_MODE_CAPTIONS[0](),
        Input, false, Stream;
    SHORTCUTS: "inhibit_shortcuts", client::player_inhibit_shortcuts(),
        client::player_inhibit_shortcuts_hint("Alt+Tab, Super, \u{2026}"), Input, false, Stream;
    INVERT_SCROLL: "invert_scroll", client::player_invert_scroll(),
        client::player_invert_scroll_hint(), Input, false, Stream;
    QUICK_ACTIONS: "overlay_actions", client::player_overlay_actions(), "", Input, false, Stream;
    PLAYER_SHORTCUTS: "shortcuts", client::player_shortcuts(), client::player_shortcuts_hint(),
        Input, false, Stream;

    AUDIO_CHANNELS: "audio_channels", client::player_audio_channels(),
        client::player_audio_channels_hint(), Audio, false, Stream;
    SPEAKER: "speaker_device", client::player_speaker_device(),
        client::player_speaker_device_hint(), Audio, false, Device;
    MIC: "mic_enabled", client::player_mic_enabled(),
        and_keys(client::player_mic_enabled_hint(), SlotId::Mic,
            |k| client::player_mic_enabled_keys_hint(k)), Audio, false, Stream;
    MIC_DEVICE: "mic_device", client::player_mic_device(), client::player_mic_device_hint(),
        Audio, false, Device;
    AUDIO_FORMAT: "audio_format", client::player_audio_format(),
        client::player_audio_format_hint(), Audio, true, Stream;
    AUDIO_OUTPUT: "audio_output", client::player_audio_output(),
        client::player_audio_output_hint(), Audio, true, Stream;
    ECHO_CANCEL: "echo_cancel", client::player_echo_cancel(), client::player_echo_cancel_hint(),
        Audio, true, Stream;

    GAMEPAD: "gamepad", client::player_gamepad(), client::player_gamepad_hint(),
        Controllers, false, Stream;
    PAD_RUMBLE: "pad_rumble", client::player_pad_rumble(), client::player_pad_rumble_hint(),
        Controllers, false, Device;
    FORWARDING: "gamepad_forwarding", client::player_gamepad_forwarding(),
        client::player_gamepad_forwarding_hint(), Controllers, true, Stream;
    SYSTEM_BUTTONS: "system_buttons", client::player_system_buttons(),
        client::player_system_buttons_hint(), Controllers, true, Stream;
    PAD_HAPTICS: "pad_haptics", client::player_pad_haptics(), client::player_pad_haptics_hint(),
        Controllers, true, Device;
    PAD_SPEAKER: "pad_speaker", client::player_pad_speaker(), client::player_pad_speaker_hint(),
        Controllers, true, Device;
}

#[cfg(test)]
mod tests {
    use super::super::tables::{
        AUDIO_FORMATS, CODECS, COMPOSITORS, DECODERS, GAMEPADS, MOUSE_MODES, PRESENT_PRIORITIES,
        REFRESH, RENDER_SCALES, SCREENS, SMOOTH_BUFFER_STEPS, SYSTEM_BUTTONS, TOUCH_MODES,
        VIDEO_FITS,
    };
    use super::*;

    /// Catalog entries naming `desktop` that this dialog has no row for, and why: the console
    /// the desktop session draws has them.
    const CONSOLE_ONLY: &[(&str, &str)] = &[
        ("ui_palette", "the console's own look"),
        ("menu_sounds", "the console's own sound"),
        ("reduce_motion", "the console's own look"),
        ("library_view", "the console's library"),
        ("library_sections", "Customize on the Library header"),
        ("host_sort", "Sort on the Hosts header"),
        ("host_grouping", "Group on the Hosts header"),
    ];

    /// Pickers that list fewer options than the catalog, the ones they list in its order.
    const SUBSET: &[(&str, &[&str])] = &[(
        "decoder",
        &["auto", "native-vulkan", "native-vaapi", "software"],
    )];

    /// Pickers that list the catalog's options in another order: open rows in
    /// docs/settings.md.
    const OTHER_ORDER: &[(&str, &[&str])] = &[(
        "gamepad",
        &[
            "auto",
            "xbox360",
            "dualsense",
            "xboxone",
            "dualshock4",
            "steamdeck",
            "steamcontroller2",
        ],
    )];

    /// Lists the pages build inline, with no table to read: not pinned here.
    const INLINE: &[&str] = &["audio_channels", "gamepad_ui_mode"];

    /// The stored value of each entry of a row's list, in the order the dialog offers them.
    fn options(key: &str) -> Option<Vec<String>> {
        use pf_client_core::start::StartIn;
        use pf_client_core::trust::{AudioOutput, HudCorner, StatsVerbosity};
        fn strs(table: &[&str]) -> Vec<String> {
            table.iter().map(|s| s.to_string()).collect()
        }
        Some(match key {
            "start_in" => StartIn::ALL.iter().map(|v| v.as_str().into()).collect(),
            "stats_verbosity" => (StatsVerbosity::ALL.iter())
                .map(|v| format!("{v:?}").to_lowercase())
                .collect(),
            "hud_placement" => HudCorner::ALL.iter().map(|c| c.as_name().into()).collect(),
            "ui_scale_pct" => (punktfunk_core::hud::UI_SCALE_PCTS.iter())
                .map(|p| p.to_string())
                .collect(),
            "stats_scale_pct" => (punktfunk_core::hud::STATS_SCALE_PCTS.iter())
                .map(|p| p.to_string())
                .collect(),
            "refresh_hz" => REFRESH.iter().map(|hz| hz.to_string()).collect(),
            "render_scale" => RENDER_SCALES.iter().map(|x| x.to_string()).collect(),
            "video_fit" => strs(VIDEO_FITS),
            "screens" => strs(SCREENS),
            "present_priority" => strs(PRESENT_PRIORITIES),
            "smooth_buffer" => (0..SMOOTH_BUFFER_STEPS).map(|n| n.to_string()).collect(),
            "codec" => CODECS.iter().map(|(v, _)| v.to_string()).collect(),
            "compositor" => strs(COMPOSITORS),
            "decoder" => strs(DECODERS),
            "touch_mode" => strs(TOUCH_MODES),
            "mouse_mode" => strs(MOUSE_MODES),
            "audio_format" => AUDIO_FORMATS.iter().map(|(v, _)| v.to_string()).collect(),
            "audio_output" => AudioOutput::ALL
                .iter()
                .map(|o| o.as_name().into())
                .collect(),
            "gamepad" => strs(GAMEPADS),
            "system_buttons" => strs(SYSTEM_BUTTONS),
            _ => return None,
        })
    }

    /// What a fresh install stores for a setting, spelled as the catalog spells a default.
    /// `None` for one this build keeps outside the typed settings.
    fn stored(key: &str, s: &crate::trust::Settings) -> Option<String> {
        use serde_json::Value;
        match key {
            "start_in" => Some(
                pf_client_core::start::StartIn::parse(&s.start_in)
                    .as_str()
                    .into(),
            ),
            "stats_verbosity" => Some(format!("{:?}", s.stats_verbosity()).to_lowercase()),
            "audio_output" => Some(s.audio_output().as_name().into()),
            _ => match serde_json::to_value(s).ok()?.get(key)? {
                Value::Bool(b) => Some(b.to_string()),
                Value::Number(n) => n.as_f64().map(|n| n.to_string()),
                Value::String(t) => Some(t.clone()),
                _ => None,
            },
        }
    }

    /// Rows with no catalog entry: this client's own rows and device pickers, and Host screen,
    /// which only a preset holds.
    const LOCAL: &[&str] = &[
        "fullscreen",
        "host_screen",
        "omarchy_menu",
        "adapter",
        "speaker_device",
        "mic_device",
    ];

    /// Each row that edits a shared setting is the catalog's: the `player_<key>` message for
    /// its label (V-Sync, a brand, has none), its category, tier and preset tier, its options
    /// in the catalog's order, and its default. A catalog entry naming `desktop` has a row here
    /// or a reason it does not, and an entry that leaves `desktop` out has no row.
    #[test]
    fn rows_match_the_settings_catalog() {
        let raw = include_str!("../../../shared/settings-catalog.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("the catalog parses");
        let entries = file["settings"].as_array().expect("settings");
        let fresh = crate::trust::Settings::default();
        for spec in SPECS {
            let Some(e) = entries.iter().find(|e| e["key"] == spec.key) else {
                assert!(
                    LOCAL.contains(&spec.key),
                    "{} is not in the catalog",
                    spec.key
                );
                continue;
            };
            let key = spec.key;
            match pf_l10n::get(&format!("player_{key}")) {
                Some(m) => assert_eq!(spec.title(), m.text(), "{key}"),
                None => assert_eq!((key, spec.title()), ("vsync", "V-Sync")),
            }
            assert_eq!(spec.page.id(), e["category"].as_str().unwrap(), "{key}");
            assert_eq!(spec.advanced, e["advanced"].as_bool().unwrap(), "{key}");
            assert_eq!(
                spec.layer.presetable(),
                e["preset"].as_bool().unwrap(),
                "{key}: preset"
            );
            assert!(
                e["on"].as_array().unwrap().iter().any(|p| p == "desktop"),
                "{key} has a row here, and the catalog leaves desktop out"
            );

            let want: Option<Vec<String>> = e.get("options").map(|o| {
                let o = o.as_array().unwrap();
                o.iter().map(|v| v.as_str().unwrap().to_string()).collect()
            });
            match (options(key), want) {
                (None, None) => {}
                (None, Some(_)) => assert!(INLINE.contains(&key), "{key}: no table to read"),
                (Some(got), Some(want)) => {
                    let subset = SUBSET.iter().find(|(k, _)| *k == key);
                    let other = OTHER_ORDER.iter().find(|(k, _)| *k == key);
                    if let Some((_, listed)) = subset {
                        assert_eq!(got, *listed, "{key}");
                        let mut rest = want.iter();
                        assert!(
                            listed.len() < want.len()
                                && listed.iter().all(|s| rest.any(|w| w == s)),
                            "{key}: the dialog's options are not the catalog's, in order"
                        );
                    } else if let Some((_, listed)) = other {
                        assert_eq!(got, *listed, "{key}");
                        let (mut a, mut b) = (got.clone(), want.clone());
                        a.sort();
                        b.sort();
                        assert!(a == b && got != want, "{key}: not the catalog's, reordered");
                    } else {
                        assert_eq!(got, want, "{key}: options");
                    }
                }
                (got, want) => panic!("{key}: options {got:?}, the catalog's {want:?}"),
            }

            if let (Some(d), Some(stored)) = (e.get("default"), stored(key, &fresh)) {
                let want = d.as_str().map_or_else(|| d.to_string(), str::to_string);
                assert_eq!(stored, want, "{key}: default");
            }
        }
        for e in entries {
            let key = e["key"].as_str().unwrap();
            let desktop = e["on"].as_array().unwrap().iter().any(|p| p == "desktop");
            let bound = SPECS.iter().any(|s| s.key == key);
            let console_only = CONSOLE_ONLY.iter().any(|(k, _)| *k == key);
            assert_eq!(
                bound,
                desktop && !console_only,
                "{key}: a row, or a reason, exactly when the catalog names desktop"
            );
        }
    }

    /// A preset pins exactly the rows it can show.
    #[test]
    fn presetable_rows_are_ones_a_preset_can_pin() {
        let from = crate::trust::Settings::default();
        for spec in SPECS {
            let mut o = pf_client_core::presets::SettingsOverlay::default();
            assert_eq!(
                spec.layer.presetable(),
                o.pin(spec.key, &from),
                "{}",
                spec.key
            );
        }
    }
}
