//! `--browse [host[:port]]` — the console shell. Bare `--browse` opens where the
//! start-screen setting says, by default the host list (discovery, pairing, settings, wake —
//! the whole couch flow); with a paired target it opens straight into that host's library
//! (the Decky per-host launch), B backing out to the list in one press; an unpaired one
//! lands on the list. A launches in the SAME window (no gamescope window handoff — the
//! whole point of one process), the session's end returns to the console, B at the root
//! quits to Gaming Mode.
//!
//! This file is the console's SERVICE side: the shell (pf-console-ui) renders and
//! raises [`ConsoleCmd`]s; worker threads here run everything that blocks — mDNS
//! discovery, reachability probes, the SPAKE2 pairing ceremony, wake-on-LAN loops,
//! library fetches, known-hosts persistence — and write results into the shared
//! models. `PUNKTFUNK_FAKE_LIBRARY=<file.json>` feeds canned entries with no host
//! (portrait paths starting with `/` load from disk), the GPU-only dev path.

// Windows counts `Instant` from boot, so `now - 60 s` panics in a console started at log-in.
#![warn(clippy::unchecked_time_subtraction)]

use crate::session_main::{
    arg_flag, arg_value, connect_timeout, fullscreen_mode, note_connected, pad_session_setup,
    parse_host_port, session_params, stats_tier, window_pos,
};
use pf_client_core::connect::{CardKey, HostTarget};
use pf_client_core::gamepad::{is_steam_deck, GamepadService, PadReading};
use pf_client_core::library::ShelfStep;
use pf_client_core::orchestrate::{self, emit, exit, SessionLine, WakeOutcome};
use pf_client_core::session::Join;
use pf_client_core::sides::SideId;
use pf_client_core::{discovery, hide, host_list, library, presets, profiles, start, trust};
use pf_console_ui::{
    ConsoleCmd, ConsoleEntry, ConsoleHandles, ConsoleOptions, ConsoleShared, HiddenAnswer,
    HideAnswer, HostRow, LibraryGame, LibraryPhase, LibraryShared, PadSessionPhase, PadTestState,
    PairPhase, PairStatus, ProfilesAnswer, RequestKey, SeatWake, SkiaOverlay, SpeedPhase,
    WakeStatus,
};
use pf_presenter::overlay::OverlayAction;
use pf_presenter::ActionOutcome;
use pictures::Pictures;
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Where the console opens, and what it seeds.
struct Entry {
    entry: ConsoleEntry,
    /// The window title's host, when a target named one.
    label: Option<String>,
    /// A target the store does not know, listed until the store or an advert covers it.
    seed: Option<HostRow>,
}

/// An explicit target wins: paired, it opens straight into its library; unpaired or unknown,
/// it lands on Home seeded into the list (one A from pairing). A bare launch asks the
/// start-screen policy, reading `settings` only then. The fake-library hook fabricates a
/// paired host with no network, and beats the policy too.
fn console_entry(
    target: Option<&str>,
    known: &trust::KnownHosts,
    fake: bool,
    settings: impl FnOnce() -> trust::Settings,
) -> Entry {
    match target {
        Some(target) => {
            let (addr, port) = parse_host_port(target);
            // `find_by_addr`, not a scan: a pinned record beats a placeholder saved at the
            // same address, and an address can carry more than one identity.
            let k = known.find_by_addr(&addr, port);
            let mut row = seed_row(k, &addr, port);
            row.paired |= fake;
            let label = Some(row.name.clone());
            let seed = k.is_none().then(|| row.clone());
            let entry = if row.paired {
                ConsoleEntry::Library(Box::new(row))
            } else {
                ConsoleEntry::Home
            };
            Entry { entry, label, seed }
        }
        None if fake => Entry {
            entry: ConsoleEntry::Library(Box::new(fake_host_row())),
            label: None,
            seed: None,
        },
        None => {
            let settings = settings();
            let row = |i: usize| {
                let k = &known.hosts[i];
                Box::new(seed_row(Some(k), &k.addr, k.port))
            };
            let entry = match start::start_screen_logged(&settings, known, "console") {
                start::Start::Hosts => ConsoleEntry::Home,
                start::Start::Library(i) => ConsoleEntry::Library(row(i)),
                start::Start::Stream(i) => ConsoleEntry::Stream(row(i)),
            };
            Entry {
                entry,
                label: None,
                seed: None,
            }
        }
    }
}

/// What the launch handler holds across actions: the client identity for the session,
/// `--all-screens`, and the model of the console that raises the actions, which holds a
/// launch's profile unlock.
struct Launcher {
    identity: (String, String),
    all_screens: bool,
    /// Each side's console, the first side's first. The overlay adds and removes a side's.
    consoles: SideConsoles,
}

/// Each side's console model, shared by the launcher and the overlay's console hook.
type SideConsoles = std::rc::Rc<std::cell::RefCell<Vec<(SideId, ConsoleShared)>>>;

impl Launcher {
    /// One overlay action from `side`'s console. A launch becomes the session's params, re-resolved from the
    /// settings and the host's preset binding each time, with the unlock the console's password
    /// prompt left for it. A launch to this device's own host is refused: there is nothing to
    /// stream, and a host this process never asked is asked first, blocking for at most
    /// [`trust::local::LOOK_TIMEOUT`]. The run-loop-side and Android-only actions are handled
    /// there, listed so adding an action to the enum keeps failing loudly here instead of
    /// falling into a wildcard that silently drops it.
    #[allow(clippy::too_many_arguments)]
    fn act(
        &self,
        side: SideId,
        action: OverlayAction,
        gamepad: &pf_client_core::gamepad::GamepadService,
        native: punktfunk_core::config::Mode,
        hdr: Option<punktfunk_core::quic::HdrMeta>,
        force_software: Arc<AtomicBool>,
        vulkan: Option<pf_client_core::video::VulkanDecodeDevice>,
    ) -> ActionOutcome {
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
                let consoles = self.consoles.borrow();
                let console = (consoles.iter())
                    .find(|(s, _)| *s == side)
                    .or(consoles.first())
                    .map(|(_, c)| c)
                    .expect("the first side's console");
                // Taken first, so a refused launch drops and wipes it.
                let unlock = console.take_unlock();
                let known = trust::KnownHosts::load();
                let saved = known.find_by_fp(&fp_hex).map(HostTarget::from);
                let join = saved.and_then(Join::saved);
                let pinned = join.as_ref().map(Join::pin);
                let Some(pin) = pinned.or_else(|| trust::parse_hex32(&fp_hex)) else {
                    // A connect pins the host's advertised fingerprint; a pinless launch is a
                    // logic slip, never a silent TOFU.
                    tracing::warn!(%addr, "launch without a stored pin — refusing");
                    return ActionOutcome::Handled;
                };
                // A press before any sweep asked this host still learns whether it is here.
                trust::local::look_once(port, &fp_hex);
                if trust::local::is_this_device(&fp_hex) {
                    tracing::info!(%addr, "stream to this device's own host refused");
                    let line = pf_l10n::client::error_local_nothing_to_stream();
                    console.set_notice(line.into());
                    return ActionOutcome::Refused;
                }
                tracing::info!(%addr, %title,
                    launch = launch.as_deref().unwrap_or("desktop"),
                    "launching from the console");
                // Re-resolved per launch, not latched: the settings screen may have moved
                // the defaults since the last stream, and the host may carry a preset
                // binding. A pinned card's one-off preset id wins over that binding, and a
                // dangling id falls back to the defaults instead of blocking the connect.
                let (settings, preset) = trust::effective_settings(
                    Some(&fp_hex),
                    &addr,
                    port,
                    preset.as_deref(),
                    launch.as_deref(),
                );
                let preset_id = preset.as_ref().map(|p| p.id.clone());
                let mut params = session_params(
                    &settings,
                    preset.map(|p| p.name),
                    preset_id,
                    // In-process launch: no spawner resolved a clipboard decision for us.
                    None,
                    addr.clone(),
                    port,
                    // Only a paired card launches, so the host has a record.
                    (pin, None),
                    self.identity.clone(),
                    (launch, profile.as_deref()),
                    (gamepad, side),
                    native,
                    hdr,
                    force_software,
                    vulkan,
                );
                params.profile = profile;
                params.shows_screens |= self.all_screens;
                // This console asks for a locked profile's password, and prompts again when the
                // host refuses it: the presenter reports that refusal to it.
                params.prompts_unlock = true;
                params.unlock = Arc::new(Mutex::new(unlock));
                params.take_over = Arc::new(AtomicBool::new(take_over));
                if let Some(join) = join {
                    params.join_through(join);
                }
                ActionOutcome::Start(Box::new(params))
            }
            OverlayAction::CancelConnect => ActionOutcome::Handled, // run-loop-side
            // Also run-loop-side: the clipboard belongs to SDL, which this handler has no
            // handle on.
            OverlayAction::CopyText(_) => ActionOutcome::Handled,
            // This console is drawn OVER the session's stream, so the hold coming down is
            // the shell's own business and the picture is already behind it.
            OverlayAction::ShowStream => ActionOutcome::Handled,
            // The console offers these on Android only.
            OverlayAction::PinShortcut { .. }
            | OverlayAction::SaveLauncherFile { .. }
            | OverlayAction::SaveLauncherFiles { .. } => ActionOutcome::Handled,
            OverlayAction::Quit => ActionOutcome::Quit,
        }
    }
}

/// Whether this device can keep its Wi-Fi on one access point for a stream, asked of
/// NetworkManager after taking out a lock a client that died left in a profile.
fn wifi_lock_offered() -> bool {
    #[cfg(target_os = "linux")]
    {
        pf_client_core::wifi_lock::clear_stale();
        pf_client_core::wifi_lock::offered()
    }
    #[cfg(not(target_os = "linux"))]
    false
}

pub fn run(target: Option<&str>) -> u8 {
    // Publish the desktop's theme to the shell ("Follow system theme"), and keep it
    // current: a 2 s poll, the same interval and reason as the GTK shell and the web
    // console — `~/.local/state/omarchy/current` is a SYMLINK `omarchy-theme-set`
    // re-points, which a file monitor on the resolved path cannot follow. Off Omarchy the
    // one `present()` stat is the whole cost and no thread starts.
    #[cfg(target_os = "linux")]
    if pf_client_core::omarchy::present() {
        std::thread::spawn(|| loop {
            let t = pf_client_core::omarchy::current().map(|t| pf_console_ui::os_theme::OsTheme {
                light: !t.dark,
                background: t.bg,
                foreground: t.fg,
                accent: t.accent,
            });
            // The revision only moves on a real change, so the idle case is one file read.
            pf_console_ui::os_theme::set_os_theme(t);
            std::thread::sleep(std::time::Duration::from_secs(2));
        });
    }
    // The desktop's reduce-motion switch, followed while it answers. A desktop that says
    // nothing starts no thread and keeps the console's own row.
    let mut reduce_motion = pf_client_core::os_prefs::reduce_motion_reader();
    if let Some(reduce) = reduce_motion() {
        pf_console_ui::os_theme::set_os_reduce_motion(Some(reduce));
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(5));
            pf_console_ui::os_theme::set_os_reduce_motion(reduce_motion());
        });
    }
    let identity = match trust::load_or_create_identity() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("client identity: {e:#}");
            return exit::CONNECT_FAILED;
        }
    };

    let fake = std::env::var_os("PUNKTFUNK_FAKE_LIBRARY").is_some();
    let known = trust::KnownHosts::load();
    let Entry {
        entry,
        label: window_label,
        seed,
    } = console_entry(target, &known, fake, trust::Settings::load);
    // A start that would stream asks first whether the host is this device's own, before the
    // console dials it: that one has nothing to stream, and opens on its games.
    let entry = match entry {
        ConsoleEntry::Stream(mut row) => {
            let here = [(row.port, row.fp_hex.clone())];
            trust::local::look(&here, trust::local::LOOK_TIMEOUT);
            row.local = trust::local::is_this_device(&row.fp_hex);
            ConsoleEntry::Stream(row)
        }
        entry => entry,
    };
    let mut opts = ConsoleOptions::desktop(trust::device_name(), is_steam_deck());
    let wifi_lock = wifi_lock_offered();
    opts.device.wifi_lock = wifi_lock;
    opts.device.version = crate::version::get().into();
    let pairs = crate::pairing::pairs();
    opts.device.pairs = pairs;
    let (mut overlay, handles) = match SkiaOverlay::console(opts, entry) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("console UI: {e:#}");
            return exit::RENDERER_FAILED;
        }
    };

    // The pads' service: the presenter drives it, and the service loop sends it the console's
    // commands on a controller.
    let pads = GamepadService::pumped(true);
    // Bluetooth starts only where this session pairs, and Turn off and Forget reach it through
    // the pads' worker, which alone reads a controller's serial.
    let pairing = (pairs == pf_console_ui::Pairs::Here).then(crate::pairing::Pairing::start);
    if let Some(p) = &pairing {
        pads.0.on_link_action(Some(p.link_hook()));
    }
    // The service loop: discovery, probes, wake, pairing, persistence, fetches.
    let service = Service::start(
        vec![handles.clone()],
        identity.clone(),
        seed,
        pads.0.clone(),
        pairing,
    );
    #[cfg(target_os = "linux")]
    if let Some(version) = pf_client_core::nvidia_flatpak::missing() {
        handles
            .console
            .set_notice(pf_l10n::desktop::desktop_nvidia_flatpak_body(
                version,
                pf_client_core::nvidia_flatpak::FIX,
            ));
    }
    // A side opened later gets a console of its own, which the service and the launcher
    // answer from then on.
    let consoles: SideConsoles = std::rc::Rc::new(std::cell::RefCell::new(vec![(
        SideId::FIRST,
        handles.console.clone(),
    )]));
    let options = move || {
        let mut opts = ConsoleOptions::desktop(trust::device_name(), is_steam_deck());
        opts.device.pairs = pairs;
        opts.device.wifi_lock = wifi_lock;
        opts
    };
    let (joins, bus, side_consoles) =
        (service.joins.clone(), handles.bus.clone(), consoles.clone());
    overlay.more_consoles(&handles, options, move |side, handles| {
        let mut consoles = side_consoles.borrow_mut();
        consoles.retain(|(s, _)| *s != side);
        if let Some(h) = &handles {
            consoles.push((side, h.console.clone()));
        }
        joins.lock().unwrap().push((side, handles));
        bus.nudge();
    });

    // `--json-status`: a shell parent is reading stdout (the WinUI shell hides itself on
    // `ready` and restores on exit). A plain CLI or gamescope run writes no status.
    let json_status = arg_flag("--json-status");
    if json_status {
        emit(SessionLine::Hello {
            version: crate::version::get(),
            commands: &[],
        });
    }
    // Seeds the window only. Every launch re-resolves settings and the preset binding, and the
    // presenter adopts that launch's `SessionParams`: no setting waits for a console restart.
    let settings_at_start = trust::Settings::load();

    let opts = pf_presenter::SessionOpts {
        window_title: window_label.map_or_else(
            || "Punktfunk".to_string(),
            |label| format!("Punktfunk · {label}"),
        ),
        fullscreen: fullscreen_mode(),
        window_pos: window_pos(),
        stats_verbosity: stats_tier(&settings_at_start),
        touch_mode: settings_at_start.touch_mode(),
        mouse_mode: settings_at_start.mouse_mode(),
        invert_scroll: settings_at_start.invert_scroll,
        shortcuts: crate::session_main::shortcuts_blob(&settings_at_start),
        present_priority: settings_at_start.present_priority(),
        vsync: settings_at_start.vsync,
        allow_vrr: settings_at_start.allow_vrr,
        upscale: settings_at_start.upscale,
        json_status,
        control: None,
        on_connected: Some(Box::new(note_connected)),
        overlay: Some(Box::new(overlay)),
        window_size: crate::session_main::window_size(&settings_at_start),
        // The console owns its own window across every launch, and a Steam shortcut starts
        // it with nobody reading its stdout, so it persists the size itself.
        on_window_size: crate::session_main::on_window_size(true),
        video_fit: punktfunk_core::video_fit::VideoFit::from_name(&settings_at_start.video_fit),
        // Passed when a desktop shell opened this console because a controller connected.
        until_no_pads: arg_flag("--until-no-controller"),
    };

    let launcher = Launcher {
        identity,
        all_screens: arg_flag("--all-screens"),
        consoles,
    };
    let result = pf_presenter::run_browse(
        opts,
        pads,
        |side, action, gamepad, native, hdr, force_software, vulkan| {
            launcher.act(side, action, gamepad, native, hdr, force_software, vulkan)
        },
    );

    service.stop();

    match result {
        Ok(()) => 0,
        Err(e) => {
            // The shell contract's terminal line (a clean quit needs none — stdout EOF
            // already routes the shell back to its host list silently).
            if json_status {
                emit(SessionLine::Error {
                    msg: &format!("{e:#}"),
                    trust_rejected: Some(false),
                    refused: None,
                });
            }
            eprintln!("console: {e:#}");
            exit::RENDERER_FAILED
        }
    }
}

fn host_display_name(name: &str, addr: &str) -> String {
    if name.trim().is_empty() {
        addr.to_string()
    } else {
        name.to_string()
    }
}

/// A carousel row for the host the console is opening on: a store record when we have one,
/// else a bare `addr:port` nobody has reached yet. Every field it does not derive keeps
/// `HostRow`'s default, so it starts offline and action-less until the refresh tick fills both
/// in. This device's own host is so from the first verdict this process has.
fn seed_row(k: Option<&trust::KnownHost>, addr: &str, port: u16) -> HostRow {
    let typed = || {
        CardKey::of_target(&orchestrate::HostTarget::typed(
            addr.into(),
            addr.into(),
            port,
        ))
    };
    HostRow {
        key: k
            .map_or_else(typed, trust::KnownHost::card_key)
            .as_str()
            .into(),
        id: k.and_then(|h| h.id.clone()),
        name: k
            .map(|h| host_display_name(&h.name, &h.addr))
            .unwrap_or_else(|| addr.to_string()),
        addr: addr.to_string(),
        port,
        fp_hex: k.map(|h| h.fp_hex.clone()).unwrap_or_default(),
        paired: k.is_some_and(|h| h.paired),
        saved: k.is_some(),
        // Explicit --mgmt wins; else the port this host's advert taught us and we saved;
        // else `DEFAULT_MGMT_PORT`. The middle rung is what survives mDNS being unavailable
        // later.
        mgmt_port: arg_value("--mgmt")
            .and_then(|p| p.parse().ok())
            .or_else(|| k.and_then(|h| h.mgmt_port))
            .unwrap_or(library::DEFAULT_MGMT_PORT),
        clipboard_sync: k.is_some_and(|h| h.clipboard_sync),
        keep_addr: k.is_some_and(|h| h.keep_addr),
        addrs: k.map(|h| h.addr_rows()).unwrap_or_default(),
        last_used: k.and_then(|h| h.last_used),
        os: k.map(|h| h.os.clone()).unwrap_or_default(),
        profile: k.and_then(|h| h.profile.clone()),
        local: k.is_some_and(|h| trust::local::is_this_device(&h.fp_hex)),
        ..HostRow::default()
    }
}

fn fake_host_row() -> HostRow {
    HostRow {
        key: "fake".into(),
        name: "Demo Host".into(),
        addr: "127.0.0.1".into(),
        port: 9777,
        paired: true,
        saved: true,
        online: true,
        mgmt_port: library::DEFAULT_MGMT_PORT,
        os: "linux/arch/steamos".into(),
        ..Default::default()
    }
}

/// The background service: owns discovery, probing, waking, pairing and persistence, for
/// every console of the process on one thread.
struct Service {
    stop: Arc<AtomicBool>,
    /// Woken on `stop`, so the loop ends at once.
    bus: pf_console_ui::ConsoleBus,
    /// Consoles that came (`Some`) or went (`None`) with a side; the loop takes them in at
    /// its next pass.
    joins: Joins,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Side consoles on their way to the service loop.
type Joins = Arc<Mutex<Vec<(SideId, Option<ConsoleHandles>)>>>;

impl Service {
    fn start(
        consoles: Vec<ConsoleHandles>,
        identity: (String, String),
        seed: Option<HostRow>,
        gamepad: GamepadService,
        pairing: Option<crate::pairing::Pairing>,
    ) -> Service {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_w = stop.clone();
        let bus = consoles[0].bus.clone();
        let joins = Joins::default();
        let joins_w = joins.clone();
        let thread = std::thread::Builder::new()
            .name("punktfunk-console".into())
            .spawn(move || {
                ServiceState {
                    updater: update::Updater::start(
                        consoles[0].console.clone(),
                        crate::version::get(),
                    ),
                    consoles: (consoles.into_iter())
                        .map(|h| Console::new(SideId::FIRST, h))
                        .collect(),
                    joins: joins_w,
                    bt_asker: 0,
                    order_owner: None,
                    identity,
                    seed,
                    gamepad,
                    pairing,
                    discovered: discovery::Adverts::default(),
                    swept: Arc::default(),
                    heard: Arc::default(),
                    probe_inflight: Arc::new(AtomicBool::new(false)),
                    power_asked: Arc::default(),
                    power_inflight: Arc::default(),
                    last_probe: None,
                    resweep: Arc::default(),
                    rescan: None,
                    stores: Stores::default(),
                    learn_due: true,
                    hidden: Arc::default(),
                }
                .run(stop_w)
            })
            .ok();
        Service {
            stop,
            bus,
            joins,
            thread,
        }
    }

    fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.bus.nudge();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Change order's owner after `action` from the console on `side`, and whether the action
/// goes on to the controllers. Change order acts on everyone: any console's OK or Back ends a
/// running one. Another console's start waits until it ends.
fn order_owner(owner: Option<SideId>, side: SideId, action: &str) -> (Option<SideId>, bool) {
    match action {
        "order_start" if owner.is_none_or(|o| o == side) => (Some(side), true),
        "order_done" | "order_back" if owner.is_some() => (None, true),
        "order_start" | "order_done" | "order_back" => (owner, false),
        _ => (owner, true),
    }
}

/// A worker thread a command started. The service never joins one; a test waits on it.
type Worker = Option<std::thread::JoinHandle<()>>;

/// One console the service answers. A command's answer goes back on the handles of the
/// console that sent it, and each console has its own wake and its own pairing.
struct Console {
    /// The side of the window this console shows in.
    side: SideId,
    handles: ConsoleHandles,
    /// Cancels this console's wake thread (it owns the console's wake status).
    wake_cancel: Option<Arc<AtomicBool>>,
    woken: WokenSlot,
    /// Bumped per pairing. A ceremony the player left still persists, but only the
    /// newest one writes the console's phase.
    pair_gen: Arc<AtomicU64>,
    /// The newest pairing's request and the flag that withdraws it.
    pair_cancel: Option<(RequestKey, Arc<AtomicBool>)>,
    /// The input test is on, with the controller it names: its readings go to this console.
    pad_test: Option<Option<u32>>,
}

impl Console {
    fn new(side: SideId, handles: ConsoleHandles) -> Console {
        Console {
            side,
            handles,
            wake_cancel: None,
            woken: WokenSlot::default(),
            pair_gen: Arc::new(AtomicU64::new(0)),
            pair_cancel: None,
            pad_test: None,
        }
    }
}

struct ServiceState {
    /// Every console of the process; the first one's bus wakes the loop.
    consoles: Vec<Console>,
    /// Consoles that came or went with a side since the last pass.
    joins: Joins,
    /// The console that last pressed pair: a failed pair's notice goes there.
    bt_asker: usize,
    /// The side whose console started the running Change order.
    order_owner: Option<SideId>,
    identity: (String, String),
    /// A `--browse` target that isn't in the store yet — kept on the list until the
    /// store or discovery covers it.
    seed: Option<HostRow>,
    /// The pads' service, for the console's commands on a controller.
    gamepad: GamepadService,
    /// Bluetooth, where this session pairs controllers.
    pairing: Option<crate::pairing::Pairing>,
    discovered: discovery::Adverts,
    /// The hosts' last answers, the `--browse` seed's among them. Written by the sweep's threads,
    /// each host's as it answers.
    swept: Arc<Mutex<trust::Presence>>,
    /// A sweep heard something new: the rows are due.
    heard: Arc<AtomicBool>,
    probe_inflight: Arc<AtomicBool>,
    /// The system is asked what the device's power may do. Not the sweep's thread: a system that
    /// doesn't answer holds up no host's presence.
    power_asked: Arc<AtomicBool>,
    /// A power action runs. Windows returns from a sleep once the device wakes, so a second
    /// press before it slept does not send it back.
    power_inflight: Arc<AtomicBool>,
    /// When the last sweep ran; `None` runs one on the next tick. Never an instant in the
    /// past: Windows' clock starts at boot, and subtracting past it panics.
    last_probe: Option<Instant>,
    /// Set by a worker that changed the saved hosts: the loop reads them again and sweeps.
    resweep: Arc<AtomicBool>,
    /// Forces the mDNS browse to re-query. Installed by `run`; `None` before it starts.
    rescan: Option<discovery::Rescan>,
    stores: Stores,
    /// The adverts or the saved hosts moved since each saved host last learned from its advert.
    learn_due: bool,
    /// The titles the last hidden list held: a title shown again joins the cached catalog as
    /// that list had it.
    hidden: Arc<Mutex<Vec<library::GameEntry>>>,
    /// This app's own update.
    updater: update::Updater,
}

/// At most one worker of a kind in flight. The flag is set while one runs and cleared when its
/// thread ends, panics or never starts.
struct InFlight(Arc<AtomicBool>);

impl InFlight {
    /// Run `work` on a thread called `name`, unless another holds `flag`.
    fn run(flag: &Arc<AtomicBool>, name: &str, work: impl FnOnce() + Send + 'static) {
        if flag.swap(true, Ordering::SeqCst) {
            return;
        }
        let flight = InFlight(flag.clone());
        let thread = std::thread::Builder::new().name(name.into());
        let _ = thread.spawn(move || {
            let _flight = flight;
            work();
        });
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// A woken host's online status on its way from its wake thread to the shell. The shell dials
/// the row the status names and reads the rows before the status each frame, so the status
/// goes out one service pass after the rows that carry the address the host answered at.
#[derive(Default)]
struct WokenSlot {
    /// Written by the wake thread once the store holds the address the host answered at.
    from_wake: Arc<Mutex<Option<WakeStatus>>>,
    /// Taken in the last pass, whose rows carry its address.
    held: Option<WakeStatus>,
}

impl WokenSlot {
    /// One service pass: the status the published rows already carry, and whether a new one
    /// came, which needs this pass to publish rows.
    fn pass(&mut self) -> (Option<WakeStatus>, bool) {
        let ready = self.held.take();
        self.held = self.from_wake.lock().unwrap().take();
        (ready, self.held.is_some())
    }
}

/// The saved hosts, the preset catalog and the settings as last read. Each is read again only
/// when its file changed, so a rebuild with nothing new costs three `stat`s and no lock.
#[derive(Default)]
struct Stores {
    known: trust::KnownHosts,
    known_seen: trust::FileStamp,
    catalog: pf_client_core::presets::PresetsFile,
    catalog_seen: trust::FileStamp,
    settings: trust::Settings,
    settings_seen: trust::FileStamp,
}

impl Stores {
    /// `true` when the saved hosts were read again.
    fn refresh(&mut self) -> bool {
        if let Some(c) =
            pf_client_core::presets::PresetsFile::load_if_changed(&mut self.catalog_seen)
        {
            self.catalog = c;
        }
        if let Some(s) = trust::Settings::load_if_changed(&mut self.settings_seen) {
            self.settings = s;
        }
        let Some(k) = trust::KnownHosts::load_if_changed(&mut self.known_seen) else {
            return false;
        };
        self.known = k;
        true
    }

    /// Read all three again at the next `refresh`. A command writes a store, and its write
    /// can carry the timestamp of the read before it.
    fn forget(&mut self) {
        self.known_seen = trust::FileStamp::default();
        self.catalog_seen = trust::FileStamp::default();
        self.settings_seen = trust::FileStamp::default();
    }
}

/// How often the console hears what the adapter reports while a search or a pair runs.
const SEARCH_REPORT: Duration = Duration::from_millis(500);

/// How often the rows are rebuilt with nothing new: probe results and cached host state
/// change with no event.
const ROWS_FLOOR: Duration = Duration::from_millis(500);

impl ServiceState {
    /// The service loop. It sleeps until a command, an advert or a nudge comes, the rows' floor
    /// or the next sweep is due, and passes again 100 ms after a woken host's rows, which its
    /// status follows. While every console streams it leaves the hosts alone: no list is on
    /// screen, and a host may be streaming. The stores under the rows are read again only when
    /// a file changed.
    fn run(mut self, stop: Arc<AtomicBool>) {
        let bus = self.consoles[0].handles.bus.clone();
        let (discovery_rx, rescan) = discovery::browse_with(move || bus.nudge());
        self.rescan = Some(rescan);
        let mut dirty = true;
        let mut last_rows = Instant::now();
        let mut wait = Duration::ZERO;
        while !stop.load(Ordering::SeqCst) {
            // Before the wait, so every command below names a console still here.
            self.take_joins();
            // Shell commands (plus the binary's own seeded initial fetch), each with its console.
            let first = self.consoles[0].handles.bus.wait(wait);
            let mut cmds: Vec<(usize, ConsoleCmd)> = first.into_iter().map(|c| (0, c)).collect();
            for (at, c) in self.consoles.iter().enumerate().skip(1) {
                cmds.extend(c.handles.bus.drain().into_iter().map(|cmd| (at, cmd)));
            }
            if stop.load(Ordering::SeqCst) {
                break;
            }

            // mDNS churn.
            while let Ok(ev) = discovery_rx.try_recv() {
                dirty = true;
                self.on_discovery(ev);
            }

            for (at, cmd) in cmds {
                dirty = true;
                self.handle(at, cmd);
                self.stores.forget();
            }

            // A wake that ended online: its rows go out first, its status a pass later. A
            // cancelled wake's status goes nowhere.
            for c in &mut self.consoles {
                let (online, fresh) = c.woken.pass();
                if let Some(w) = online.filter(|_| c.wake_cancel.is_some()) {
                    c.handles.console.set_wake(Some(w));
                }
                if fresh {
                    self.stores.forget();
                    dirty = true;
                }
            }
            if self.resweep.swap(false, Ordering::SeqCst) {
                self.stores.forget();
                self.last_probe = None;
                dirty = true;
            }

            let asker = &self.consoles[self.bt_asker].handles.console;
            if let Some(said) = self.pairing.as_mut().and_then(|p| p.publish(asker)) {
                asker.set_notice(said);
            }
            dirty |= self.heard.swap(false, Ordering::SeqCst);
            let streaming = self.hosts_asleep();
            self.updater.tick(self.any_streams());
            let probe_due = !streaming && self.to_probe().is_zero();
            let floor_due = !streaming && last_rows.elapsed() >= ROWS_FLOOR;
            if dirty || probe_due || floor_due {
                self.publish_rows(probe_due);
                last_rows = Instant::now();
                dirty = false;
            }
            wait = match () {
                _ if self.consoles.iter().any(|c| c.woken.held.is_some()) => {
                    Duration::from_millis(100)
                }
                // A search or a pair shows its progress: the adapter reports on its own clock.
                _ if self.pairing.as_ref().is_some_and(|p| p.active()) => SEARCH_REPORT,
                // Discovery still lands now and then; the stream's end nudges.
                _ if streaming => trust::PROBE_INTERVAL,
                _ => (ROWS_FLOOR.saturating_sub(last_rows.elapsed())).min(self.to_probe()),
            };
        }
        for c in self.consoles.iter().filter_map(|c| c.wake_cancel.as_ref()) {
            c.store(true, Ordering::SeqCst);
        }
    }

    /// Take in the consoles that came or went with a side. A gone console's wake, pairing and
    /// the Change order it started are withdrawn and its unread commands dropped. The last
    /// console stays.
    fn take_joins(&mut self) {
        let joins = std::mem::take(&mut *self.joins.lock().unwrap());
        for (side, handles) in joins {
            if let Some(handles) = handles {
                self.consoles.push(Console::new(side, handles));
                continue;
            }
            let at = self.consoles.iter().position(|c| c.side == side);
            let Some(at) = at.filter(|_| self.consoles.len() > 1) else {
                continue;
            };
            let gone = self.consoles.remove(at);
            if let Some(flag) = &gone.wake_cancel {
                flag.store(true, Ordering::SeqCst);
            }
            if let Some((_, flag)) = &gone.pair_cancel {
                flag.store(true, Ordering::SeqCst);
            }
            gone.handles.bus.drain();
            if gone.pad_test.is_some() {
                pf_client_core::gamepad::set_pad_tests(pad_tests(&self.consoles));
            }
            if self.order_owner == Some(gone.side) {
                self.order_owner = None;
                self.gamepad.pad_action("order_back", "", None);
            }
            self.bt_asker = match self.bt_asker {
                a if a == at => 0,
                a if a > at => a - 1,
                a => a,
            };
        }
    }

    /// Every console streams, so no host list is on screen: the hosts are left alone.
    fn hosts_asleep(&self) -> bool {
        self.consoles.iter().all(|c| c.handles.console.streaming())
    }

    /// A console streams: an update waits until none does.
    fn any_streams(&self) -> bool {
        self.consoles.iter().any(|c| c.handles.console.streaming())
    }

    /// Time until the next reachability sweep; zero when one is due.
    fn to_probe(&self) -> Duration {
        (self.last_probe).map_or(Duration::ZERO, |t| {
            trust::PROBE_INTERVAL.saturating_sub(t.elapsed())
        })
    }

    /// An advert came or went: the list moves, and each saved host may learn from it.
    fn on_discovery(&mut self, ev: discovery::DiscoveryEvent) {
        self.learn_due = true;
        discovery::fold(&mut self.discovered, ev);
    }

    /// Rebuild the list for the shell. On a due tick, one every `trust::PROBE_INTERVAL`, run the
    /// reachability sweep and keep each paired host that answered warm.
    fn publish_rows(&mut self, probe_due: bool) {
        let rows = self.rows();
        if std::mem::take(&mut self.learn_due) {
            trust::learn_from_adverts(&self.stores.known, &self.discovered);
        }
        if probe_due {
            self.last_probe = Some(Instant::now());
            self.sweep(&rows);
            self.refresh_host_state(&rows);
            // The device is the process's, as the hosts are: any console's handle tells them all.
            let console = self.consoles[0].handles.console.clone();
            InFlight::run(&self.power_asked, "punktfunk-power", move || {
                power::refresh(&console);
            });
        }
        // The hosts are the process's: any console's handle lists them for all.
        self.consoles[0].handles.console.set_hosts(rows);
    }

    /// One command from console `at`. Its answer goes back on that console's handles.
    fn handle(&mut self, at: usize, cmd: ConsoleCmd) {
        let to = &self.consoles[at].handles.clone();
        match cmd {
            ConsoleCmd::FetchLibrary {
                addr,
                port,
                mgmt,
                fp_hex,
                req,
                profile,
            } => self.fetch_library(to, addr, port, mgmt, (fp_hex, profile), req),
            ConsoleCmd::RefreshRunning { addr, mgmt, fp_hex } => {
                self.refresh_running(to, addr, mgmt, fp_hex);
            }
            ConsoleCmd::FetchProfiles { addr, mgmt, fp_hex } => {
                self.fetch_profiles(to, addr, mgmt, fp_hex)
            }
            ConsoleCmd::FetchAvatar {
                addr,
                mgmt,
                fp_hex,
                url,
            } => self.fetch_avatar(to, addr, mgmt, fp_hex, url),
            ConsoleCmd::WakeProfile {
                addr,
                mgmt,
                fp_hex,
                id,
            } => self.wake_profile(to, addr, mgmt, fp_hex, id),
            ConsoleCmd::SetProfile { key, profile } => {
                self.set_profile(to, CardKey::parse(&key), profile)
            }
            ConsoleCmd::SendLogs {
                addr,
                mgmt,
                fp_hex,
                host_name,
            } => self.send_logs(to, addr, mgmt, fp_hex, host_name),
            ConsoleCmd::SpeedTest {
                key,
                addr,
                port,
                fp_hex,
                host_name,
            } => self.speed_test(to, key, addr, port, fp_hex, host_name),
            ConsoleCmd::PadSession {
                req,
                addr,
                port,
                fp_hex,
                host_name,
                profile,
            } => {
                let side = self.consoles[at].side;
                self.pad_session(to, side, req, addr, port, (fp_hex, profile), host_name);
            }
            // The pad session's worker ends it when it sees its takeover gone.
            ConsoleCmd::LeavePadSession { .. } => {}
            ConsoleCmd::HostAction {
                addr,
                mgmt,
                fp_hex,
                host_name,
                action_id,
                label,
            } => self.host_action(to, addr, mgmt, fp_hex, host_name, action_id, label),
            ConsoleCmd::SetScreen {
                addr,
                mgmt,
                fp_hex,
                screen,
                topology,
                label,
                profile,
            } => {
                let pick = pf_client_core::display_targets::Pick { screen, topology };
                self.set_screen(to, addr, mgmt, (fp_hex, profile), pick, label)
            }
            ConsoleCmd::EndGame {
                addr,
                mgmt,
                fp_hex,
                app_id,
                title,
                profile,
            } => {
                self.end_game(to, addr, mgmt, (fp_hex, profile), app_id, title);
            }
            ConsoleCmd::LaunchLocal {
                mgmt,
                port,
                fp_hex,
                app_id,
            } => {
                self.launch_local(to, mgmt, port, fp_hex, app_id);
            }
            ConsoleCmd::AppUpdate(ask) => self.updater.ask(ask, self.any_streams()),
            ConsoleCmd::DevicePower { verb, also_host } => {
                let (identity, console) = (self.identity.clone(), to.console.clone());
                InFlight::run(&self.power_inflight, "punktfunk-power", move || {
                    power::run(verb, also_host.as_deref(), &identity, &console);
                });
            }
            ConsoleCmd::Install {
                addr,
                mgmt,
                fp_hex,
                app_id,
                title,
                action,
            } => {
                self.change_install(to, addr, mgmt, fp_hex, app_id, title, action);
            }
            cmd @ ConsoleCmd::SetHidden { .. } => self.set_hidden(to, cmd),
            ConsoleCmd::FetchHidden {
                addr,
                mgmt,
                fp_hex,
                profile,
            } => self.fetch_hidden(to, addr, mgmt, fp_hex, profile),
            ConsoleCmd::Pair {
                addr,
                port,
                pin,
                device_name,
                req,
            } => {
                let listed = self.listed_at(&addr, port);
                self.run_pairing(at, req, trust::pair_error_message, move |id, _| {
                    trust::pair_and_save(&listed, id, &pin, &device_name)
                })
            }
            ConsoleCmd::RequestAccess {
                addr,
                port,
                fp_hex,
                device_name,
                req,
            } => {
                // A request pins `fp_hex`, so the host that answers is named before it goes out.
                let listed = self.listed_at(&addr, port);
                let Some(host) = trust::answered_as(&listed, &fp_hex).map(|h| h.dialing(&fp_hex))
                else {
                    return;
                };
                let console = to.console.clone();
                self.run_pairing(at, req, trust::access_error_message, move |id, cancel| {
                    let held = move |code| console.set_device_code(code);
                    trust::request_access_and_save(&host, id, &device_name, Some(cancel), held)
                })
            }
            // The Pair screen closed as it sent this, so the failure the withdrawal ends in
            // lands on no screen.
            ConsoleCmd::CancelPair { req } => {
                let pairing = &mut self.consoles[at].pair_cancel;
                if let Some((_, cancel)) = pairing.take_if(|(r, _)| *r == req) {
                    cancel.store(true, Ordering::SeqCst);
                }
            }
            ConsoleCmd::SaveHost { name, addr, port } => self.save_host(to, name, addr, port),
            ConsoleCmd::UpdateHost {
                key,
                name,
                addr,
                port,
            } => self.update_host(to, CardKey::parse(&key), name, addr, port),
            ConsoleCmd::AddHostAddress { key, addr, port } => {
                self.edit_addresses(to, &key, |h| h.give_addr(&addr, port))
            }
            ConsoleCmd::RemoveHostAddress { key, addr, port } => {
                self.edit_addresses(to, &key, |h| h.remove_addr(&addr, port))
            }
            ConsoleCmd::UseHostAddress { key, addr, port } => {
                self.edit_addresses(to, &key, |h| h.move_to(&addr, port))
            }
            ConsoleCmd::ForgetHost { key } => self.forget_host(to, CardKey::parse(&key)),
            ConsoleCmd::UnpairHost { key } => self.unpair_host(to, CardKey::parse(&key)),
            ConsoleCmd::Wake {
                key,
                then_connect,
                req,
            } => self.wake(at, CardKey::parse(&key), then_connect, req),
            // The shell closed the card as it sent this; a `Wake` behind it in the same drain
            // has already raised the next one.
            ConsoleCmd::CancelWake => {
                if let Some(c) = self.consoles[at].wake_cancel.take() {
                    c.store(true, Ordering::SeqCst);
                }
            }
            ConsoleCmd::Probe => {
                self.last_probe = None;
                // Home's Rescan tile. It re-queries mDNS too: the browse lives as long as the
                // process and `mdns-sd` 0.21 backs its re-query off to an hour, so a host that
                // appeared since startup may otherwise never be asked for.
                if let Some(r) = &self.rescan {
                    r.request();
                }
            }
            // The Player row, Identify and Forget, on the controller `pad` names, and Change
            // order. Grants (Android) and rumble tests (Android, Apple) the desktop never raises.
            ConsoleCmd::PadAction {
                action, pad, to, ..
            } => {
                let is_bluetooth = (self.pairing.as_mut()).is_some_and(|p| p.handle(&action, &pad));
                if is_bluetooth {
                    if action == "pair" {
                        self.bt_asker = at;
                    }
                } else {
                    let passes;
                    (self.order_owner, passes) =
                        order_owner(self.order_owner, self.consoles[at].side, &action);
                    if passes {
                        self.gamepad.pad_action(&action, &pad, to);
                    }
                }
            }
            // While on, this console's menu pads feed the test instead of moving its menu.
            ConsoleCmd::PadTest { on, pad } => {
                let pad = pad.and_then(|id| id.parse().ok());
                self.consoles[at].pad_test = on.then_some(pad);
                pf_client_core::gamepad::set_pad_tests(pad_tests(&self.consoles));
            }
            // Only a host that raised a prompt hears its answer; the desktop raises none.
            ConsoleCmd::PromptAnswer { .. } => {}
            // The console reads the catalog straight from this file, so a save is the whole job.
            ConsoleCmd::SavePreset {
                id,
                name,
                overrides,
            } => self.edit_presets(to, |list| presets::put(list, id, name, overrides)),
            ConsoleCmd::DeletePreset { id } => {
                self.edit_presets(to, |list| list.retain(|p| p.id != id));
            }
            // The notices this build ships beside it, compiled in: an installed session has
            // no reliable path to the file.
            ConsoleCmd::LoadLicenses => {
                #[cfg(windows)]
                const NOTICES: &str = include_str!("../../windows/THIRD-PARTY-NOTICES.txt");
                #[cfg(not(windows))]
                const NOTICES: &str = include_str!("../../linux/THIRD-PARTY-NOTICES.txt");
                to.console.set_licenses(vec![pf_console_ui::LicenseSection {
                    heading: pf_l10n::client::about_third_party_heading().into(),
                    text: NOTICES.into(),
                }]);
            }
            ConsoleCmd::SetPin {
                key,
                preset_id,
                pin,
            } => self.set_pin(to, CardKey::parse(&key), preset_id, pin),
            ConsoleCmd::BindPreset {
                key,
                game,
                preset_id,
            } => self.bind_preset(to, CardKey::parse(&key), game, preset_id),
            ConsoleCmd::SetClipboard { key, on } => {
                self.set_clipboard(to, CardKey::parse(&key), on)
            }
            ConsoleCmd::SetKeepAddress { key, on } => {
                self.set_keep_address(to, CardKey::parse(&key), on)
            }
        }
    }

    fn fetch_library(
        &self,
        to: &ConsoleHandles,
        addr: String,
        port: u16,
        mgmt: u16,
        (fp_hex, profile): (String, Option<String>),
        req: RequestKey,
    ) {
        // Opening a library is the earliest signal that somebody intends to play, so the box
        // is woken HERE, not at connect time, with the MACs of the record the pin names, else
        // of the placeholder at `addr:port`. Empty with auto-wake off or no MAC on record: the
        // fetch then asks once instead of retrying across a boot. So it does for a host that no
        // sweep has asked: Home fetches at start, and that is no wish to play.
        let known = trust::KnownHosts::load();
        let host = known.resolve(Some(&fp_hex), &addr, port);
        let asked = |h: &&trust::KnownHost| self.swept.lock().unwrap().asked(&h.card_key());
        let macs = host
            .filter(asked)
            .filter(|_| trust::Settings::load().auto_wake)
            .map(|h| h.mac.clone())
            .unwrap_or_default();
        spawn_fetch(
            to.library.clone(),
            addr,
            (port, mgmt),
            self.identity.clone(),
            (fp_hex, profile),
            macs,
            req,
        );
    }

    fn refresh_running(
        &self,
        to: &ConsoleHandles,
        addr: String,
        mgmt: u16,
        fp_hex: String,
    ) -> Worker {
        // The carousel behind the shelf reads a different cache for the same fact;
        // dropping it here is what stops a tile advertising the game just quit.
        library::invalidate_running(&fp_hex);
        // Blocking network on a worker, like every other command here: the service
        // loop's own host refresh must keep running while a just-ended stream's host
        // is asked what it still has up.
        let shared = to.library.clone();
        let identity = self.identity.clone();
        let pin = trust::parse_hex32(&fp_hex);
        // A newer fetch owns the model by the time a slow host answers: its titles are not
        // this host's to badge.
        let epoch = shared.fetch_epoch();
        std::thread::Builder::new()
            .name("punktfunk-running".into())
            .spawn(move || {
                let port = stream_port(&fp_hex);
                let status = library::fetch_status(&addr, mgmt, port, &identity, pin);
                if shared.fetch_epoch() == epoch {
                    shared.set_downloads(&status.downloads, status.grants);
                    shared.set_running(&status.games);
                }
            })
            .ok()
    }

    /// The box's profiles for the picker, off the service thread like every fetch here.
    fn fetch_profiles(&self, to: &ConsoleHandles, addr: String, mgmt: u16, fp_hex: String) {
        let console = to.console.clone();
        let identity = self.identity.clone();
        let pin = trust::parse_hex32(&fp_hex);
        std::thread::Builder::new()
            .name("punktfunk-profiles".into())
            .spawn(move || {
                let port = stream_port(&fp_hex);
                let answer = match profiles::fetch_enumerate(&addr, mgmt, port, &identity, pin) {
                    Ok(Some(listed)) => ProfilesAnswer::Listed(listed),
                    Ok(None) => ProfilesAnswer::NoProfiles,
                    Err(e) => {
                        tracing::info!(%addr, error = %e, "profile list did not load");
                        ProfilesAnswer::Failed(e.to_string())
                    }
                };
                console.set_profiles(&fp_hex, answer);
            })
            .ok();
    }

    /// A profile's picture for the faces the shell draws.
    fn fetch_avatar(
        &self,
        to: &ConsoleHandles,
        addr: String,
        mgmt: u16,
        fp_hex: String,
        url: String,
    ) {
        let console = to.console.clone();
        let identity = self.identity.clone();
        let pin = trust::parse_hex32(&fp_hex);
        std::thread::Builder::new()
            .name("punktfunk-avatar".into())
            .spawn(move || {
                let port = stream_port(&fp_hex);
                let api = library::HostApi::new(&addr, mgmt, port, &identity, pin);
                if let Some(bytes) = profiles::fetch_avatar(&api, &url) {
                    console.set_avatar(&url, bytes);
                }
            })
            .ok();
    }

    /// Starts a profile's stopped seat. The shell polls the list for `ready` itself; a seat
    /// that does not start ends its wait, with why.
    fn wake_profile(
        &self,
        to: &ConsoleHandles,
        addr: String,
        mgmt: u16,
        fp_hex: String,
        id: String,
    ) {
        let (identity, console) = (self.identity.clone(), to.console.clone());
        let pin = trust::parse_hex32(&fp_hex);
        std::thread::Builder::new()
            .name("punktfunk-wake-seat".into())
            .spawn(move || {
                let port = stream_port(&fp_hex);
                if let Err(e) = profiles::wake(&addr, mgmt, port, &identity, pin, &id) {
                    tracing::info!(%addr, error = %e, "profile seat did not wake");
                    let answer = match e {
                        library::LibraryError::Http(403) => SeatWake::Refused,
                        e => SeatWake::Failed(e.to_string()),
                    };
                    console.set_seat_wake(&fp_hex, &id, answer);
                }
            })
            .ok();
    }

    fn send_logs(
        &self,
        to: &ConsoleHandles,
        addr: String,
        mgmt: u16,
        fp_hex: String,
        host_name: String,
    ) {
        // Blocking network on the library agent's timeouts — a worker thread keeps the
        // service loop's host refresh alive meanwhile. The result lands as a shared-model
        // notice; the shell toasts it on its next sync.
        let identity = self.identity.clone();
        let console = to.console.clone();
        std::thread::Builder::new()
            .name("punktfunk-sendlogs".into())
            .spawn(move || {
                console.set_notice(
                    pf_client_core::logring::send_bundle(
                        "punktfunk-session",
                        &host_name,
                        &addr,
                        (mgmt, stream_port(&fp_hex)),
                        &identity,
                        &fp_hex,
                    )
                    .unwrap_or_else(|e| e),
                );
            })
            .ok();
    }

    fn speed_test(
        &self,
        to: &ConsoleHandles,
        key: String,
        addr: String,
        port: u16,
        fp_hex: String,
        host_name: String,
    ) {
        // A worker like every other command here, but a long one: the check opens its
        // own session and runs several probe rounds. The shell already raised the
        // takeover, so this only advances the phase and feeds its graph.
        let identity = self.identity.clone();
        let console = to.console.clone();
        std::thread::Builder::new()
            .name("punktfunk-speedtest".into())
            .spawn(move || {
                console.advance_speed(&key, SpeedPhase::Measuring);
                let host = HostTarget::typed(String::new(), addr, port).dialing(&fp_hex);
                let progress = |kbps| console.advance_speed(&key, SpeedPhase::Progress { kbps });
                // The whole check, not just the speed: the takeover lists what it found.
                let run = pf_client_core::speed::run_network_check_with;
                let codecs = pf_client_core::video::decodable_codecs();
                match run(&host, identity, codecs, progress) {
                    Ok(r) => {
                        tracing::info!(
                            host = %host_name,
                            ceiling_kbps = r.speed.ceiling_kbps,
                            wall = r.speed.wall,
                            clean_loss = r.speed.clean.map(|c| c.loss_pct),
                            findings = ?r.findings.iter().map(|f| f.id).collect::<Vec<_>>(),
                            "network check finished"
                        );
                        console.advance_speed(
                            &key,
                            SpeedPhase::Done {
                                throughput_kbps: r.speed.ceiling_kbps,
                                wall: r.speed.wall,
                                clean: r.speed.clean.map(|c| pf_console_ui::model::CleanRound {
                                    rate_kbps: c.rate_kbps,
                                    loss_pct: c.loss_pct,
                                    jitter_us: c.jitter_us,
                                }),
                                recommended_kbps: pf_client_core::speed::recommended_kbps(
                                    r.speed.ceiling_kbps,
                                ),
                                findings: r
                                    .findings
                                    .iter()
                                    .map(|f| pf_console_ui::model::FindingRow {
                                        id: f.id as u8,
                                        severity: f.severity as u8,
                                        numbers: f.numbers,
                                    })
                                    .collect(),
                            },
                        );
                    }
                    Err(e) => {
                        tracing::warn!(host = %host_name, error = %e, "speed test failed");
                        console.advance_speed(&key, SpeedPhase::Failed(e));
                    }
                }
            })
            .ok();
    }

    /// The controllers of `side` play on a host with no picture, until the console drops the
    /// takeover of `req` or the host ends the session. A worker like the speed test's: the
    /// shell raised the takeover, and this advances it and holds the session. A refusal is a
    /// notice. The dial is as `profile`, whom that side plays as on the host. The card's
    /// switch for the host's sound shows once the host turns out to send it.
    #[allow(clippy::too_many_arguments)]
    fn pad_session(
        &self,
        to: &ConsoleHandles,
        side: SideId,
        req: RequestKey,
        addr: String,
        port: u16,
        (fp_hex, profile): (String, Option<String>),
        host_name: String,
    ) {
        use pf_client_core::pad_session::{connect, HostSound, PadDial};
        let identity = self.identity.clone();
        let (console, gamepad) = (to.console.clone(), self.gamepad.clone());
        let work = move || {
            let wanted = || console.pad_session_wanted(&req);
            let refused = |line: String| {
                console.end_pad_session(&req);
                console.set_notice(line);
            };
            let known = trust::KnownHosts::load();
            let saved = known.find_by_fp(&fp_hex);
            let join = saved.map(HostTarget::from).and_then(Join::saved);
            let pinned = join.as_ref().map(Join::pin);
            let Some(pin) = pinned.or_else(|| trust::parse_hex32(&fp_hex)) else {
                tracing::warn!(%addr, "pad session without a stored pin");
                return console.end_pad_session(&req);
            };
            trust::local::look_once(port, &fp_hex);
            if trust::local::is_this_device(&fp_hex) {
                return refused(pf_l10n::client::error_local_nothing_to_stream().into());
            }
            let (settings, _) = trust::effective_settings(Some(&fp_hex), &addr, port, None, None);
            let (kind, leave) = pad_session_setup(&gamepad, side, &settings);
            let sound = pf_client_core::pad_session::PadSound::of(&settings);
            let dial = PadDial {
                host: addr,
                port,
                pin,
                // Only a paired card offers this, so the host has a record.
                advert_pq: None,
                identity,
                profile,
                gamepad: kind,
                sound,
                join,
                unlock: None,
                timeout: connect_timeout(),
            };
            // The dial blocks: a watcher turns the dropped takeover into its cancel.
            let (cancel, landed) = (Arc::new(AtomicBool::new(false)), AtomicBool::new(false));
            let pending = {
                let (console, req) = (console.clone(), req.clone());
                move |code| {
                    console.set_device_code(code);
                    console.advance_pad_session(&req, PadSessionPhase::AwaitingApproval)
                }
            };
            let dialed = std::thread::scope(|s| {
                s.spawn(|| {
                    while !landed.load(Ordering::Relaxed) {
                        if !wanted() {
                            return cancel.store(true, Ordering::Relaxed);
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                });
                let dialed = connect(dial, cancel.clone(), pending);
                landed.store(true, Ordering::Relaxed);
                dialed
            });
            let client = match dialed {
                Ok(client) => client,
                // A dial the person cancelled says nothing.
                Err(_) if !wanted() => return,
                Err(failed) => {
                    return refused(pf_l10n::client::dial_host_reason(&host_name, &failed.msg));
                }
            };
            note_connected(client.host_fingerprint, client.mgmt_port());
            gamepad.attach(side, client.clone());
            let playing = sound.play(&client);
            console.advance_pad_session(&req, PadSessionPhase::Live { leave });
            if client.takes_audio_asks() {
                console.offer_pad_session_sound(&req);
            }
            let mut host_sound = None;
            while wanted() && !client.is_session_ended() {
                if host_sound.is_some() != console.pad_session_sound(&req) {
                    host_sound = match host_sound {
                        None => HostSound::start(&client),
                        Some(_) => None,
                    };
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            gamepad.detach(side);
            drop((playing, host_sound));
            if !wanted() {
                return client.disconnect_quit();
            }
            // The host ended it.
            console.end_pad_session(&req);
            if let Some(reason) = pf_client_core::session::end_message(&client) {
                console.set_notice(reason);
            }
        };
        std::thread::Builder::new()
            .name("punktfunk-pad-session".into())
            .spawn(work)
            .ok();
    }

    #[allow(clippy::too_many_arguments)]
    fn host_action(
        &self,
        to: &ConsoleHandles,
        addr: String,
        mgmt: u16,
        fp_hex: String,
        host_name: String,
        action_id: String,
        label: String,
    ) {
        // Same lane and budgets as SendLogs above, and the same worker-thread reason.
        // The tile goes dark on its own once the host acts.
        let identity = self.identity.clone();
        let console = to.console.clone();
        std::thread::Builder::new()
            .name("punktfunk-hostaction".into())
            .spawn(move || {
                let port = stream_port(&fp_hex);
                let said = pf_client_core::host_actions::run(
                    &host_name, &addr, mgmt, port, &identity, &fp_hex, &action_id, &label,
                );
                let done = said.is_ok();
                console.set_answer(said.unwrap_or_else(|e| e), done);
            })
            .ok();
    }

    /// Write a Screen row's pick on a worker, as [`Self::host_action`] does. Only a refusal
    /// says anything: the pick itself shows on the card once the rows come back. `profile`
    /// names a split side's profile on host `fp_hex`.
    fn set_screen(
        &self,
        to: &ConsoleHandles,
        addr: String,
        mgmt: u16,
        (fp_hex, profile): (String, Option<String>),
        pick: pf_client_core::display_targets::Pick,
        label: String,
    ) {
        let identity = self.identity.clone();
        let console = to.console.clone();
        std::thread::Builder::new()
            .name("punktfunk-screen".into())
            .spawn(move || {
                let port = stream_port(&fp_hex);
                let set = pf_client_core::display_targets::set_pick(
                    &addr,
                    mgmt,
                    port,
                    &identity,
                    &fp_hex,
                    &pick,
                    profile.as_deref(),
                );
                if let Err(e) = set {
                    tracing::warn!(?pick, error = %e, "screen pick refused");
                    console.set_notice(pf_l10n::client::hostcard_action_failed(&label, e));
                }
            })
            .ok();
    }

    /// End `app_id` on host `fp_hex` on a worker, naming a split side's `profile` there; the
    /// outcome is a notice, then a running refresh.
    fn end_game(
        &self,
        to: &ConsoleHandles,
        addr: String,
        mgmt: u16,
        (fp_hex, profile): (String, Option<String>),
        app_id: String,
        title: String,
    ) -> Worker {
        // Same worker-thread reason as `refresh_running`; the re-read after it is what
        // takes the Resume badge off the poster.
        library::invalidate_running(&fp_hex);
        let shared = to.library.clone();
        let identity = self.identity.clone();
        let pin = trust::parse_hex32(&fp_hex);
        let console = to.console.clone();
        // As in `refresh_running`: the player may be on another host's shelf by the answer.
        let epoch = shared.fetch_epoch();
        std::thread::Builder::new()
            .name("punktfunk-endgame".into())
            .spawn(move || {
                let port = stream_port(&fp_hex);
                let outcome = library::end_game(
                    &addr,
                    mgmt,
                    port,
                    &identity,
                    pin,
                    &app_id,
                    profile.as_deref(),
                );
                tracing::info!(app = %app_id, ?outcome, "end game");
                console.set_notice(outcome.notice(&title));
                let running = library::fetch_running(&addr, mgmt, port, &identity, pin);
                if shared.fetch_epoch() == epoch {
                    shared.set_running(&running);
                }
            })
            .ok()
    }

    /// Ask this device's own host to start a title on its own screen, on a worker as
    /// `end_game` is; the answer goes to the shell's hold. A record with no pin is refused here:
    /// loopback is never dialed unpinned.
    fn launch_local(
        &self,
        to: &ConsoleHandles,
        mgmt: u16,
        port: u16,
        fp_hex: String,
        app_id: String,
    ) -> Worker {
        let identity = self.identity.clone();
        let console = to.console.clone();
        std::thread::Builder::new()
            .name("punktfunk-local-launch".into())
            .spawn(move || {
                let answer = match trust::parse_hex32(&fp_hex) {
                    Some(pin) => library::launch_local(mgmt, port, &identity, pin, &app_id),
                    None => library::LocalLaunch::Failed(
                        pf_l10n::client::error_mgmt_not_paired().into(),
                    ),
                };
                tracing::info!(app = %app_id, ?answer, "local launch");
                console.set_local_launch(answer);
            })
            .ok()
    }

    #[allow(clippy::too_many_arguments)]
    fn change_install(
        &self,
        to: &ConsoleHandles,
        addr: String,
        mgmt: u16,
        fp_hex: String,
        app_id: String,
        title: String,
        action: library::InstallAction,
    ) -> Worker {
        let shared = to.library.clone();
        let identity = self.identity.clone();
        let pin = trust::parse_hex32(&fp_hex);
        let console = to.console.clone();
        let epoch = shared.fetch_epoch();
        std::thread::Builder::new()
            .name("punktfunk-install".into())
            .spawn(move || {
                let port = stream_port(&fp_hex);
                let outcome =
                    library::change_install(&addr, mgmt, port, &identity, pin, &app_id, action);
                tracing::info!(app = %app_id, ?action, ?outcome, "title install");
                console.set_notice(outcome.notice(action, &title));
                let status = library::fetch_status(&addr, mgmt, port, &identity, pin);
                if shared.fetch_epoch() == epoch {
                    if outcome == library::InstallOutcome::Done
                        && action == library::InstallAction::Remove
                    {
                        shared.set_installed(&app_id, false);
                    }
                    shared.set_downloads(&status.downloads, status.grants);
                    shared.set_running(&status.games);
                }
            })
            .ok()
    }

    /// Hide or show a title for the profile this device is the person of, off the service
    /// thread. What the host took, the cached catalog follows at once: a shown title as the
    /// last hidden list had it. The shell moves the title and shows the line.
    fn set_hidden(&self, to: &ConsoleHandles, cmd: ConsoleCmd) {
        let ConsoleCmd::SetHidden {
            addr,
            mgmt,
            fp_hex,
            profile,
            name,
            app_id,
            title,
            hidden,
        } = cmd
        else {
            return;
        };
        let (console, identity, seen) = (
            to.console.clone(),
            self.identity.clone(),
            self.hidden.clone(),
        );
        let pin = trust::parse_hex32(&fp_hex);
        std::thread::Builder::new()
            .name("punktfunk-hide".into())
            .spawn(move || {
                let api = library::HostApi::new(&addr, mgmt, stream_port(&fp_hex), &identity, pin);
                let outcome = hide::set_hidden(&api, &profile, &app_id, hidden);
                tracing::info!(app = %app_id, hidden, ?outcome, "title visibility for a profile");
                let done = outcome == hide::Outcome::Done;
                if done {
                    let seen = seen.lock().unwrap_or_else(|e| e.into_inner());
                    let back = seen.iter().find(|g| g.id == app_id).filter(|_| !hidden);
                    pf_client_core::library_cache::note_hidden(
                        &fp_hex,
                        Some(&profile),
                        &app_id,
                        back,
                    );
                }
                let notice = outcome.notice(hidden, &title, &name);
                console.set_hide_answer(HideAnswer {
                    fp_hex,
                    profile,
                    app_id,
                    hidden,
                    done,
                    notice,
                });
            })
            .ok();
    }

    /// What a profile hides, for the shell's hidden shelf, then their posters as a shelf's come.
    fn fetch_hidden(
        &self,
        to: &ConsoleHandles,
        addr: String,
        mgmt: u16,
        fp_hex: String,
        profile: String,
    ) {
        let (console, identity, seen) = (
            to.console.clone(),
            self.identity.clone(),
            self.hidden.clone(),
        );
        let shared = to.library.clone();
        let pin = trust::parse_hex32(&fp_hex);
        std::thread::Builder::new()
            .name("punktfunk-hidden".into())
            .spawn(move || {
                let api = library::HostApi::new(&addr, mgmt, stream_port(&fp_hex), &identity, pin);
                let games = match hide::fetch_hidden_from(&api, &profile) {
                    Ok(games) => games,
                    Err(e) => {
                        tracing::info!(%addr, error = %e, "hidden titles did not load");
                        let why = HiddenAnswer::Failed(e.to_string());
                        return console.set_hidden_list(&fp_hex, &profile, why);
                    }
                };
                *seen.lock().unwrap_or_else(|e| e.into_inner()) = games.clone();
                let listed = HiddenAnswer::Listed(to_model(&games));
                console.set_hidden_list(&fp_hex, &profile, listed);
                let base = library::base_url(&addr, mgmt);
                let jobs: VecDeque<(String, Vec<String>)> = (games.iter())
                    .map(|g| (g.id.clone(), g.art.poster_candidates(&base)))
                    .filter(|(_, candidates)| !candidates.is_empty())
                    .collect();
                if jobs.is_empty() {
                    return;
                }
                let rx = library::spawn_art_fetch(api, jobs);
                while let Ok((id, bytes)) = rx.recv_blocking() {
                    shared.push_art(id, bytes);
                }
            })
            .ok();
    }

    /// Each host the list shows at `addr:port`, as its row names it, then the bare address,
    /// which names an identity no row holds. A pairing there saves the one that answered
    /// ([`trust::answered_as`]): both OS installs of a dual-boot box sit at one address, and
    /// the first row is not necessarily the one that answers. A host not yet saved carries its
    /// advert's MACs; a saved one carries none, so the store keeps its own.
    fn listed_at(&mut self, addr: &str, port: u16) -> Vec<HostTarget> {
        let rows = self.rows();
        let advert = |r: &HostRow| {
            (self.discovered.values())
                .filter(|_| !r.saved)
                .find(|d| trust::same_pin(&d.fp_hex, &r.fp_hex) == Some(true))
                .map(HostTarget::advert)
        };
        (rows.into_iter())
            .filter(|r| r.addr == addr && r.port == port)
            .map(|r| {
                let advert = advert(&r);
                let mut host = HostTarget::typed(r.name, r.addr, r.port).dialing(&r.fp_hex);
                if let Some(heard) = advert {
                    (host.mac, host.pq) = (heard.mac, heard.pq);
                }
                host
            })
            .chain([HostTarget::typed(addr.into(), addr.into(), port)])
            .collect()
    }

    /// Run one pairing (`ask`: the PIN ceremony or a request access, each with its save) on
    /// its own thread and report it under `req` as Busy, then Paired or Failed. A later
    /// pairing makes this answer stale. `ask` gets the flag a `CancelPair` under `req` sets.
    fn run_pairing(
        &mut self,
        at: usize,
        req: RequestKey,
        wording: fn(&punktfunk_core::PunktfunkError) -> String,
        ask: impl FnOnce(
                &(String, String),
                Arc<AtomicBool>,
            ) -> Result<trust::Paired, punktfunk_core::PunktfunkError>
            + Send
            + 'static,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        let asker = &mut self.consoles[at];
        asker.pair_cancel = Some((req.clone(), cancel.clone()));
        let console = asker.handles.console.clone();
        let pair_gen = asker.pair_gen.clone();
        let say = move |phase| {
            console.set_pair(PairStatus {
                req: req.clone(),
                phase,
            })
        };
        say(PairPhase::Busy);
        let identity = self.identity.clone();
        let generation = pair_gen.fetch_add(1, Ordering::SeqCst) + 1;
        std::thread::Builder::new()
            .name("punktfunk-pair".into())
            .spawn(move || {
                let current = || pair_gen.load(Ordering::SeqCst) == generation;
                match ask(&identity, cancel) {
                    Ok(paired) => {
                        if !current() {
                            return;
                        }
                        match paired.saved {
                            Ok(()) => say(PairPhase::Paired { key: paired.fp_hex }),
                            // Not "Paired": the pin is gone by the next launch.
                            Err(e) => say(PairPhase::Failed(pf_l10n::client::pair_saved_failed(
                                format!("{e:#}"),
                            ))),
                        }
                    }
                    Err(e) => {
                        // Cause-specific wording (wrong PIN vs not-armed vs unreachable
                        // vs a typed host rejection) — shared with every other surface.
                        if current() {
                            say(PairPhase::Failed(wording(&e)));
                        }
                    }
                }
            })
            .ok();
    }

    /// A manual entry has no pin. A worker asks who answers at its address
    /// ([`trust::add_typed`]): a saved host's address joins that host's card, said in a notice.
    /// Anything else edits the placeholder at the address or files one. Then the loop sweeps.
    fn save_host(&mut self, to: &ConsoleHandles, name: String, addr: String, port: u16) {
        let (console, bus) = (to.console.clone(), to.bus.clone());
        let resweep = self.resweep.clone();
        let thread = std::thread::Builder::new().name("punktfunk-addhost".into());
        let _ = thread.spawn(move || {
            match trust::add_typed(&trust::HostEdit::typed(name, addr, port)) {
                Ok(trust::TypedAdd::Joined { name, .. }) => {
                    console.set_notice(pf_l10n::client::hosts_address_joined(name));
                }
                Ok(trust::TypedAdd::Saved(_)) => {}
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "saving known hosts");
                    console.set_notice(pf_l10n::client::error_save_failed(format!("{e:#}")));
                }
            }
            resweep.store(true, Ordering::SeqCst);
            bus.nudge();
        });
    }

    /// Edited in place, never removed and re-added: the pin, the learned MACs, the pinned
    /// cards and the preset binding hang off this record. A blank name is no edit.
    fn update_host(
        &mut self,
        to: &ConsoleHandles,
        key: CardKey,
        name: String,
        addr: String,
        port: u16,
    ) {
        let edit = trust::HostEdit::typed(name, addr, port);
        let found = self.edit_host(to, &key, "edit", |h| {
            h.apply_edit(&edit);
            true
        });
        if found {
            self.last_probe = None; // the address moved
        }
    }

    /// One edit of a saved host's Addresses list, by `f`, which says whether it changed the
    /// record. A change probes the hosts again: the host may answer at another address now.
    fn edit_addresses(
        &mut self,
        to: &ConsoleHandles,
        key: &str,
        f: impl FnOnce(&mut trust::KnownHost) -> bool,
    ) {
        let mut changed = false;
        self.edit_host(to, &CardKey::parse(key), "address edit", |h| {
            changed = f(h);
            changed
        });
        if changed {
            self.last_probe = None;
        }
    }

    fn forget_host(&mut self, to: &ConsoleHandles, key: CardKey) {
        match orchestrate::forget_host(|known| known.index_of_key(&key)) {
            Ok(Some(gone)) => {
                tracing::info!(name = %gone.name, addr = %gone.addr, "host forgotten")
            }
            Ok(None) => {
                tracing::warn!(key = key.as_str(), "forget for an unknown host — ignoring");
                return;
            }
            Err(e) => self.save_failed(to, &e),
        }
        // It may still be advertising, in which case it comes straight back as a
        // DISCOVERED row — unsaved and unpaired, which is the honest state.
        self.last_probe = None;
    }

    fn unpair_host(&self, to: &ConsoleHandles, key: CardKey) {
        match orchestrate::unpair_host(|known| known.index_of_key(&key)) {
            Ok(Some(host)) => tracing::info!(name = %host.name, "host unpaired"),
            Ok(None) => tracing::warn!(key = key.as_str(), "unpair for an unknown host — ignoring"),
            Err(e) => self.save_failed(to, &e),
        }
    }

    fn wake(&mut self, at: usize, key: CardKey, then_connect: bool, req: RequestKey) {
        if let Some(c) = self.consoles[at].wake_cancel.take() {
            c.store(true, Ordering::SeqCst);
        }
        let Some(row) = self.rows().into_iter().find(|r| r.key == key.as_str()) else {
            return;
        };
        let known = trust::KnownHosts::load();
        let host =
            (known.index_of_key(&key)).map(|i| orchestrate::HostTarget::from(&known.hosts[i]));
        let Some(host) = host.filter(|h| !h.mac.is_empty()) else {
            // Nothing to send: end the takeover the shell opened for this wake.
            self.consoles[at].handles.console.set_wake(Some(WakeStatus {
                req,
                key: row.key,
                name: row.name,
                seconds: 0,
                timed_out: true,
                online: false,
                then_connect,
            }));
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let asker = &mut self.consoles[at];
        asker.wake_cancel = Some(cancel.clone());
        let (slot, bus) = (asker.woken.from_wake.clone(), asker.handles.bus.clone());
        let woken = move |status| {
            *slot.lock().unwrap() = Some(status);
            bus.nudge();
        };
        spawn_wake(
            asker.handles.console.clone(),
            woken,
            row,
            host,
            then_connect,
            req,
            cancel,
        );
    }

    fn set_pin(&self, to: &ConsoleHandles, key: CardKey, preset_id: String, pin: bool) {
        // Presentation only (client-settings-profiles.md §5.2a): order = card order; never
        // touches `preset_id` (the default binding).
        self.edit_host(to, &key, "pin toggle", |h| h.set_pinned(&preset_id, pin));
        // `run` refreshes the rows right after this drain, so the carousel and
        // the pin screen reflect the new card within the same service pass.
    }

    fn bind_preset(
        &self,
        to: &ConsoleHandles,
        key: CardKey,
        game: Option<String>,
        preset_id: Option<String>,
    ) {
        // The BINDING half of the preset pair — `KnownHost::preset_id` for the
        // host, `game_presets` for one title. `SetPin` above is the presentation
        // half and never touches either; this never touches the pins. Same store
        // discipline, same refresh-after-drain.
        self.edit_host(to, &key, "preset bind", |h| match &game {
            Some(id) => {
                let moved = h.preset_for_game(id) != preset_id.as_deref();
                h.bind_game_preset(id, preset_id.as_deref());
                moved
            }
            None => {
                let moved = h.preset_id != preset_id;
                h.preset_id = preset_id;
                moved
            }
        });
    }

    /// The profile this device plays as on a saved host (`KnownHost::profile`). Same store
    /// discipline as `set_pin`; the next rows carry it to the card.
    fn set_profile(
        &self,
        to: &ConsoleHandles,
        key: CardKey,
        profile: Option<profiles::ProfilePick>,
    ) {
        self.edit_host(to, &key, "profile pick", |h| {
            let changed = h.profile != profile;
            h.profile = profile;
            changed
        });
    }

    fn set_clipboard(&self, to: &ConsoleHandles, key: CardKey, on: bool) {
        // Per-host clipboard trust (`KnownHost::clipboard_sync`) — the host
        // menu's toggle. Same store discipline as `set_pin`.
        self.edit_host(to, &key, "clipboard toggle", |h| {
            let changed = h.clipboard_sync != on;
            h.clipboard_sync = on;
            changed
        });
    }

    /// The host menu's Keep this address (`KnownHost::keep_addr`).
    fn set_keep_address(&self, to: &ConsoleHandles, key: CardKey, on: bool) {
        self.edit_host(to, &key, "keep-address toggle", |h| {
            let changed = h.keep_addr != on;
            h.keep_addr = on;
            changed
        });
    }

    /// One reachability sweep, at most one in flight: [`trust::sweep`], then the `--browse` seed
    /// while it is listed, which is neither saved nor advertised, asked at its address. A paired
    /// host's answer is taken as it comes, and the sweep's as a whole replaces the last one's.
    fn sweep(&self, rows: &[HostRow]) {
        let seed = (self.seed.clone()).filter(|s| rows.iter().any(|r| r.key == s.key));
        let (known, adverts) = (trust::KnownHosts::load(), self.discovered.clone());
        let (swept, heard) = (self.swept.clone(), self.heard.clone());
        let bus = self.consoles[0].handles.bus.clone();
        InFlight::run(&self.probe_inflight, "punktfunk-probe", move || {
            let tell = |key, up| {
                if swept.lock().unwrap().note(key, up) {
                    heard.store(true, Ordering::SeqCst);
                    bus.nudge();
                }
            };
            let mut all = trust::sweep_each(&known, &adverts, &tell);
            if let Some(s) = seed {
                let up = trust::probe_one(&s.addr, s.port, "", trust::PROBE_TIMEOUT);
                all.note(CardKey::parse(&s.key), up);
            }
            *swept.lock().unwrap() = all;
            heard.store(true, Ordering::SeqCst);
            bus.nudge();
        });
    }

    /// Apply `f` to the record `key` names, in the store as it is under its lock, and save
    /// when `f` says it changed. `what` names the edit in the log when the key matches no
    /// record. `true` when it matched one.
    fn edit_host(
        &self,
        to: &ConsoleHandles,
        key: &CardKey,
        what: &str,
        f: impl FnOnce(&mut trust::KnownHost) -> bool,
    ) -> bool {
        let mut found = false;
        let saved = trust::KnownHosts::update_if(|known| {
            let Some(h) = known.index_of_key(key).and_then(|i| known.hosts.get_mut(i)) else {
                tracing::warn!(key = key.as_str(), "{what} for an unknown host — ignoring");
                return None;
            };
            found = true;
            f(h).then_some(())
        });
        if let Err(e) = saved {
            self.save_failed(to, &e);
        }
        found
    }

    /// Apply `f` to the preset catalog and save it. A catalog that can't be read is left as it
    /// is ([`presets::PresetsFile::update`]), and an edit that did not save says so.
    fn edit_presets(&self, to: &ConsoleHandles, f: impl FnOnce(&mut Vec<presets::StreamPreset>)) {
        if let Err(e) = presets::PresetsFile::update(|catalog| f(&mut catalog.presets)) {
            self.save_failed(to, &e);
        }
    }

    /// Say so when an edit of a saved host or a preset is not on disk. The console is the only
    /// surface the user has here: a warning in the log reaches nobody on a TV.
    fn save_failed(&self, to: &ConsoleHandles, e: &impl std::fmt::Display) {
        tracing::warn!(error = %format!("{e:#}"), "console edit not saved");
        to.console
            .set_notice(pf_l10n::client::error_save_failed(format!("{e:#}")));
    }

    /// Keep every paired, reachable saved host's actions, screens and running title warm,
    /// asked at the management port its row shows.
    fn refresh_host_state(&self, rows: &[HostRow]) {
        let row = |h: &trust::KnownHost| {
            let key = h.card_key();
            (rows.iter()).find(|r| r.saved && r.pin.is_none() && r.key == key.as_str())
        };
        library::refresh_host_state(
            &self.stores.known.hosts,
            |h| row(h).is_some_and(|r| r.online),
            |h| row(h).map_or(library::DEFAULT_MGMT_PORT, |r| r.mgmt_port),
        );
    }

    /// The console home's rows, from the stores as the last `refresh` left them.
    fn rows(&mut self) -> Vec<HostRow> {
        self.learn_due |= self.stores.refresh();
        let swept = self.swept.lock().unwrap();
        let mut rows = build_rows(
            &self.stores.known,
            &self.stores.catalog,
            &self.discovered,
            |key| swept.online(key),
            self.seed.as_ref(),
            trust::local::is_this_device,
            self.stores.settings.auto_wake,
        );
        mark_unasked(&mut rows, &swept);
        rows
    }
}

/// Says of each row whether its host has yet to be asked ([`HostRow::unasked`]). One with an invite
/// or no address never is, and this device's own needs no answer.
fn mark_unasked(rows: &mut [HostRow], swept: &trust::Presence) {
    for r in rows {
        let asks = r.invite_ended.is_none() && !r.addr.is_empty() && !r.local;
        r.unasked = asks && !r.online && !swept.asked(&CardKey::parse(r.host_key()));
        r.can_wake &= !r.unasked;
    }
}

/// The console home's rows: the host list's ([`host_list::entries`]), each saved host followed
/// by its pinned preset cards (client-settings-profiles.md §5.2a), then a still-uncovered
/// `--browse` seed. `home::arrange` applies the player's sort; the Apple and Android producers
/// send the same order (`clients/shared/host-row-vectors.json`). `answered` says whether a row
/// key's host answered the last sweep; `here` whether a fingerprint is this device's own host
/// ([`trust::local::is_this_device`]), which never wakes from here. `auto_wake` is the setting:
/// off, a saved row says so, and OK on it dials without a wake.
fn build_rows(
    known: &trust::KnownHosts,
    catalog: &pf_client_core::presets::PresetsFile,
    discovered: &discovery::Adverts,
    answered: impl Fn(&CardKey) -> bool,
    seed: Option<&HostRow>,
    here: impl Fn(&str) -> bool,
    auto_wake: bool,
) -> Vec<HostRow> {
    let chip = |p: &pf_client_core::presets::StreamPreset| pf_console_ui::PresetChip {
        id: p.id.clone(),
        name: p.name.clone(),
        accent: p.accent.clone(),
        // Only the speed test reads this: a preset that PINS bitrate is the layer its
        // host streams at, so the console must not offer to write the global instead.
        bitrate_kbps: p.overrides.bitrate_kbps,
        host_screen: p.overrides.host_screen.clone(),
    };
    let entries = host_list::entries(known, discovered, &answered, here);
    let mut rows: Vec<HostRow> = (entries.into_iter())
        .flat_map(|e| {
            let row = HostRow {
                key: e.key.as_str().into(),
                id: e.host.id.clone(),
                name: host_display_name(&e.host.name, &e.host.addr),
                addr: e.host.addr.clone(),
                port: e.host.port,
                fp_hex: e.host.pin_or_empty().into(),
                saved: e.record.is_some(),
                online: e.online,
                mgmt_port: e.host.mgmt_port.unwrap_or(library::DEFAULT_MGMT_PORT),
                os: e.os.clone(),
                local: e.local,
                ..HostRow::default()
            };
            // A host only advertised is not paired: there is nothing it lets this device do,
            // and no identity to ask what it is running.
            let Some(h) = &e.record else {
                return vec![row];
            };
            let row = HostRow {
                paired: h.paired,
                invite_ended: h.invite.as_ref().map(|i| i.ended),
                can_wake: h.invite.is_none() && !e.online && !h.mac.is_empty() && !e.local,
                auto_wake_off: !auto_wake,
                clipboard_sync: h.clipboard_sync,
                keep_addr: h.keep_addr,
                addrs: h.addr_rows(),
                last_used: h.last_used,
                // Whatever this host last told us it lets this device do to it. Empty
                // until the first refresh answers, and empty forever for a host that has
                // no such route or a device without the grant — the menu simply has no
                // power rows then.
                actions: pf_client_core::host_actions::cached(&h.fp_hex)
                    .into_iter()
                    .map(|a| pf_console_ui::HostAction {
                        label: a.label().to_string(),
                        id: a.id,
                        danger: a.danger,
                        available: a.available,
                        unavailable_reason: a.unavailable_reason.unwrap_or_default(),
                    })
                    .collect(),
                bound_preset: (h.preset_id.as_deref())
                    .and_then(|id| catalog.find_by_id(id))
                    .map(chip),
                // What this host last said it has up, from the same kind of TTL'd cache the
                // actions come from. Empty until the first refresh answers — and for
                // an unpaired host, which has nothing to authenticate the ask with.
                running: library::now_playing(&h.fp_hex),
                resume: library::resume_game(&h.fp_hex),
                // Ids straight through, dangling ones included: the bind screen only
                // compares, and a deleted preset falls back at resolve, not here.
                game_presets: h.game_presets.clone(),
                profile: h.profile.clone(),
                // What this host last said this device may stream, from the same kind of cache.
                screens: pf_client_core::display_targets::cached(&h.fp_hex),
                ..row
            };
            // A pinned card shares the primary tile's live state; its own key lets
            // cursor-follow and the wake path address the card itself.
            let pins = (h.resolved_pins(catalog).into_iter())
                .map(|p| HostRow {
                    key: e.key.pinned(&p.id).as_str().into(),
                    pin: Some(chip(p)),
                    bound_preset: None,
                    ..row.clone()
                })
                .collect::<Vec<_>>();
            std::iter::once(row).chain(pins).collect()
        })
        .collect();

    if let Some(seed) = seed {
        if !rows
            .iter()
            .any(|r| r.addr == seed.addr && r.port == seed.port)
        {
            let mut seed = seed.clone();
            seed.online = answered(&CardKey::parse(&seed.key));
            rows.push(seed);
        }
    }
    rows
}

/// The wake-and-wait thread (one per wake): [`orchestrate::wake_and_wait`] for the saved host
/// of `row`. The thread reports each tick under `req`; the shell reads `online`/`timed_out` and
/// acts. A woken host's address is saved, and its online status goes to `woken` for `run` to
/// send after the rows that carry it.
fn spawn_wake(
    console: ConsoleShared,
    woken: impl FnOnce(WakeStatus) + Send + 'static,
    row: HostRow,
    host: orchestrate::HostTarget,
    then_connect: bool,
    req: RequestKey,
    cancel: Arc<AtomicBool>,
) {
    std::thread::Builder::new()
        .name("punktfunk-wake".into())
        .spawn(move || {
            let status = |seconds: u64, timed_out, online| WakeStatus {
                req: req.clone(),
                key: row.key.clone(),
                name: row.name.clone(),
                seconds: seconds as u32,
                timed_out,
                online,
                then_connect,
            };
            let mut seconds = 0;
            let ended = orchestrate::wake_and_wait(&host, |tick| {
                // A cancelled thread stops; a tick already in flight lands on no card, as the
                // shell closed this wake's before it sent `CancelWake`.
                if cancel.load(Ordering::SeqCst) {
                    return false;
                }
                // Timed out → the card waits for Retry / Cancel; a retry spawns a fresh
                // thread.
                seconds = tick.seconds;
                let timed_out = tick.outcome == Some(WakeOutcome::TimedOut);
                console.set_wake(Some(status(seconds, timed_out, false)));
                true
            });
            if let orchestrate::Woken::At(at) = ended {
                // The pin answered there, so the card moves, unless it keeps its address.
                trust::rekey_addr(&row.fp_hex, &at.addr, at.port);
                woken(status(seconds, false, true));
            }
        })
        .ok();
}

/// The stream port of the saved host `fp_hex` pins, where its management API answers without
/// TCP. 0 with no such record: HTTPS alone. Reads the hosts file, so call it on a worker.
fn stream_port(fp_hex: &str) -> u16 {
    trust::KnownHosts::load()
        .find_by_fp(fp_hex)
        .map_or(0, |h| h.port)
}

/// Open a shelf off the service thread through [`library::open_shelf`], then stream its poster
/// art into the shared model as results land (the renderer drains `push_art` per frame).
/// `(port, mgmt)`: the stream port the management tunnel tries first, then the HTTPS port.
/// `profile`: the library as that profile plays it. `macs`, given with Auto-wake on, wake the
/// host and keep it asked across its boot. A cached shelf outranks a failure: the titles stay,
/// marked offline, and a launch wakes and dials the host on its own. A live shelf is then
/// watched ([`library::watch_shelf`]) until a newer fetch owns the model: each change replaces
/// the titles in place and fetches posters for the new ones. The other pictures are fetched as
/// pages ask for them ([`Pictures`]), from the first titles on.
fn spawn_fetch(
    shared: LibraryShared,
    addr: String,
    (port, mgmt): (u16, u16),
    identity: (String, String),
    (fp_hex, profile): (String, Option<String>),
    macs: Vec<String>,
    req: RequestKey,
) -> Worker {
    // Drops what an older fetch left; the list and phase land only under `req`.
    shared.begin_fetch();
    std::thread::Builder::new()
        .name("punktfunk-library".into())
        .spawn(move || {
            // A waking host is asked for minutes: each write first asks if this fetch is current.
            let mine = || shared.fetch_epoch() == req.epoch;
            if let Ok(path) = std::env::var("PUNKTFUNK_FAKE_LIBRARY") {
                load_fake(&shared, &req, &path);
                return;
            }
            let mut host = HostTarget::typed(String::new(), addr.clone(), port).dialing(&fp_hex);
            (host.mgmt_port, host.mac) = (Some(mgmt), macs);
            let wake = !host.mac.is_empty();
            let pictures = Pictures::new(&shared, req.epoch, host.api(&identity));
            // The titles the covers are for: the host's, else the cached ones a silent host left.
            let mut shelf = Vec::new();
            let seq = library::open_shelf(&host, profile.as_deref(), &identity, wake, |step| {
                if !mine() {
                    return false;
                }
                match step {
                    ShelfStep::Cached(games) => {
                        pictures.show(games);
                        shared.set_games_cached(&req, to_model(games));
                        shelf = games.to_vec();
                    }
                    ShelfStep::Waking => shared.set_stale(pf_console_ui::Stale::Waking),
                    ShelfStep::Live(games) => {
                        pictures.show(games);
                        shared.set_games(&req, to_model(games));
                        shelf = games.to_vec();
                    }
                    ShelfStep::Running(games) => shared.set_running(games),
                    ShelfStep::Offline(e) => {
                        tracing::info!(%addr, error = %e,
                            "library fetch failed; keeping the cached shelf");
                        shared.set_stale(pf_console_ui::Stale::Offline);
                    }
                    ShelfStep::Failed(e) => {
                        let error = LibraryPhase::Error {
                            title: pf_l10n::client::lib_load_failed().into(),
                            body: e.to_string(),
                            can_retry: e.can_retry(),
                            pair: e.needs_pairing(),
                        };
                        shared.set_phase(&req, error);
                    }
                }
                true
            });
            let base = library::base_url(&addr, mgmt);
            if !push_posters(&shared, &host.api(&identity), &base, &shelf, &mine) {
                return;
            }
            let Some(since) = seq else {
                return;
            };
            // `spawn_fetch` would begin a fetch, which ends this watch: a change only replaces
            // the titles under the same request.
            let mut shown: HashSet<String> = shelf.into_iter().map(|g| g.id).collect();
            let profile = profile.as_deref();
            library::watch_shelf(&host, profile, &identity, since, mine, |games| {
                pictures.show(games);
                shared.set_games(&req, to_model(games));
                let new: Vec<_> = (games.iter())
                    .filter(|g| !shown.contains(&g.id))
                    .cloned()
                    .collect();
                shown = games.iter().map(|g| g.id.clone()).collect();
                push_posters(&shared, &host.api(&identity), &base, &new, &mine)
            });
        })
        .ok()
}

/// Fetches the posters of `games` into the shared model, as they land. `false` once a newer
/// fetch owns the model.
fn push_posters(
    shared: &LibraryShared,
    api: &library::HostApi,
    base: &str,
    games: &[library::GameEntry],
    mine: &dyn Fn() -> bool,
) -> bool {
    let jobs: VecDeque<(String, Vec<String>)> = (games.iter())
        .map(|g| (g.id.clone(), g.art.poster_candidates(base)))
        .filter(|(_, candidates)| !candidates.is_empty())
        .collect();
    if jobs.is_empty() {
        return mine();
    }
    let rx = library::spawn_art_fetch(api.clone(), jobs);
    while let Ok((id, bytes)) = rx.recv_blocking() {
        if !mine() {
            return false;
        }
        shared.push_art(id, bytes);
    }
    mine()
}

/// The wire catalog in the shell's own terms.
///
/// One conversion, because there are four callers (a live fetch, a cached one, the hidden
/// shelf and the dev hook) and one that quietly dropped a field would be a shelf missing its
/// launcher grouping or its platform line on one path only.
///
/// `running` is deliberately NOT derived here: it is host state that arrives from `/status`,
/// separately and later, and the catalog this reads from is the same shape that gets written to
/// the disk cache. Seeding it from a catalog would be how a cached shelf comes back claiming a
/// game is up because it was up the last time anybody looked.
fn to_model(games: &[library::GameEntry]) -> Vec<LibraryGame> {
    games
        .iter()
        .map(|g| LibraryGame {
            id: g.id.clone(),
            title: g.title.clone(),
            store: g.store.clone(),
            launcher: g.is_launcher(),
            icon: g.icon_token().unwrap_or_default().to_string(),
            platform: g.platform.clone(),
            developer: g.developer.clone(),
            year: g.release_year,
            genres: g.genres.clone(),
            description: g.description.clone(),
            players: g.players,
            art: g.art.clone(),
            age_ratings: g.age_ratings.clone(),
            stats: g.stats,
            running: false,
            endable: false,
            resumable: false,
            install: g.install.clone().map(Into::into),
            overrides: g.overrides.clone(),
        })
        .collect()
}

/// The input test of each console that runs one: its side, the controller it names, and the
/// console its readings go to.
fn pad_tests(consoles: &[Console]) -> Vec<pf_client_core::gamepad::PadTest> {
    (consoles.iter())
        .filter_map(|c| {
            let console = c.handles.console.clone();
            Some(pf_client_core::gamepad::PadTest {
                side: c.side,
                pad: c.pad_test?,
                sink: Box::new(move |r| console.set_pad_test(pad_test_state(r))),
            })
        })
        .collect()
}

/// The input test's names for a pad reading: Xbox positions, the drawn pads' paddle and
/// trackpad names, a trigger past half travel as held, and a finger as its pad's axes.
fn pad_test_state(r: PadReading) -> PadTestState {
    const AXES: [&str; 6] = ["LX", "LY", "RX", "RY", "LT", "RT"];
    let mut held = PadTestState::held_names(r.buttons);
    if r.left_pad {
        held.push("LPad".to_string());
    }
    for (name, v) in [("LT", r.axes[4]), ("RT", r.axes[5])] {
        if v > 0.5 {
            held.push(name.to_string());
        }
    }
    let mut axes: Vec<(String, f32)> = AXES
        .iter()
        .zip(r.axes)
        .map(|(n, v)| ((*n).to_string(), v))
        .collect();
    for (pad, finger) in ["Touchpad", "LPad"].into_iter().zip(r.fingers) {
        if let Some((x, y)) = finger {
            axes.push((format!("{pad}X"), x));
            axes.push((format!("{pad}Y"), y));
        }
    }
    PadTestState {
        held,
        axes,
        leave: r.leave,
        ..PadTestState::default()
    }
}

/// Dev hook: entries from a JSON file; portrait paths starting with `/` load from disk.
fn load_fake(shared: &LibraryShared, req: &RequestKey, path: &str) {
    let games: Vec<library::GameEntry> = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    for g in &games {
        if let Some(p) = g.art.portrait.as_deref().filter(|p| p.starts_with('/')) {
            if let Ok(bytes) = std::fs::read(p) {
                shared.push_art(g.id.clone(), bytes);
            }
        }
    }
    shared.set_games(req, to_model(&games));
}

mod pictures;
mod power;
mod update;

#[cfg(test)]
mod tests;
