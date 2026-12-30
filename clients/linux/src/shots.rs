//! The CI screenshot scenes: one mock-populated scene per run, captured by the app itself.

use crate::app::AppModel;
use crate::discovery::DiscoveryEvent::Resolved;
use crate::hosts::{ConnectRequest, HostsMsg};
use gtk::glib;
use gtk::prelude::*;
use pf_client_core::orchestrate::HostTarget;
use relm4::prelude::*;
use std::rc::Rc;

/// The handles `run_shot` needs — cloned out of `AppModel` before it moves into the
/// component parts, so the scene can be dispatched from the window's `map` callback.
pub struct ShotCtx {
    pub window: adw::ApplicationWindow,
    pub hosts: relm4::Sender<HostsMsg>,
    pub library: relm4::Sender<crate::library::LibraryMsg>,
    pub views: adw::ViewStack,
    pub store: Rc<crate::store::Store>,
    pub gamepad: crate::gamepad::GamepadService,
    pub identity: (String, String),
    pub sender: ComponentSender<AppModel>,
}

/// `PUNKTFUNK_SHOT_SCENE`, when set, selects a scripted host-free scene for CI screenshots.
pub fn shot_scene() -> Option<String> {
    std::env::var("PUNKTFUNK_SHOT_SCENE")
        .ok()
        .filter(|s| !s.is_empty())
}

/// `PUNKTFUNK_SHOT_SIZE=WxH`: the window size a scene opens at, for the narrow layouts.
pub fn shot_size() -> Option<(i32, i32)> {
    shot_scene()?;
    let size = std::env::var("PUNKTFUNK_SHOT_SIZE").ok()?;
    let (w, h) = size.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Render one mock-populated, host-free scene over the already-presented window, then
/// print `PF_SHOT_READY` once it has settled. When `PUNKTFUNK_SHOT_OUT=/path.png` is set
/// the app CAPTURES ITSELF (widget snapshot → gsk render → PNG) — no Xvfb/ImageMagick
/// needed.
pub fn run_shot(ctx: &ShotCtx, scene: &str) {
    let sender = &ctx.sender;
    let mock_advert =
        |key: &str, name: &str, addr: &str, fp: &str| crate::discovery::DiscoveredHost {
            key: key.to_string(),
            fullname: format!("{key}._punktfunk._udp.local."),
            name: name.to_string(),
            addr: addr.to_string(),
            port: 9777,
            fp_hex: fp.to_string(),
            pq_hex: String::new(),
            pair: "required".to_string(),
            mgmt_port: None,
            mac: Vec::new(),
            os: "linux/arch/steamos".to_string(),
            wire: Vec::new(),
        };
    // A plausible host for the trust/pair dialogs (fp_hex = 64 hex chars).
    let mock_req = || ConnectRequest {
        host: HostTarget::advert(&mock_advert(
            "living-room",
            "Living Room PC",
            "192.168.1.42",
            "9f8e7d6c5b4a39281706f5e4d3c2b1a0998877665544332211ffeeddccbbaa00",
        )),
        pair_optional: true,
        ..ConnectRequest::default()
    };

    // What the self-capture renders: the main window, its dialogs included.
    let target: gtk::Widget = ctx.window.clone().upcast();
    let hosts = &ctx.hosts;
    match scene {
        // Saved hosts come from the seeded known-hosts store; on top, inject synthetic
        // adverts through the same path the mDNS stream feeds.
        "hosts" | "02-hosts" => {
            let _ = hosts.send(HostsMsg::Discovery(Resolved(mock_advert(
                "mock-online",
                "Living Room PC",
                "192.168.1.42",
                "9f8e7d6c5b4a39281706f5e4d3c2b1a0998877665544332211ffeeddccbbaa00",
            ))));
            let _ = hosts.send(HostsMsg::Discovery(Resolved(mock_advert(
                "mock-new",
                "steamdeck",
                "192.168.1.77",
                "00aabbccddeeff112233445566778899a0b1c2d3e4f5061728394a5b6c7d8e9f",
            ))));
            let _ = hosts.send(HostsMsg::Probed(mock_online(ctx)));
        }
        // The first saved host's page, its host answering.
        "host" | "09-host" => {
            let _ = hosts.send(HostsMsg::Probed(mock_online(ctx)));
            if let Some(k) = ctx.store.hosts().hosts.first() {
                let _ = hosts.send(HostsMsg::Act(crate::hosts::Act::Details(
                    crate::hosts::HostRef::of(k),
                )));
            }
        }
        // The first saved host's speed test, on the canned burst.
        "speed" => {
            if let Some(k) = ctx.store.hosts().hosts.first() {
                sender.input(crate::app::AppMsg::SpeedTest(ConnectRequest {
                    host: HostTarget::from(k),
                    ..ConnectRequest::default()
                }));
            }
        }
        // A stream from the first saved host: its card and the window's banner.
        "streaming" => {
            let _ = hosts.send(HostsMsg::Probed(mock_online(ctx)));
            if let Some(k) = ctx.store.hosts().hosts.first() {
                let phase = Some(crate::hosts::Phase::Streaming);
                let _ = hosts.send(HostsMsg::SetSession(k.card_key(), phase));
            }
        }
        "about" | "08-about" => {
            crate::settings::show_about(&ctx.window);
        }
        "settings" | "03-settings" => {
            // Mock devices so the shot shows the probe-dependent pickers populated.
            let dev = |name: &str, description: &str| pf_client_core::audio::AudioDevice {
                name: name.to_string(),
                description: description.to_string(),
            };
            let probes = crate::settings::DeviceProbes {
                adapters: vec![
                    "NVIDIA GeForce RTX 4070".to_string(),
                    "AMD Radeon 780M".to_string(),
                ],
                speakers: vec![dev("alsa_output.mock-hdmi", "HDMI / DisplayPort Audio")],
                mics: vec![dev("alsa_input.mock-usb", "USB Microphone Analog Stereo")],
            };
            // `PUNKTFUNK_SHOT_SETTINGS_SCOPE=<preset id|name>` captures the dialog in
            // PRESET scope — the second half of the settings surface (design
            // client-settings-profiles.md §5.1), where only presetable rows render.
            let scope = std::env::var("PUNKTFUNK_SHOT_SETTINGS_SCOPE")
                .ok()
                .filter(|v| !v.is_empty())
                .and_then(|reference| {
                    ctx.store
                        .presets()
                        .resolve(&reference)
                        .0
                        .map(|p| crate::settings::Scope::Preset(p.id.clone()))
                })
                .unwrap_or(crate::settings::Scope::Defaults);
            let dialog = crate::settings::show_scoped(
                &ctx.window,
                ctx.store.clone(),
                &ctx.gamepad,
                &probes,
                scope,
                |_| {},
                || {},
            );
            // Optional page for the capture (general/display/input/audio/controllers);
            // the dialog opens on General otherwise.
            if let Ok(page) = std::env::var("PUNKTFUNK_SHOT_SETTINGS_PAGE") {
                if !page.is_empty() {
                    use adw::prelude::PreferencesDialogExt as _;
                    dialog.set_visible_page_name(&page);
                }
            }
        }
        "trust" | "04-trust" => crate::app::gate::tofu_dialog(&ctx.window, sender, mock_req()),
        "pair" | "05-pair" => {
            crate::app::gate::pin_dialog(&ctx.window, sender, ctx.identity.clone(), mock_req())
        }
        "join-connecting" => {
            let slot = crate::app::gate::WaitingSlot::default();
            let host = mock_req().host;
            crate::app::gate::present_connecting(&ctx.window, &slot, &host.name, || {});
        }
        // The wait for the operator of a host joined through an invite, and of a saved one.
        "join-code" | "approval" => {
            let mut host = mock_req().host;
            if scene == "join-code" {
                host.invite = Some(Box::new(crate::trust::HostInvite {
                    server: "invite.example".into(),
                    code: [0; 20],
                    pq: [0; 32],
                    rejoin: None,
                    ended: false,
                }));
            }
            let slot = crate::app::gate::WaitingSlot::default();
            // The window takes its first focus after this callback, and that clears the one a
            // dialog presented before it asks for.
            let (window, code) = (ctx.window.clone(), "4F2A 91C3 07BE D512".to_string());
            glib::idle_add_local_once(move || {
                crate::app::gate::present_waiting(&window, &slot, &host, Some(code), || {});
            });
        }
        "nvidia-driver" => crate::app::driver::present_missing(&ctx.window, "535.161.07"),
        "addhost" | "06-addhost" => {
            let _ = hosts.send(HostsMsg::ShowAddHost);
        }
        "shortcuts" | "07-shortcuts" => {
            let dialog = crate::app::shortcuts_dialog(&ctx.store.settings());
            adw::prelude::AdwDialogExt::present(&dialog, Some(&ctx.window));
        }
        // The Library on the first shelf with injected titles: mixed stores for the badge
        // set, a launcher, placeholders, and one solid-colour texture standing in for a poster.
        "library" | "08-library" => {
            let (games, art) = mock_library();
            ctx.views.set_visible_child_name("library");
            let _ = ctx
                .library
                .send(crate::library::LibraryMsg::Mock(games, art));
        }
        // The details of the mock title that has a poster.
        "title" => {
            let (games, art) = mock_library();
            ctx.views.set_visible_child_name("library");
            for msg in [
                crate::library::LibraryMsg::Mock(games, art),
                crate::library::LibraryMsg::Details("steam:570".into()),
            ] {
                let _ = ctx.library.send(msg);
            }
        }
        // A 10 000-title shelf scrolled top to bottom a page a frame; prints `PF_BENCH`.
        "library-bench" => {
            ctx.views.set_visible_child_name("library");
            let n = std::env::var("PUNKTFUNK_BENCH_TITLES")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(10_000);
            let games = bench_library(n);
            let _ = ctx
                .library
                .send(crate::library::LibraryMsg::Mock(games, Vec::new()));
            let (window, views) = (ctx.window.clone(), ctx.views.clone());
            glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
                bench_scroll(&window, &views)
            });
        }
        other => tracing::warn!("unknown PUNKTFUNK_SHOT_SCENE={other:?}; showing hosts only"),
    }

    let settle_ms = std::env::var("PUNKTFUNK_SHOT_SETTLE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(900);
    let scene = scene.to_string();
    glib::timeout_add_local_once(std::time::Duration::from_millis(settle_ms), move || {
        use std::io::Write as _;
        // Self-capture of the dialog scenes (trust/pair/settings/addhost) needs a GL
        // renderer: `WidgetPaintable(window)` under the cairo software renderer doesn't
        // composite the `AdwDialog` overlay layer (the dialog IS presented — the
        // page-content scenes capture fine either way; CI uses GL or the X11 root-grab).
        let self_capture = std::env::var("PUNKTFUNK_SHOT_OUT")
            .ok()
            .filter(|p| !p.is_empty());
        if let Some(out) = &self_capture {
            if let Err(e) = save_png(&target, out) {
                eprintln!("PF_SHOT_ERROR scene={scene}: {e:#}");
            }
        }
        println!("PF_SHOT_READY scene={scene}");
        let _ = std::io::stdout().flush();
        // Self-capture mode: the shot is on disk — exit so back-to-back scene runs
        // don't stack windows on a live desktop.
        if self_capture.is_some() {
            std::process::exit(0);
        }
    });
}

/// A probe sweep that found the first saved host, the rest asleep.
fn mock_online(ctx: &ShotCtx) -> pf_client_core::trust::Presence {
    let first = ctx.store.hosts().hosts.first().map(|k| k.card_key());
    pf_client_core::trust::Presence::as_if_swept(first)
}

/// The mock game set for the `library` scene: mixed stores exercising the badge set,
/// plus one solid-colour poster texture.
fn mock_library() -> (
    Vec<pf_client_core::library::GameEntry>,
    Vec<(String, gtk::gdk::Texture)>,
) {
    let game =
        |id: &str, store: &str, title: &str, played: u64| pf_client_core::library::GameEntry {
            install: None,
            overrides: None,
            id: id.to_string(),
            store: store.to_string(),
            title: title.to_string(),
            art: pf_client_core::library::Artwork::default(),
            platform: None,
            developer: None,
            release_year: None,
            genres: Vec::new(),
            description: None,
            players: None,
            age_ratings: Vec::new(),
            role: None,
            icon: None,
            first_seen_unix_ms: None,
            stats: (played > 0).then_some(pf_client_core::library::GameStats {
                last_played_unix_ms: 1_700_000_000_000 + played * 3_600_000,
                play_time_ms: played * 3_600_000,
                last_run_ms: 0,
                launch_count: 1,
            }),
        };
    let games = vec![
        pf_client_core::library::GameEntry {
            install: None,
            overrides: None,
            role: Some("launcher".into()),
            icon: Some("steam".into()),
            ..game("steam:bigpicture", "steam", "Steam", 0)
        },
        game("steam:570", "steam", "Dota 2", 30),
        game("steam:1091500", "steam", "Cyberpunk 2077", 12),
        game("custom:emu-1", "custom", "RetroArch", 0),
        game("heroic:fortnite", "heroic", "Fortnite", 0),
        game("gog:witcher3", "gog", "The Witcher 3", 5),
        game("lutris:osu", "lutris", "osu!", 0),
        game("steam:1145360", "steam", "Hades", 0),
        game("steam:504230", "steam", "Celeste", 0),
    ];
    let art = vec![(
        "steam:570".to_string(),
        solid_texture(300, 450, 0x35, 0x84, 0xe4),
    )];
    (games, art)
}

/// `n` titles across the stores, a few played, five of them launchers.
fn bench_library(n: usize) -> Vec<pf_client_core::library::GameEntry> {
    const WORDS: &[&str] = &[
        "Crimson", "Hollow", "Star", "Iron", "Silent", "Neon", "Ancient", "Frozen", "Wild", "Last",
        "Broken", "Golden", "Shadow", "Echo", "Solar", "Rogue", "Arcane", "Quiet",
    ];
    const STORES: &[&str] = &["steam", "gog", "epic", "heroic", "lutris", "custom"];
    (0..n)
        .map(|i| pf_client_core::library::GameEntry {
            install: None,
            overrides: None,
            id: format!("bench:{i}"),
            store: STORES[i % STORES.len()].to_string(),
            title: format!(
                "{} {} {i}",
                WORDS[i % WORDS.len()],
                WORDS[(i / 7) % WORDS.len()]
            ),
            art: pf_client_core::library::Artwork::default(),
            platform: Some(["PC", "SNES", "PS2", "Switch"][i % 4].to_string()),
            developer: None,
            release_year: None,
            genres: Vec::new(),
            description: None,
            players: None,
            age_ratings: Vec::new(),
            role: (i < 5).then(|| "launcher".to_string()),
            icon: None,
            first_seen_unix_ms: None,
            stats: (i % 50 == 0).then(|| pf_client_core::library::GameStats {
                last_played_unix_ms: 1_700_000_000_000 + i as u64,
                play_time_ms: i as u64 * 1000,
                last_run_ms: 0,
                launch_count: 1,
            }),
        })
        .collect()
}

/// Scroll the Library's list a page a frame to the bottom, timing each frame's layout (where
/// rows bind) and the whole frame, then print them with the process's resident memory.
fn bench_scroll(window: &adw::ApplicationWindow, views: &adw::ViewStack) {
    use std::cell::{Cell, RefCell};
    use std::time::Instant;
    // The first scrolled window in the page is the rows'; the bands sit inside it.
    fn find_list(w: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
        if let Some(l) = w.downcast_ref::<gtk::ScrolledWindow>() {
            return Some(l.clone());
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            if let Some(hit) = find_list(&c) {
                return Some(hit);
            }
            child = c.next_sibling();
        }
        None
    }
    let (Some(page), Some(clock)) = (views.child_by_name("library"), window.frame_clock()) else {
        return;
    };
    let Some(list) = find_list(&page) else { return };
    let adj = list.vadjustment();
    let start: Rc<Cell<Option<Instant>>> = Rc::default();
    let layout: Rc<RefCell<Vec<f64>>> = Rc::default();
    let frame: Rc<RefCell<Vec<f64>>> = Rc::default();
    {
        let start = start.clone();
        clock.connect_update(move |_| start.set(Some(Instant::now())));
    }
    {
        let (start, layout) = (start.clone(), layout.clone());
        clock.connect_layout(move |_| {
            if let Some(t) = start.get() {
                layout.borrow_mut().push(t.elapsed().as_secs_f64() * 1000.0);
            }
        });
    }
    {
        let (start, frame) = (start.clone(), frame.clone());
        clock.connect_after_paint(move |_| {
            if let Some(t) = start.take() {
                frame.borrow_mut().push(t.elapsed().as_secs_f64() * 1000.0);
            }
        });
    }
    let wall = Instant::now();
    let rows = adj.upper() as i64;
    list.add_tick_callback(move |_, _| {
        let step = std::env::var("PUNKTFUNK_BENCH_STEP")
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(adj.page_size());
        let next = adj.value() + step;
        if next < adj.upper() - adj.page_size() {
            adj.set_value(next);
            return glib::ControlFlow::Continue;
        }
        let stats = |v: &[f64]| {
            let mut s = v.to_vec();
            s.sort_by(f64::total_cmp);
            let at = |q: f64| {
                s.get(((s.len() as f64 - 1.0) * q) as usize)
                    .copied()
                    .unwrap_or(0.0)
            };
            let mean = s.iter().sum::<f64>() / s.len().max(1) as f64;
            format!(
                "mean={mean:.1} p50={:.1} p95={:.1} max={:.1}",
                at(0.5),
                at(0.95),
                at(1.0)
            )
        };
        let rss = std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("VmRSS"))
                    .map(str::to_string)
            })
            .unwrap_or_default();
        println!(
            "PF_BENCH height_px={rows} frames={} wall_s={:.1} layout_ms[{}] frame_ms[{}] {rss}",
            frame.borrow().len(),
            wall.elapsed().as_secs_f64(),
            stats(&layout.borrow()),
            stats(&frame.borrow()),
        );
        glib::ControlFlow::Break
    });
}

/// A WxH single-colour RGBA texture — the `library` scene's stand-in for a fetched poster.
fn solid_texture(w: i32, h: i32, r: u8, g: u8, b: u8) -> gtk::gdk::Texture {
    let px = [r, g, b, 0xff].repeat((w * h) as usize);
    gtk::gdk::MemoryTexture::new(
        w,
        h,
        gtk::gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_owned(px),
        (w * 4) as usize,
    )
    .upcast()
}

/// Snapshot `widget` (the whole window, dialogs included) into a PNG: WidgetPaintable →
/// `gtk::Snapshot` → the realized native's gsk renderer → `GdkTexture::save_to_png`.
fn save_png(widget: &gtk::Widget, path: &str) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let (w, h) = (widget.width(), widget.height());
    anyhow::ensure!(w > 0 && h > 0, "widget not laid out yet ({w}x{h})");
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
    let node = snapshot.to_node().context("empty snapshot")?;
    let renderer = widget
        .native()
        .context("widget not realized")?
        .renderer()
        .context("no gsk renderer")?;
    let texture = renderer.render_texture(node, None);
    texture
        .save_to_png(path)
        .with_context(|| format!("save {path}"))?;
    Ok(())
}
