//! Controllers: the pad inventory, forwarding and the emulated pad.

use super::{
    advanced_group, described_labeled, described_overridable, group, labeled, presets, rows,
    setting_combo, setting_toggle, Cx,
};
use crate::app::style::*;
use crate::trust::Settings;
use pf_client_core::settings::Label;
use pf_fluent::Token;
use pf_l10n::{client, desktop};
use punktfunk_core::config::GamepadPref;
use windows_reactor::*;

/// Virtual-pad presets: `(stored value, display label)` — the pad the HOST creates. Same set the
/// GTK client offers; "Automatic" resolves from the physical controller at connect.
const GAMEPADS: &[(&str, Label)] = &[
    ("auto", client::player_gamepad_auto),
    ("xbox360", || "Xbox 360"),
    ("dualsense", || "DualSense"),
    ("xboxone", || "Xbox One"),
    ("dualshock4", || "DualShock 4"),
    // The Deck-shaped pad (trackpads, back grips); kept in lockstep with the GTK picker.
    ("steamdeck", || "Steam Deck"),
    ("steamcontroller2", || "Steam Controller 2"),
];
/// System-button routing: `(stored value, display label)` — where the guide (Xbox/PS)
/// and quick-access presses land while streaming. The cross-client `system_buttons` key;
/// Automatic forwards on desktop and stays local under Gaming Mode.
const SYSTEM_BUTTONS: &[(&str, Label)] = &[
    ("auto", client::player_system_buttons_auto),
    ("forward", client::player_system_buttons_forward),
    ("local", client::player_system_buttons_local),
];

/// Controllers: the pad inventory, forwarding and the emulated pad.
pub(super) fn controllers_section(cx: &Cx) -> Vec<View> {
    let Cx {
        ctx,
        scope,
        ref s,
        preset_mode,
        ..
    } = *cx;
    let pads = ctx.gamepad.pads();
    let pad_forward_toggle = setting_toggle(
        cx,
        scope,
        "gamepad_forwarding",
        s.gamepad_forwarding,
        |s, on| s.gamepad_forwarding = on,
    );
    // The two DualSense pad-audio rows, GTK parity. Global scope only, like GTK's: no
    // override marker exists for either, so a preset-scope toggle would be discarded.
    let pad_haptics_toggle = setting_toggle(cx, scope, "pad_haptics", s.pad_haptics, |s, on| {
        s.pad_haptics = on
    });
    let pad_rumble_toggle = setting_toggle(cx, scope, "pad_rumble", s.pad_rumble, |s, on| {
        s.pad_rumble = on
    })
    .is_enabled(s.gamepad_forwarding);
    let pad_speaker_toggle = setting_toggle(
        cx,
        scope,
        "pad_speaker",
        pf_client_core::pad_audio::speaker_active(&s.pad_speaker),
        |s, on| s.pad_speaker = if on { "pad".into() } else { "off".into() },
    );
    let (pad_names, pad_i) = presets(&labeled(GAMEPADS), |v| {
        GamepadPref::from_name(v) == GamepadPref::from_name(&s.gamepad)
    });
    let pad_combo = setting_combo(cx, scope, "gamepad", pad_names, pad_i, |s, i| {
        s.gamepad = GAMEPADS[i].0.to_string();
    })
    .is_enabled(s.gamepad_forwarding);
    let (sysbtn_names, sysbtn_i) = presets(&labeled(SYSTEM_BUTTONS), |v| *v == s.system_buttons);
    let sysbtn_combo = setting_combo(
        cx,
        scope,
        "system_buttons",
        sysbtn_names,
        sysbtn_i,
        |s, i| {
            s.system_buttons = SYSTEM_BUTTONS[i].0.to_string();
        },
    )
    .is_enabled(s.gamepad_forwarding);

    let mut out = group(
        cx.pal,
        None,
        [
            // The read-only pad inventory (GTK parity): what THIS device sees right
            // now — the fastest answer to "is my controller even detected?". A
            // device fact, so defaults scope only.
            (!preset_mode).then(|| {
                let inventory: View = if pads.is_empty() {
                    text(client::pad_none_detected())
                        .font_size(12.0)
                        .foreground(cx.pal.get(Token::SecondaryText))
                        .into()
                } else {
                    vstack(
                        pads.iter()
                            .map(|p| {
                                let sub = if p.steam_virtual {
                                    desktop::desktop_pad_steam_virtual().to_string()
                                } else {
                                    p.kind_label().to_string()
                                };
                                vstack((
                                    text(p.name.clone()).font_weight(FontWeight::SEMI_BOLD),
                                    text(sub)
                                        .font_size(11.0)
                                        .foreground(cx.pal.get(Token::SecondaryText)),
                                ))
                                .spacing(1.0)
                                .into()
                            })
                            .collect::<Vec<View>>(),
                    )
                    .spacing(8.0)
                    .into()
                };
                described_labeled(
                    cx.pal,
                    desktop::desktop_pad_detected(),
                    inventory,
                    desktop::desktop_pad_detected_hint(),
                )
            }),
            Some(described_overridable(
                cx,
                &rows::GAMEPAD,
                pad_combo,
                client::player_gamepad_hint(),
            )),
            // This device's motors, so defaults scope only, like Controller haptics.
            (!preset_mode).then(|| {
                described_labeled(
                    cx.pal,
                    rows::PAD_RUMBLE.label(),
                    pad_rumble_toggle,
                    client::player_pad_rumble_hint(),
                )
            }),
        ]
        .into_iter()
        .flatten()
        .collect(),
        Some(client::prefs_applies_next_session()),
    );

    let d = Settings::default();
    let mut advanced = vec![
        // Whether ANY controller is forwarded — presetable, so it renders in both scopes
        // (a "Work" preset can decline what "Game" forwards).
        described_overridable(
            cx,
            &rows::FORWARDING,
            pad_forward_toggle,
            client::player_gamepad_forwarding_hint(),
        ),
    ];
    advanced.push(described_overridable(
        cx,
        &rows::SYSTEM_BUTTONS,
        sysbtn_combo,
        client::player_system_buttons_hint(),
    ));
    if !preset_mode {
        advanced.push(described_labeled(
            cx.pal,
            rows::PAD_HAPTICS.label(),
            pad_haptics_toggle,
            client::player_pad_haptics_hint(),
        ));
        advanced.push(described_labeled(
            cx.pal,
            rows::PAD_SPEAKER.label(),
            pad_speaker_toggle,
            client::player_pad_speaker_hint(),
        ));
    }
    let changed = [
        s.gamepad_forwarding != d.gamepad_forwarding,
        s.system_buttons != d.system_buttons,
        s.pad_haptics != d.pad_haptics,
        s.pad_speaker != d.pad_speaker,
    ];
    out.extend(advanced_group(
        cx,
        advanced,
        changed.into_iter().filter(|c| *c).count(),
        ["gamepad_forwarding", "system_buttons"]
            .into_iter()
            .any(|f| cx.overrides(f)),
    ));
    out
}
