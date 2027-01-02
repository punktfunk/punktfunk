//! The shared console as this title's menu. Hands a launch or a quit back as a [`UiOutcome`],
//! reloading the settings document on every entry.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use pf_client_core::console::{OverlayAction, SessionPhase};
use pf_client_core::menu_nav::{MenuEvent, PadInfo};
use pf_console_ui::{
    Console, ConsoleEntry, ConsoleHandles, ConsoleOptions, Device, InputSource, Viewport,
};
use punktfunk_core::config::{GamepadPref, Mode};

use super::connect::{self, ConnectOutcome, Launch, Started};
use super::cues::{speaker_gain, Cues};
use super::keys::MenuKeys;
use super::pads::{pad_id, resolve_kind, MenuPads};
use super::{testrun, App, UiOutcome, SUSPENDED};
use crate::core::model::GamepadType;
use crate::core::perf::{ArtSnapshot, Perf};
use crate::core::settings::ConsoleSettings;
use crate::platform::{KeyMouse, PadKind, PadSample};
use crate::service::{Browse, Client, Service};
use crate::services::discovery::Discovery;
use crate::services::join::{join_with_timeout, SHUTDOWN_JOIN_TIMEOUT};
use crate::services::store::console::ConsoleStore;
use crate::services::store::{self, StateWriter};

/// Where the title opens: Start in's screen on the default host, the shared rule.
fn start_entry(service: &Service, store: &ConsoleStore) -> ConsoleEntry {
    use pf_client_core::start::{start_screen_logged, Start};
    use pf_console_ui::SettingsStore as _;
    let start = start_screen_logged(&store.snapshot().settings, &store.known_hosts(), "console");
    match (
        start,
        start.host_index().and_then(|i| service.saved_row_at(i)),
    ) {
        (Start::Library(_), Some(row)) => ConsoleEntry::Library(Box::new(row)),
        (Start::Stream(_), Some(row)) => ConsoleEntry::Stream(Box::new(row)),
        _ => ConsoleEntry::Home,
    }
}

/// The console's output as a stream mode at its exact rate, for a "Native" pick.
pub(super) fn native_mode(app: &App) -> Mode {
    let (width, height) = app.display.size();
    Mode::exact(width, height, app.display.refresh().0)
}

/// Runs the console until it commits a launch or asks to leave. After a launch it opens on the
/// library of `played`, the host launched on; at start, where Start in and the default host
/// say. Quit sends the exit action of `streamed`, the last host a connect reached.
pub(super) fn run(
    app: &mut App,
    notice: Option<String>,
    played: Option<[u8; 32]>,
    streamed: Option<[u8; 32]>,
) -> Result<UiOutcome> {
    let state = store::load();
    let writer = Arc::new(StateWriter::spawn(state.clone()));
    let store = Arc::new(ConsoleStore::new(state, writer));
    let handles = ConsoleHandles::new();
    let client = Client {
        device_name: app.title.name.into(),
        build: format!("{} {}", app.title.app, app.title.build),
        notices: app.title.notices,
        // The speed test's dial offers no video caps.
        video_caps: 0,
        browse: Discovery::start().map(|found| Box::new(found) as Box<dyn Browse>),
    };
    let mut service = Service::new(handles.clone(), store.clone(), app.identity.clone(), client);
    service.pairings = app.pairings.clone();
    let caps = crate::core::caps::video_caps();
    let opts = ConsoleOptions {
        device: Device {
            platform: app.title.shell,
            name: app.title.name.into(),
            // Core reports it once a host holds a request.
            code: None,
            // A tester names the build by its pins, so About shows them.
            version: app.title.build.clone(),
            system_keyboard: false,
            tv: true,
            spatial: false,
            fallback_ui: false,
            pyrowave_ok: caps.pyrowave,
            av1_ok: false,
            // The console reports no headroom figure; the display's HDR bit gates the row.
            hdr_no_headroom: false,
            screen: None,
            // `Service` answers no `SetHidden` or `FetchHidden`, so no title offers Hide for me.
            hides: false,
            ..Device::default()
        },
        store: Some(store.clone()),
        gpu_cache_bytes: pf_console_ui::DEFAULT_GPU_CACHE_BYTES,
        // The host's profile picker: `Service` answers its list, picture, wake and pick.
        profiles: true,
        // `Service` has no password prompt, so a locked profile is dialled as it stands.
        prompts_unlock: false,
        languages: app.device.languages.clone(),
    };
    let scripted = app.test_run.as_ref().and_then(|run| {
        let host = run.host.as_deref()?;
        if let (None, Some(pin)) = (service.row_for(host, run.port), &run.pin) {
            let port = run.port.unwrap_or(pf_client_core::deeplink::DEFAULT_PORT);
            if let Err(e) = service.pair_now(host, port, pin, &opts.device.name) {
                tracing::warn!("test run: pairing with {host}:{port} failed: {e}");
            }
        }
        if let Some(mgmt) = run.mgmt_port {
            service.set_mgmt_port(host, run.port, mgmt);
        }
        let row = service.row_for(host, run.port);
        if row.is_none() {
            tracing::warn!("test run: {host} is not a paired host here");
        }
        // The menu scenario names a host to pair with or reach, not to stream from.
        row.filter(|_| run.scenario == testrun::Scenario::Stream)
    });
    let entry = match (scripted, played) {
        (Some(row), _) => ConsoleEntry::Stream(Box::new(row)),
        (None, Some(name)) => service.row_named(name).map_or(ConsoleEntry::Home, |row| {
            ConsoleEntry::Library(Box::new(row))
        }),
        // A test run opens where its scenario says, never on a stream Start in raises.
        (None, None) if app.test_run.is_some() => ConsoleEntry::Home,
        (None, None) => start_entry(&service, &store),
    };
    let built = Instant::now();
    let read = super::system_faces(&app.device.fonts);
    let faces = super::fallback_faces(app.lifecycle.as_ref(), &read);
    let mut console = Console::new(opts, entry, &handles)
        .context("console shell")?
        .with_fallback_fonts(&faces)
        .context("system fonts")?;
    let (sounds, sounds_thread) = super::sounds::on_main(app.media.audio.clone());
    console.play_sounds_on(sounds);
    tracing::info!(
        "console: built with {} system faces in {} ms",
        faces.len(),
        built.elapsed().as_millis()
    );
    drop(faces);
    let ui_viewport = |app: &App| {
        let (w, h) = app.display.ui_size();
        Viewport::plain(w, h)
    };
    let mut viewport = ui_viewport(app);
    let warm = Instant::now();
    app.display.frame(&mut |canvas| {
        // One flush for the whole tour; flush per frame if the console's memory peaks there.
        console.warm_up(canvas, &viewport, |_| {});
    })?;
    tracing::info!(
        "console: warmed the tabs in {} ms",
        warm.elapsed().as_millis()
    );
    if let Some(notice) = notice {
        handles.console.set_notice(notice);
    }
    app.display.set_stream(false, crate::platform::Fit::Contain);

    let mut perf = Perf::new();
    let mut menu_pads = MenuPads::new(app.title.face);
    let mut menu_keys = MenuKeys::default();
    let mut cues = Cues::new(app.media.audio.clone());
    let speaker =
        |pad: Option<&PadSample>| pad.map_or(0.0, |p| store.with(|s| speaker_gain(&s.settings, p)));
    let mut batch: Vec<PadSample> = Vec::new();
    let mut keys: Vec<KeyMouse> = Vec::new();
    let mut infos: Vec<PadInfo> = Vec::new();
    let mut menu_out: Vec<MenuEvent> = Vec::new();
    let mut connect: Option<Started> = None;
    let mut frames: u64 = 0;
    let mut native = native_mode(app);
    let period = Duration::from_nanos(app.display.refresh().period_ns());

    let outcome = 'ui: loop {
        let frame_start = Instant::now();
        app.system_events();
        // Read after the frame that resized the display, not at the dock event a frame earlier.
        if native_mode(app) != native {
            viewport = ui_viewport(app);
            native = native_mode(app);
        }

        batch.clear();
        if let Some(pads) = app.pads.as_mut() {
            pads.poll(&mut batch);
            pads.keys(&mut keys);
        }
        if let Some(scripted) = app.test_run.as_ref().and_then(testrun::TestRun::pad_sample) {
            batch.insert(0, scripted);
        }
        menu_out.clear();
        if let Some(state) = menu_pads.poll(
            &batch,
            service.pad_test(),
            service.tested_pad(),
            Instant::now(),
            &mut menu_out,
        ) {
            handles.console.set_pad_test(state);
        }
        for ev in menu_out.drain(..) {
            let feel = console.menu(ev, InputSource::Pad);
            if let (Some(feel), Some(pads)) = (feel, app.pads.as_mut()) {
                let pad = menu_pads.acted(&batch);
                cues.play(pads.as_mut(), pad, &feel, speaker(pad), Instant::now());
            }
        }
        for ev in keys.drain(..) {
            menu_keys.step(ev, &mut console);
        }

        service.tick();

        if let Some(pads) = app.pads.as_mut() {
            while let Some(feel) = console.take_feel() {
                let pad = menu_pads.acted(&batch);
                cues.play(pads.as_mut(), pad, &feel, speaker(pad), Instant::now());
            }
            cues.tick(pads.as_mut(), Instant::now());
        }

        while let Some(action) = console.take_action() {
            match action {
                OverlayAction::Launch {
                    addr,
                    port,
                    fp_hex,
                    launch,
                    title,
                    preset,
                    profile,
                    take_over,
                } => {
                    if SUSPENDED.load(std::sync::atomic::Ordering::Relaxed) {
                        continue;
                    }
                    let overrides = launch
                        .as_deref()
                        .and_then(|id| service.game_overrides(&fp_hex, id));
                    let want = Launch {
                        advert_pq: service.advertised_pq(&fp_hex),
                        addr,
                        port,
                        fp_hex,
                        launch,
                        title,
                        preset,
                        profile,
                        take_over,
                        overrides,
                    };
                    let what = format!("{} on {}:{}", want.title, want.addr, want.port);
                    let overlay = app.test_run.as_ref().and_then(|run| run.settings.as_ref());
                    let pad = batch.first().map(|s| s.kind);
                    // Drops what an ended or cancelled session published after its stream left.
                    app.display.set_stream(false, crate::platform::Fit::Contain);
                    match connect::start(&store, app, want, native, overlay, pad) {
                        Ok(started) => {
                            tracing::info!("console: launching {what}");
                            console.session_phase(SessionPhase::Connecting);
                            connect = Some(started);
                        }
                        Err(e) => {
                            tracing::warn!("console: launch refused: {e:#}");
                            handles.console.set_notice(
                                pf_l10n::client::dial_stream_start_failed().to_string(),
                            );
                        }
                    }
                }
                OverlayAction::CancelConnect => {
                    if connect.take().is_some() {
                        tracing::info!("console: connect cancelled");
                        console.session_phase(SessionPhase::Ended(
                            pf_client_core::connect::ConnectOutcome::Cancelled,
                        ));
                    }
                }
                OverlayAction::Quit => {
                    tracing::info!("console: quit");
                    break 'ui UiOutcome::Quit(connect::exit_plan(&service, streamed));
                }
                // No clipboard, no launcher files, and the stream shows by leaving this loop.
                OverlayAction::ShowStream
                | OverlayAction::CopyText(_)
                | OverlayAction::PinShortcut { .. }
                | OverlayAction::SaveLauncherFile { .. }
                | OverlayAction::SaveLauncherFiles { .. } => {}
            }
        }

        if let Some(code) = connect.as_ref().and_then(|(h, ..)| h.take_pending()) {
            console.session_phase(SessionPhase::AwaitingApproval(&code));
        }
        if connect.as_ref().is_some_and(|(h, ..)| h.is_finished()) {
            let (handle, mut target, settings) = connect.take().expect("just checked");
            let (connected, pin) = handle.join();
            // Kept through this menu's writer, which flushes before the stream can save: the
            // host may already hold this pin.
            if let Some(pin) = pin {
                store.edit(|state| state.keep_pq_pin(&target.fingerprint, Some(pin)));
                target.pq = Some(pin);
            }
            if connected.is_ok() {
                service.connected(target.fingerprint);
            }
            break 'ui UiOutcome::Launch(Box::new(ConnectOutcome {
                connected,
                target,
                settings,
            }));
        }

        let idled = if console.idle() {
            std::thread::sleep(period);
            period
        } else {
            Duration::ZERO
        };
        let stored_kind = store.with(|s| s.settings.gamepad_type());
        let label = pad_label(&batch);
        let pad_pref = label.map(|_| legend_pref(shown_kind(stored_kind, &batch).to_core()));
        infos.clear();
        infos.extend(pad_infos(&batch, stored_kind));
        // The cost excludes the vblank wait: `frame` blocks on the swapchain.
        let before_draw = frame_start.elapsed().saturating_sub(idled);
        let mut drew = Duration::ZERO;
        app.display.frame(&mut |canvas| {
            let t = Instant::now();
            console.frame(canvas, &viewport, label, pad_pref, &infos);
            drew = t.elapsed();
        })?;
        frames += 1;
        if let Some(report) = perf.frame(before_draw + drew, art_snapshot()) {
            tracing::info!("{}{}", report.line(), app.clocks_suffix());
        }
        if let Some(done) = testrun::menu_step(app, frames) {
            break 'ui done;
        }
    };
    // The session opens the same outputs, so the menu's close first.
    drop(console);
    if let Some(pads) = app.pads.as_mut() {
        cues.stop(pads.as_mut());
    }
    if let Some(thread) = sounds_thread {
        join_with_timeout(thread, SHUTDOWN_JOIN_TIMEOUT, "menu sounds", || ());
    }

    if let Some(report) = perf.finish(art_snapshot()) {
        tracing::info!("{}", report.line());
    }
    service.stop();
    Ok(outcome)
}

/// The pad chip's label: the first pad's kind, or `None` with no pad in hand.
fn pad_label(batch: &[PadSample]) -> Option<&'static str> {
    batch.first().map(|s| match s.kind {
        PadKind::JoyConPair => "Joy-Con",
        PadKind::JoyConLeft => "Joy-Con (L)",
        PadKind::JoyConRight => "Joy-Con (R)",
        PadKind::SwitchPro => "Pro Controller",
        PadKind::DualSense => "DualSense",
        PadKind::DualSenseEdge => "DualSense Edge",
        PadKind::Other => pf_l10n::console::console_pad_fallback_name(),
    })
}

/// The kind the shell draws: the stored pick, or the pad itself on Automatic.
fn shown_kind(stored: GamepadType, batch: &[PadSample]) -> GamepadType {
    batch
        .first()
        .map_or(stored, |s| resolve_kind(stored, s.kind))
}

/// The legend's pad family. This app sends a pad's buttons by their labels already, so a
/// family whose A is east shows the letters legend: the shell reads that one as sent, and
/// would trade the buttons of the other again.
fn legend_pref(pref: GamepadPref) -> GamepadPref {
    match pf_console_ui::glyphs::GlyphStyle::from_pref(Some(pref)).a_is_east() {
        true => GamepadPref::XboxOne,
        false => pref,
    }
}

fn pad_infos(batch: &[PadSample], stored: GamepadType) -> impl Iterator<Item = PadInfo> + '_ {
    batch.iter().map(move |s| PadInfo {
        name: pad_label(std::slice::from_ref(s))
            .unwrap_or_else(pf_l10n::console::console_pad_fallback_name)
            .into(),
        key: pad_id(s),
        pref: shown_kind(stored, std::slice::from_ref(s)).to_core(),
        steam_virtual: false,
        battery: None,
        detail: pf_l10n::console::console_pad_player(s.slot + 1),
        forwarded: true,
        rumble: true,
        // No pad audio lane here.
        audio: false,
        id: pad_id(s),
        // The system numbers its players by slot.
        number: Some(s.slot + 1),
        ..Default::default()
    })
}

fn art_snapshot() -> ArtSnapshot {
    let a = pf_console_ui::art_stats();
    ArtSnapshot {
        decoded: a.decoded,
        total_us: a.total_us,
        max_us: a.max_us,
        native_scaled: a.native_scaled,
    }
}
