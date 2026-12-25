//! Every platform's answer to each question the shell asks of one, as a table: a row per
//! question, a column per platform in [`Platform::ALL`]'s order.

use super::*;
use crate::platform::Platform;
use crate::screens::players::{can_rumble, can_test, targets, Target};
use crate::screens::{Device, Pairs, TextEntry};
use pf_client_core::settings::Label;
use pf_l10n::client as m;

fn yes(b: bool) -> String {
    if b { "yes" } else { "no" }.into()
}

fn ids(options: &[(&str, Label)]) -> String {
    options
        .iter()
        .map(|(id, _)| *id)
        .collect::<Vec<_>>()
        .join("/")
}

/// `ask`'s answer on every platform, as one line of the table.
fn row(name: &str, ask: impl Fn(Platform) -> String) -> String {
    let cells: Vec<String> = Platform::ALL.into_iter().map(ask).collect();
    format!("{name}: {}", cells.join(" "))
}

/// `ask`'s answer for a context on each platform's device.
fn in_ctx(ask: impl Fn(&mut Ctx) -> String) -> impl Fn(Platform) -> String {
    move |platform| {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let device = Device {
            platform,
            ..Device::test()
        };
        let mut ctx = Ctx {
            device: &device,
            ..Ctx::test(&mut settings, &library)
        };
        ask(&mut ctx)
    }
}

/// Which of `sentences` `id`'s explainer shows, by its name in the table.
fn hint<const N: usize>(
    id: RowId,
    sentences: [(&'static str, String); N],
) -> impl Fn(Platform) -> String {
    in_ctx(move |ctx| {
        let shown = detail(id, ctx);
        let named = sentences.iter().find(|(_, s)| *s == shown);
        named.map_or_else(|| format!("?{shown}"), |(name, _)| (*name).into())
    })
}

/// Each site's answer, a row per question it asks. Where two sites ask one question (does a
/// window exist: the Resolution row's Match window, the ring), each keeps its own row.
#[test]
fn every_platform_answers_as_pinned() {
    let offered = |p: Platform| -> Vec<bool> {
        TABS.iter()
            .flat_map(|(_, rows)| rows.iter())
            .map(|id| row_on(*id, p))
            .collect()
    };
    let window = |tv| {
        move |platform| {
            yes(has_window(&Device {
                platform,
                tv,
                ..Device::test()
            }))
        }
    };
    let reduce = |fallback_ui| move |p| yes(reduce_ui_res(&Settings::default(), p, fallback_ui));
    // A row's own sentence, then the one that names `keys`.
    type Keyed = (&'static str, fn(&str) -> String);
    let mouse: Keyed = (m::player_mouse_mode_hint(), |k| {
        m::player_mouse_mode_keys_hint(k)
    });
    let stats: Keyed = (m::player_stats_verbosity_hint(), |k| {
        m::player_stats_verbosity_cycle_hint(k)
    });
    let mic: Keyed = (m::player_mic_enabled_hint(), |k| {
        m::player_mic_enabled_keys_hint(k)
    });
    let keyed = |(hint, more): Keyed, keys: &str| format!("{hint} {}", more(keys));
    let opens = |keys: &str| console::console_player_overlay_actions_hint(keys);
    let got = [
        row("rows like", |p| {
            let own = offered(p);
            let like = Platform::ALL.into_iter().find(|q| offered(*q) == own);
            format!("{:?}", like.expect("itself"))
        }),
        row("can quit", |p| yes(p.can_quit())),
        row("window", window(false)),
        row("window on a TV", window(true)),
        row("ring", |p| {
            format!("{:?}", crate::screens::ring_editor::ring_platform(p))
        }),
        row("bindings", |p| {
            format!("{:?}", crate::screens::shortcuts::client(p))
        }),
        row("keys", |p| {
            format!("{:?}", crate::glyphs::GlyphStyle::keys(p))
        }),
        row("stats corner", |p| format!("{:?}", own_stats_corner(p))),
        row("bitrate ceiling", |p| bitrate_ceiling_kbps(p).to_string()),
        row("codecs", |p| ids(codecs(p))),
        row("pad types", |p| ids(&pad_types(p))),
        row("reduce key", |p| {
            let mut s = Settings::default();
            set_extra_bool(&mut s, device_keys::REDUCE_UI_RES, true);
            set_extra_bool(&mut s, "webos.reduce_ui_resolution", false);
            if reduce_ui_res(&s, p, false) {
                "device"
            } else {
                "webos"
            }
            .into()
        }),
        row("reduce by default", reduce(false)),
        row("reduce with a fallback", reduce(true)),
        row("safe area", |p| {
            let mut s = Settings::default();
            set_extra_bool(&mut s, device_keys::SAFE_AREA_MODE, true);
            yes(safe_area(&s, p))
        }),
        row("typed size clears safe area", |p| {
            let mut stored = Settings::default();
            set_extra_bool(&mut stored, device_keys::SAFE_AREA_MODE, true);
            let store = crate::store::SnapshotStore::new(stored.clone(), Vec::new());
            let library = crate::library::LibraryShared::default();
            let device = Device {
                platform: p,
                ..Device::test()
            };
            let mut ctx = Ctx {
                store: &store,
                device: &device,
                ..Ctx::test(&mut stored, &library)
            };
            let mut s = SettingsScreen::with_presets(Vec::new());
            s.typing = Some((Field::Height(800), "602".into()));
            s.commit_field(&mut ctx);
            yes(!extra_bool(
                ctx.settings,
                device_keys::SAFE_AREA_MODE,
                false,
            ))
        }),
        row("fresh pad speaker", |p| {
            let s = fresh_settings(&Device {
                platform: p,
                ..Device::test()
            });
            s.pad_speaker
        }),
        row("fresh mouse mode", |p| {
            fresh_settings(&Device {
                platform: p,
                ..Device::test()
            })
            .mouse_mode
        }),
        row("fresh vsync", |p| {
            yes(fresh_settings(&Device {
                platform: p,
                ..Device::test()
            })
            .vsync)
        }),
        row("fresh sc2 capture", |p| {
            let s = fresh_settings(&Device {
                platform: p,
                ..Device::test()
            });
            match s.extra.get(device_keys::SC2) {
                None => "unset".into(),
                Some(v) => v.to_string(),
            }
        }),
        row("fresh otherwise shared", |p| {
            let mut s = fresh_settings(&Device {
                platform: p,
                ..Device::test()
            });
            let shared = Settings::default();
            s.pad_speaker = shared.pad_speaker.clone();
            s.mouse_mode = shared.mouse_mode.clone();
            s.vsync = shared.vsync;
            s.extra.remove(device_keys::SC2);
            yes(s == shared)
        }),
        // A hint names a key chord ("key", a Mac's "mac-key"), a pad chord, or none.
        row(
            "mouse hint",
            hint(
                RowId::Mouse,
                [
                    ("none", m::player_mouse_mode_hint().into()),
                    ("key", keyed(mouse, "Ctrl+Alt+Shift+M")),
                    ("mac-key", keyed(mouse, "Control+Option+Shift+M")),
                ],
            ),
        ),
        row(
            "stats hint",
            hint(
                RowId::Stats,
                [
                    ("none", m::player_stats_verbosity_hint().into()),
                    ("key", keyed(stats, "Ctrl+Alt+Shift+S")),
                    ("mac-key", keyed(stats, "Control+Option+Shift+S")),
                    ("pad", keyed(stats, "Select + X")),
                ],
            ),
        ),
        row(
            "mic hint",
            hint(
                RowId::Mic,
                [
                    ("none", m::player_mic_enabled_hint().into()),
                    ("key", keyed(mic, "Ctrl+Alt+Shift+V")),
                    ("mac-key", keyed(mic, "Control+Option+Shift+A")),
                    ("pad", keyed(mic, "Select + Y")),
                ],
            ),
        ),
        row(
            "quick actions hint",
            hint(
                RowId::QuickActions,
                [
                    ("none", m::player_overlay_actions_hint().into()),
                    ("key", opens("Ctrl+Alt+Shift+O")),
                    ("pad", opens("Select + A")),
                    ("ps5-pad", opens("Touchpad + Cross")),
                    ("switch-pad", opens("Minus + A")),
                ],
            ),
        ),
        row(
            "console off hint",
            hint(
                RowId::GamepadUi,
                [
                    ("touch", console::console_gamepad_ui_enabled_hint().into()),
                    (
                        "cursor",
                        console::console_gamepad_ui_enabled_webos_hint().into(),
                    ),
                ],
            ),
        ),
        row(
            "console mode hint",
            hint(
                RowId::GamepadUiMode,
                [
                    ("touch", console::console_gamepad_ui_mode_hint().into()),
                    (
                        "cursor",
                        console::console_gamepad_ui_mode_webos_hint().into(),
                    ),
                ],
            ),
        ),
        row(
            "reduce hint",
            hint(
                RowId::ReduceUiResolution,
                [
                    ("resolution", m::player_reduce_ui_resolution_hint().into()),
                    (
                        "backdrop",
                        console::console_reduce_ui_resolution_webos_hint().into(),
                    ),
                ],
            ),
        ),
        row("pad test", |p| yes(can_test(p))),
        row("pad rumble", |p| {
            let pad = pf_client_core::menu_nav::PadInfo {
                name: "Pad".into(),
                key: "054c:0ce6:Pad".into(),
                pref: punktfunk_core::config::GamepadPref::DualSense,
                forwarded: true,
                rumble: true,
                ..Default::default()
            };
            yes(can_rumble(&pad, p))
        }),
        row(
            "grants card",
            in_ctx(|ctx| yes(targets(ctx, &[], &[]).contains(&Target::Grants))),
        ),
        row("add card says", |platform| {
            let said = crate::screens::add_controller::where_text(Pairs::Elsewhere, platform);
            let named = [
                (console::console_pad_add_where_settings(), "settings"),
                (console::console_pad_add_where_controllers(), "controllers"),
            ];
            let said = said.unwrap_or_default();
            named
                .iter()
                .find(|(s, _)| *s == said)
                .map_or("?", |(_, n)| *n)
                .into()
        }),
        row("turn off row", |platform| {
            let device = Device {
                platform,
                pairs: Pairs::Here,
                ..Device::test()
            };
            let pads = [pf_client_core::menu_nav::PadInfo {
                id: "7".into(),
                link: pf_client_core::menu_nav::PadLink::Bluetooth,
                forwarded: true,
                number: Some(1),
                ..Default::default()
            }];
            let mut settings = Settings::default();
            let library = crate::library::LibraryShared::default();
            let ctx = Ctx {
                pads: &pads,
                device: &device,
                ..Ctx::test(&mut settings, &library)
            };
            yes(crate::screens::pad_menu::rows_for(&pads[0], &ctx)
                .contains(&crate::screens::pad_menu::Row::TurnOff))
        }),
        row("steam chord", |platform| {
            let device = Device {
                platform,
                system_keyboard: true,
                ..Device::test()
            };
            let hints = TextEntry::default().hints(&device, "Done");
            let steam = crate::glyphs::HintKey::Key("STEAM + X");
            yes(hints.iter().any(|h| h.key == steam))
        }),
    ];
    // A Mac has a keyboard at hand; an iPhone, iPad or Apple TV build does not.
    let (mac, mac_mouse, mac_stats, mac_mic) = if cfg!(target_os = "macos") {
        ("Mac", "mac-key", "mac-key", "mac-key")
    } else {
        ("Apple", "none", "pad", "none")
    };
    let all5 = "auto/hevc/h264/av1/pyrowave";
    let pads = "auto/xbox360/xboxone/dualsense/dualshock4/steamdeck/steamcontroller2";
    let tv_pads = "auto/xboxone/dualsense/dualshock4";
    let want = [
        "rows like: Desktop Android WebOS Web Apple Web Ps5 Ps5 Ps5".to_string(),
        "can quit: yes yes yes no no yes yes yes yes".into(),
        "window: yes no no yes yes yes no no no".into(),
        "window on a TV: yes no no yes no yes no no no".into(),
        "ring: Desktop Touch Desktop Desktop Touch Desktop Desktop Desktop Desktop".into(),
        format!("bindings: Desktop Android WebOS Web {mac} Tizen Ps5 Switch Kodi"),
        "keys: Keyboard Remote Remote Keyboard Remote Remote Remote Remote Remote".into(),
        "stats corner: TopLeft TopLeft TopRight TopRight TopRight TopRight TopLeft TopLeft TopLeft"
            .into(),
        "bitrate ceiling: 2000000 2000000 200000 2000000 2000000 2000000 2000000 2000000 2000000"
            .into(),
        format!(
            "codecs: {all5} {all5} auto/hevc/h264/av1 {all5} {all5} auto/hevc/h264 \
             auto/hevc/h264/pyrowave auto/hevc/h264/pyrowave auto/hevc/h264"
        ),
        format!(
            "pad types: {pads} {pads} {tv_pads} {pads} {pads} {pads} {tv_pads} {tv_pads} {tv_pads}"
        ),
        "reduce key: device device webos device device device device device device".into(),
        "reduce by default: no yes yes no no yes no no yes".into(),
        "reduce with a fallback: no no yes no no yes no no yes".into(),
        "safe area: no yes no no no no no no no".into(),
        "typed size clears safe area: no yes no no no no no no no".into(),
        "fresh pad speaker: pad off pad pad pad pad pad pad pad".into(),
        "fresh mouse mode: capture desktop capture capture capture capture capture capture capture"
            .into(),
        "fresh vsync: yes yes yes yes no yes yes yes yes".into(),
        "fresh sc2 capture: unset unset unset unset false unset unset unset unset".into(),
        "fresh otherwise shared: yes yes yes yes yes yes yes yes yes".into(),
        format!("mouse hint: key none none key {mac_mouse} none none none none"),
        format!("stats hint: key pad none key {mac_stats} none none none none"),
        format!("mic hint: key pad none key {mac_mic} none none none none"),
        "quick actions hint: pad pad pad pad pad pad ps5-pad switch-pad pad".into(),
        "console off hint: touch touch cursor touch touch touch touch touch touch".into(),
        "console mode hint: touch touch cursor touch touch touch touch touch touch".into(),
        "reduce hint: resolution resolution backdrop resolution resolution resolution \
         resolution resolution resolution"
            .into(),
        "pad test: yes yes yes no yes no yes yes yes".into(),
        "pad rumble: no yes no no yes no no no no".into(),
        "grants card: no yes no no no no no no no".into(),
        "add card says: settings settings settings settings settings settings controllers \
         controllers settings"
            .into(),
        "turn off row: yes yes no no yes no no no no".into(),
        "steam chord: yes no no no no no no no no".into(),
    ];
    assert_eq!(got.join("\n"), want.join("\n"));
}
