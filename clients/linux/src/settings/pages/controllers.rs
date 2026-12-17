//! Controllers: the pads on this device, the virtual pad on the host, and what gets forwarded.

use super::{Build, PageB};
use crate::settings::field::Field;
use crate::settings::spec::{self, Page};
use crate::settings::tables::*;
use adw::prelude::*;
use pf_l10n::{client, desktop};

pub fn controllers(b: &mut Build) {
    let mut p = b.page(Page::Controllers, "input-gaming-symbolic");
    let g = p.group("", "");
    // The pads plugged into this device: the device's, so preset scope leaves them out.
    let pads = b.gamepads.pads();
    if !b.preset_scope {
        inventory(&p, &g, &pads);
    }
    let pad_type = b.choice(
        &spec::GAMEPAD,
        &[
            client::player_gamepad_auto(),
            "Xbox 360",
            "DualSense",
            "Xbox One",
            "DualShock 4",
            "Steam Deck",
            "Steam Controller 2",
        ],
    );
    let mut follows: Vec<gtk::Widget> = vec![pad_type.widget().clone().upcast()];
    b.put(
        &mut p,
        Some(&g),
        Field::choice(&spec::GAMEPAD, &pad_type, index::gamepad, |s, i| {
            s.gamepad = at(GAMEPADS, i).to_string()
        }),
    );
    let (field, rumble) =
        Field::switch(&spec::PAD_RUMBLE, |s| s.pad_rumble, |s, v| s.pad_rumble = v);
    follows.push(rumble.upcast());
    b.put(&mut p, Some(&g), field);

    // Off sends nothing and never opens a pad, which frees it for USB passthrough, so the rows
    // about a forwarded pad follow this switch.
    let (field, forwarding) = Field::switch(
        &spec::FORWARDING,
        |s| s.gamepad_forwarding,
        |s, v| s.gamepad_forwarding = v,
    );
    b.put(&mut p, None, field);
    // Guide and quick-access presses. Desktop rarely needs them off Automatic; they are here
    // because presets are authored on the desktop and applied everywhere.
    let row = b.choice(&spec::SYSTEM_BUTTONS, &texts(SYSTEM_BUTTON_LABELS));
    follows.push(row.widget().clone().upcast());
    b.put(
        &mut p,
        None,
        Field::choice(
            &spec::SYSTEM_BUTTONS,
            &row,
            index::system_buttons,
            |s, i| s.system_buttons = at(SYSTEM_BUTTONS, i).to_string(),
        ),
    );
    // A DualSense's voice coils and speaker, streamed from the host.
    let (field, haptics) = Field::switch(
        &spec::PAD_HAPTICS,
        |s| s.pad_haptics,
        |s, v| s.pad_haptics = v,
    );
    follows.push(haptics.upcast());
    b.put(&mut p, None, field);
    // `"mix"` is a value this switch cannot show; only moving the switch writes over it.
    let (field, speaker) = Field::switch(
        &spec::PAD_SPEAKER,
        |s| pf_client_core::pad_audio::speaker_active(&s.pad_speaker),
        |s, v| s.pad_speaker = if v { "pad" } else { "off" }.to_string(),
    );
    follows.push(speaker.upcast());
    b.put(&mut p, None, field);

    for w in &follows {
        w.set_sensitive(false);
    }
    forwarding.connect_active_notify(move |r| {
        for w in &follows {
            w.set_sensitive(r.is_active());
        }
    });
    b.finish(p);
}

fn inventory(p: &PageB, g: &adw::PreferencesGroup, pads: &[crate::gamepad::PadInfo]) {
    if pads.is_empty() {
        let none = adw::ActionRow::builder()
            .title(client::pad_none_detected())
            .css_classes(["dim-label"])
            .build();
        p.row(g, &none);
    }
    for pad in pads {
        let row = adw::ActionRow::builder()
            .title(&pad.name)
            .use_markup(false)
            .build();
        row.set_subtitle(if pad.steam_virtual {
            desktop::desktop_pad_steam_virtual()
        } else {
            pad.kind_label()
        });
        row.add_prefix(&crate::widgets::lucide::row_icon("gamepad-2"));
        p.row(g, &row);
    }
}
