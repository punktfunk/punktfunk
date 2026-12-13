//! Audio: channels, this device's speaker and microphone, the uplink.

use super::Build;
use crate::settings::choice::set_row_subtitle;
use crate::settings::field::Field;
use crate::settings::spec::{self, Page, Spec};
use crate::settings::tables::*;
use crate::trust::{AudioOutput, Settings};
use adw::prelude::*;
use pf_client_core::audio::AudioDevice;
use pf_l10n::client;
use std::cell::Cell;
use std::rc::Rc;

/// The channel count behind a row of the Audio channels picker; a row past the list is stereo.
fn channel_count(i: u32) -> u8 {
    AUDIO_CHANNELS.get(i as usize).map_or(2, |&(n, _)| n)
}

pub fn audio(b: &mut Build) {
    let mut p = b.page(Page::Audio, "audio-volume-high-symbolic");
    let g = p.group("", client::prefs_applies_next_session());
    let names: Vec<&str> = AUDIO_CHANNELS.iter().map(|(_, l)| l()).collect();
    let channels = b.choice(&spec::AUDIO_CHANNELS, &names);
    let labels: Vec<&str> = AUDIO_FORMATS.iter().map(|(_, l)| l()).collect();
    let format = b.choice(&spec::AUDIO_FORMAT, &labels);
    {
        // 7.1 above 96 kHz comes back as Opus: the caption says so beside its cause.
        // The handlers share the two indices, not the rows, so no row owns its own closure.
        let picked = Rc::new(Cell::new((0u32, 0u32)));
        let w = format.widget().clone();
        let show = Rc::new(move |(channels, format): (u32, u32)| {
            set_row_subtitle(&w, &audio_format_caption(channel_count(channels), format));
        });
        channels.connect_changed({
            let (picked, show) = (picked.clone(), show.clone());
            move |i| {
                picked.set((i, picked.get().1));
                show(picked.get());
            }
        });
        format.connect_changed(move |i| {
            picked.set((picked.get().0, i));
            show(picked.get());
        });
    }
    b.put(
        &mut p,
        Some(&g),
        Field::choice(&spec::AUDIO_CHANNELS, &channels, index::surround, |s, i| {
            s.audio_channels = channel_count(i)
        }),
    );
    let speaker = device(
        b,
        &spec::SPEAKER,
        &b.probes.speakers,
        (
            client::player_speaker_device_system(),
            client::player_speaker_device_missing,
        ),
        |s| &s.speaker_device,
        |s, v| s.speaker_device = v,
    );
    if let Some(f) = speaker {
        b.put(&mut p, Some(&g), f);
    }

    // The microphone picker and the echo canceller follow the mic switch.
    let (field, mic) = Field::switch(&spec::MIC, |s| s.mic_enabled, |s, v| s.mic_enabled = v);
    b.put(&mut p, Some(&g), field);
    let (echo_field, echo) = Field::switch(
        &spec::ECHO_CANCEL,
        |s| s.echo_cancel,
        |s, v| s.echo_cancel = v,
    );
    let mut follows_mic: Vec<gtk::Widget> = vec![echo.upcast()];
    let mic_device = device(
        b,
        &spec::MIC_DEVICE,
        &b.probes.mics,
        (
            client::player_mic_device_system(),
            client::player_mic_device_missing,
        ),
        |s| &s.mic_device,
        |s, v| s.mic_device = v,
    );
    if let Some(f) = mic_device {
        follows_mic.push(f.row.clone().upcast());
        b.put(&mut p, Some(&g), f);
    }
    for w in &follows_mic {
        w.set_sensitive(false);
    }
    mic.connect_active_notify(move |m| {
        for w in &follows_mic {
            w.set_sensitive(m.is_active());
        }
    });

    b.put(
        &mut p,
        None,
        Field::choice(&spec::AUDIO_FORMAT, &format, index::audio_format, |s, i| {
            s.audio_format = at(AUDIO_FORMATS, i).0.to_string()
        }),
    );
    let labels: Vec<&str> = AudioOutput::ALL.iter().map(|o| o.label()).collect();
    let output = b.choice(&spec::AUDIO_OUTPUT, &labels);
    b.put(
        &mut p,
        None,
        Field::choice(
            &spec::AUDIO_OUTPUT,
            &output,
            |s| {
                (AudioOutput::ALL.iter())
                    .position(|o| *o == s.audio_output())
                    .unwrap_or(0) as u32
            },
            |s, i| s.audio_output = at(&AudioOutput::ALL, i).as_name().to_string(),
        ),
    );
    b.put(&mut p, None, echo_field);
    b.finish(p);
}

/// An endpoint picker: labels are descriptions, the stored value the node name. `None` when
/// the probe found nothing; a saved device that is gone keeps an entry to move off, worded by
/// the picker's own `(system default, missing)` messages.
fn device(
    b: &Build,
    spec: &'static Spec,
    devs: &[AudioDevice],
    (system, missing): (&'static str, fn(String) -> String),
    get: fn(&Settings) -> &String,
    set: fn(&mut Settings, String),
) -> Option<Field> {
    let saved = get(b.seed);
    let mut names = vec![system.to_string()];
    let mut keys = vec![String::new()];
    for d in devs {
        names.push(d.description.clone());
        keys.push(d.name.clone());
    }
    if !saved.is_empty() && !keys.contains(saved) {
        names.push(missing(saved.clone()));
        keys.push(saved.clone());
    }
    if keys.len() < 2 {
        return None;
    }
    let row = b.choice(spec, &names.iter().map(String::as_str).collect::<Vec<_>>());
    let keys = Rc::new(keys);
    let k = keys.clone();
    Some(Field::choice(
        spec,
        &row,
        move |s| k.iter().position(|k| k == get(s)).unwrap_or(0) as u32,
        move |s, i| set(s, at(&keys, i).clone()),
    ))
}
