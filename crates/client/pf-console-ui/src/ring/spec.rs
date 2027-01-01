//! What each slot of the ring is called, how it looks and what stands in its way, from what the
//! stream says of itself ([`RingFacts`]). The ring over a stream and the ring's editor both go by it.

use pf_client_core::host_actions::{known_label, ActionInfo};
use pf_client_core::overlay_actions::{
    chord_chip, key_vk, pad_type_label, OverlayConfig, RingPlatform, SlotId,
};
use pf_client_core::ring::RingFacts;
use pf_l10n::client as c;
use pf_l10n::console as con;
use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::PadMouseMode;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Spec {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) short: String,
    pub(crate) enabled: bool,
    pub(crate) reason: String,
    /// Destructive: two presses.
    pub(crate) armed: bool,
    /// Leave the ring open so the new state is visible.
    pub(crate) toggle: bool,
    pub(crate) state: String,
    /// The microphone is muted: its icon is struck through.
    pub(crate) muted: bool,
    /// A device mark drawn in place of the slot's Lucide icon.
    pub(crate) glyph: Option<crate::icons::Icon>,
}

/// The ring's slots, and what the stream says that they go by.
pub(crate) struct Slots {
    facts: RingFacts,
    pub(crate) cfg: OverlayConfig,
    /// In the editor no host is bound, and its power actions show as if it offered them.
    preview: bool,
    /// What the host offers, where a test stands in for its answer.
    #[cfg(test)]
    pub(super) offered: Vec<ActionInfo>,
}

impl Slots {
    pub(super) fn new() -> Slots {
        Slots {
            facts: RingFacts::default(),
            cfg: OverlayConfig::platform_default(RingPlatform::Desktop),
            preview: false,
            #[cfg(test)]
            offered: Vec::new(),
        }
    }

    /// The slots of `cfg` as the editor shows them, where `facts` stand for a stream's.
    pub(crate) fn preview(facts: RingFacts, cfg: OverlayConfig) -> Slots {
        Slots {
            facts,
            cfg,
            preview: true,
            #[cfg(test)]
            offered: Vec::new(),
        }
    }

    pub(super) fn facts(&self) -> &RingFacts {
        &self.facts
    }

    /// `false` where `facts` are no news. The slots are parsed again only when their settings changed.
    pub(super) fn set(&mut self, facts: &RingFacts) -> bool {
        if *facts == self.facts {
            return false;
        }
        if facts.overlay_actions != self.facts.overlay_actions {
            self.cfg = OverlayConfig::parse(&facts.overlay_actions, RingPlatform::Desktop);
        }
        self.facts = facts.clone();
        true
    }

    /// What slot `k` holds, 0–5 from 12 o'clock on.
    pub(crate) fn at(&self, k: usize) -> Option<Spec> {
        self.cfg.ring[k].as_ref().map(|slot| self.spec(slot))
    }

    /// Desktop shell cache; empty on Android and on a GL host, where the editor previews via
    /// [`preview_host_label`]. Gated on `desktop`, not the OS: webOS is Linux too, and there
    /// the fetch that fills this cache does not exist.
    pub(super) fn actions(&self) -> Vec<ActionInfo> {
        #[cfg(test)]
        if !self.offered.is_empty() {
            return self.offered.clone();
        }
        #[cfg(all(feature = "desktop", any(target_os = "linux", windows)))]
        {
            pf_client_core::host_actions::cached(&self.facts.fp_hex)
        }
        #[cfg(not(all(feature = "desktop", any(target_os = "linux", windows))))]
        {
            Vec::new()
        }
    }

    pub(crate) fn spec(&self, slot: &SlotId) -> Spec {
        let plain = |id: &str, label: &str, short: &str| Spec {
            id: id.into(),
            label: label.into(),
            short: short.into(),
            enabled: true,
            ..Spec::default()
        };
        let f = &self.facts;
        match slot {
            SlotId::EndStream => Spec {
                armed: true,
                ..plain(
                    "end_stream",
                    c::ring_end_stream(),
                    c::ring_end_stream_short(),
                )
            },
            SlotId::EndGame => Spec {
                armed: true,
                enabled: f.streamed_game.is_some(),
                reason: c::ring_end_game_unavailable().into(),
                ..plain("end_game", c::ring_end_game(), c::ring_end_game_short())
            },
            SlotId::DisconnectLinger => plain(
                "disconnect_linger",
                c::ring_disconnect_linger(),
                c::ring_disconnect_linger_short(),
            ),
            SlotId::TouchMode => Spec {
                toggle: true,
                state: match f.touch_mode.as_str() {
                    "pointer" => c::player_touch_mode_pointer(),
                    "touch" => c::player_touch_mode_touch(),
                    "off" => c::player_touch_mode_off(),
                    _ => c::player_touch_mode_trackpad(),
                }
                .into(),
                ..plain(
                    "touch_mode",
                    c::ring_touch_mode(),
                    match f.touch_mode.as_str() {
                        "pointer" => con::console_ring_touch_short_pointer(),
                        "touch" => con::console_ring_touch_short_touch(),
                        "off" => con::console_ring_touch_short_off(),
                        _ => con::console_ring_touch_short_trackpad(),
                    },
                )
            },
            SlotId::Keyboard => plain("keyboard", c::ring_keyboard(), c::ring_keyboard_short()),
            SlotId::Stats => Spec {
                toggle: true,
                // The embedder's own words for the tier.
                state: f.stats_tier.clone(),
                ..plain("stats", c::ring_stats(), c::ring_stats_short())
            },
            SlotId::Mic => Spec {
                enabled: f.mic_available,
                reason: c::ring_mic_unavailable().into(),
                toggle: true,
                state: if f.mic_muted {
                    c::ring_mic_muted()
                } else {
                    c::ring_mic_on()
                }
                .into(),
                muted: f.mic_muted,
                ..plain(
                    "mic",
                    c::ring_mic(),
                    if f.mic_muted {
                        con::console_ring_mic_short_muted()
                    } else {
                        c::ring_mic_short()
                    },
                )
            },
            SlotId::Pad => Spec {
                enabled: false,
                reason: c::ring_pad_touch_only().into(),
                ..plain("pad", c::ring_pad(), c::ring_pad_short())
            },
            SlotId::SendText => Spec {
                enabled: false,
                reason: c::ring_send_text_unavailable().into(),
                ..plain("send_text", c::ring_send_text(), c::ring_send_text_short())
            },
            SlotId::SwapScreens => Spec {
                enabled: false,
                reason: c::ring_swap_screens_unavailable().into(),
                ..plain(
                    "swap_screens",
                    c::ring_swap_screens(),
                    c::ring_swap_screens_short(),
                )
            },
            SlotId::ReleaseInput => Spec {
                enabled: f.pointer_capture,
                reason: c::ring_no_pointer_capture().into(),
                ..plain(
                    "release_input",
                    c::ring_release_input(),
                    c::ring_release_input_short(),
                )
            },
            SlotId::MouseMode => Spec {
                enabled: f.pointer_capture,
                reason: c::ring_no_pointer_capture().into(),
                ..plain(
                    "mouse_mode",
                    c::ring_mouse_mode(),
                    c::ring_mouse_mode_short(),
                )
            },
            SlotId::Fullscreen => Spec {
                enabled: f.windowed,
                reason: c::ring_no_window().into(),
                ..plain(
                    "fullscreen",
                    c::ring_fullscreen(),
                    c::ring_fullscreen_short(),
                )
            },
            SlotId::Minimize => Spec {
                enabled: f.windowed,
                reason: c::ring_no_window().into(),
                ..plain("minimize", c::ring_minimize(), c::ring_minimize_short())
            },
            // Only the Apple client starts and stops clipboard sharing mid-stream.
            SlotId::Clipboard => Spec {
                enabled: false,
                reason: c::ring_clipboard_unavailable().into(),
                ..plain("clipboard", c::ring_clipboard(), c::ring_clipboard_short())
            },
            SlotId::Guide => plain("guide", c::ring_guide(), c::ring_guide_short()),
            SlotId::Qam => plain("qam", c::ring_qam(), c::ring_qam_short()),
            SlotId::PadMouse => Spec {
                enabled: f.pointer_granted && f.pad_mouse_target != 0,
                reason: if f.pointer_granted {
                    c::ring_no_controller()
                } else {
                    c::ring_controller_only()
                }
                .into(),
                toggle: true,
                state: match f.pad_mouse {
                    PadMouseMode::Off => c::ring_pad_mouse_off(),
                    PadMouseMode::Touchpad => c::ring_pad_mouse_touchpad(),
                    PadMouseMode::Full => c::ring_pad_mouse_full(),
                }
                .into(),
                ..plain(
                    "pad_mouse",
                    c::ring_pad_mouse(),
                    match f.pad_mouse {
                        PadMouseMode::Off => c::ring_pad_mouse_short(),
                        PadMouseMode::Touchpad => con::console_ring_pad_mouse_short_touchpad(),
                        PadMouseMode::Full => con::console_ring_pad_mouse_short_full(),
                    },
                )
            },
            SlotId::PadType => {
                let (name, short) = pad_type_label(f.pad_type);
                Spec {
                    enabled: f.pad_mouse_target != 0,
                    reason: c::ring_no_controller().into(),
                    toggle: true,
                    state: name.into(),
                    // Automatic keeps the plain gamepad; a picked type shows its silhouette.
                    glyph: (f.pad_type != GamepadPref::Auto)
                        .then(|| crate::glyphs::pad_icon(f.pad_type)),
                    ..plain("pad_type", c::ring_pad_type(), short)
                }
            }
            SlotId::StreamMute => Spec {
                toggle: true,
                // The state describes the mute: `Off` while audible, else the shared
                // sentence naming whose mute it is.
                state: punktfunk_core::audio::audio_mute_label(f.audio_mute)
                    .unwrap_or(c::ring_stream_mute_off())
                    .into(),
                ..plain(
                    "stream_mute",
                    c::ring_stream_mute(),
                    if f.audio_mute & punktfunk_core::audio::AUDIO_MUTE_LOCAL != 0 {
                        con::console_ring_stream_mute_short_muted()
                    } else {
                        c::ring_stream_mute_short()
                    },
                )
            },
            SlotId::Host(id) if self.preview => Spec {
                armed: true,
                ..plain(
                    &format!("host:{id}"),
                    preview_host_label(id),
                    c::ring_host_short(),
                )
            },
            SlotId::Host(id) => {
                let act = self.actions().into_iter().find(|a| &a.id == id);
                // Where the host does not offer it, this client's own words name it.
                let name = act.as_ref().map(ActionInfo::label);
                let name = name.or_else(|| known_label(id)).unwrap_or(id);
                Spec {
                    enabled: act.as_ref().is_some_and(|a| a.available),
                    reason: act
                        .as_ref()
                        .and_then(|a| a.unavailable_reason.clone())
                        .unwrap_or_else(|| c::ring_host_not_offered().into()),
                    armed: act.as_ref().is_none_or(|a| a.danger),
                    ..plain(&format!("host:{id}"), name, c::ring_host_short())
                }
            }
            SlotId::Shortcut(id) => {
                let s = self.cfg.shortcut(id);
                let keys: Vec<String> = s.map(|s| s.keys.clone()).unwrap_or_default();
                let chip = chord_chip(&keys);
                Spec {
                    enabled: !keys.is_empty() && keys.iter().all(|k| key_vk(k).is_some()),
                    reason: c::ring_chord_unknown().into(),
                    ..plain(
                        &format!("shortcut:{id}"),
                        s.filter(|s| !s.label.is_empty())
                            .map_or(chip.as_str(), |s| s.label.as_str()),
                        &chip,
                    )
                }
            }
        }
    }
}

/// Editor preview of the three power actions as offered. Dim-as-unavailable would
/// describe a host this screen has not bound.
fn preview_host_label(id: &str) -> &str {
    match id {
        "power.sleep" => pf_l10n::host::host_power_sleep(),
        "power.reboot" => pf_l10n::host::host_power_reboot(),
        "power.shutdown" => pf_l10n::host::host_power_shutdown(),
        other => other,
    }
}
