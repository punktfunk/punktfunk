//! A launch on its way to a stream: the connect thread, what it dialled, and the plan for
//! leaving the title afterwards.

use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result};
use pf_client_core::library::GameOverrides;
use pf_client_core::ring::RingFacts;
use pf_client_core::settings::StreamSurface;
use punktfunk_core::client::PqPin;
use punktfunk_core::config::{CompositorPref, Mode};
use punktfunk_core::quic::v2::hello::ScreenWish;

use super::App;
use crate::core::model::{ConnectTarget, Persisted};
use crate::core::settings::ConsoleSettings;
use crate::platform::PadKind;
use crate::service::Service;
use crate::services::power::ExitPlan;
use crate::services::store::console::ConsoleStore;
use crate::services::store::{self, shared};
use crate::session;
use crate::session::timeline::queued_present_priority;

/// A connect in flight. Dropping it cancels the attempt and winds a landed session down off the
/// calling thread.
pub(super) struct PendingConnect {
    handle: Option<std::thread::JoinHandle<Result<session::Connected>>>,
    attempt: Arc<session::ConnectAttempt>,
}

impl PendingConnect {
    pub(super) fn is_finished(&self) -> bool {
        self.handle
            .as_ref()
            .is_none_or(std::thread::JoinHandle::is_finished)
    }

    /// Once, while the host's operator decides about this console: the code that operator sees.
    pub(super) fn take_pending(&self) -> Option<String> {
        self.attempt.take_pending()
    }

    /// The connect's result, and what its dial changed of the host's ML-DSA-87 pin, which is
    /// kept whether the connect landed or not.
    pub(super) fn join(mut self) -> (Result<session::Connected>, Option<PqPin>) {
        let joined = self.handle.take().expect("pending connect handle").join();
        let connected =
            joined.unwrap_or_else(|_| Err(anyhow::anyhow!("the connect thread panicked")));
        (connected, self.attempt.pq_pin())
    }
}

impl Drop for PendingConnect {
    fn drop(&mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        self.attempt.cancel();
        let joiner = std::thread::spawn(move || {
            if let Ok(Ok(connected)) = handle.join() {
                super::teardown(connected);
            }
        });
        let mut abandoned = ABANDONED.lock().unwrap_or_else(PoisonError::into_inner);
        abandoned.retain(|j| !j.is_finished());
        abandoned.push(joiner);
    }
}

/// Joiners left by dropped connects. Only the exit waits on them: the host refuses a power
/// action while a session it holds for us is still live.
static ABANDONED: Mutex<Vec<std::thread::JoinHandle<()>>> = Mutex::new(Vec::new());

pub(super) fn await_abandoned() {
    let abandoned = std::mem::take(&mut *ABANDONED.lock().unwrap_or_else(PoisonError::into_inner));
    for joiner in abandoned {
        let _ = joiner.join();
    }
}

/// A launch handed from the menu to the stream loop.
pub(super) struct ConnectOutcome {
    pub connected: Result<session::Connected>,
    /// What was dialled, so a lost link can be dialled again.
    pub target: ConnectTarget,
    pub settings: store::Settings,
}

/// Whether the stream takes the size of the console's output, and so follows it into a dock.
pub(super) fn follows_output(settings: &store::Settings) -> bool {
    settings.follows_output()
}

/// The mode to ask for on this console's output and the size the host scales it to
/// ([`store::Settings::stream_ask`]), with what the host set for the launched game fitted to that
/// output: its lines and rate never go above the panel, and the size never above the codec's wall.
pub(super) fn launch_mode(
    settings: &store::Settings,
    native: Mode,
    overrides: Option<&GameOverrides>,
) -> (Mode, Option<(u32, u32)>) {
    settings.stream_ask(native, StreamSurface::Output, overrides)
}

/// Starts the connect on its own thread, with this console's automatic-bitrate limits.
/// `waits_for_approval` is [`session::ConnectParams::waits_for_approval`].
pub(super) fn spawn(
    app: &App,
    target: ConnectTarget,
    settings: store::Settings,
    native: Mode,
    waits_for_approval: bool,
) -> Result<PendingConnect> {
    let attempt = Arc::new(session::ConnectAttempt::default());
    let worker_attempt = attempt.clone();
    let media = app.media.clone();
    let identity = app.identity.clone();
    let device_name = app.title.name.to_string();
    let (abr_max_mbps, abr_probe_kbps) = (app.title.abr_max_mbps, app.title.abr_probe_kbps);
    std::thread::Builder::new()
        .name("pf-connect".into())
        .spawn(move || {
            let (mode, view) = launch_mode(&settings, native, target.overrides.as_ref());
            tracing::info!(
                ?view,
                "requesting {}x{}@{}",
                mode.width,
                mode.height,
                mode.refresh_hz
            );
            session::connect(
                &session::ConnectParams {
                    host: target.host,
                    port: target.port,
                    mode,
                    view,
                    bitrate_kbps: settings.bitrate_kbps,
                    abr_max_mbps,
                    abr_probe_kbps,
                    pyrowave_bpp_x100: settings.pyrowave_bpp_x100(),
                    hdr_enabled: settings.hdr_enabled,
                    ten_bit_sdr: settings.ten_bit_sdr,
                    audio_channels: settings.audio_channels,
                    identity,
                    device_name,
                    pin: Some(target.fingerprint),
                    pq: target.pq,
                    launch: target.launch,
                    profile: target.profile,
                    take_over: target.take_over,
                    timeout: crate::services::budget::CONNECT,
                    waits_for_approval,
                    codec: settings.codec_pref(),
                    compositor: CompositorPref::from_name(&settings.compositor)
                        .unwrap_or(CompositorPref::Auto),
                    gamepad_type: settings.gamepad_type(),
                    // Pad-only: the host draws the cursor.
                    cursor_capture: true,
                    // No console here offers Controller haptics: Controller rumble turns the
                    // coils off too.
                    pad_audio_caps: session::haptics::caps(
                        media.audio.as_ref(),
                        settings.pad_rumble,
                        &settings.pad_speaker,
                    ),
                    present_priority: queued_present_priority(&settings),
                    // A spelling the wire can't carry is no wish.
                    screen_wish: ScreenWish::parse(&settings.host_screen),
                },
                &media,
                &worker_attempt,
            )
        })
        .map(|handle| PendingConnect {
            handle: Some(handle),
            attempt,
        })
        .context("spawn connect thread")
}

/// What the console committed to launch.
pub(super) struct Launch {
    pub addr: String,
    pub port: u16,
    pub fp_hex: String,
    /// The ML-DSA-87 fingerprint in the host's advert, for a host with no record.
    pub advert_pq: Option<[u8; 32]>,
    pub launch: Option<String>,
    /// What was picked: the game that `launch` names, else the host.
    pub title: String,
    pub preset: Option<String>,
    pub profile: Option<String>,
    pub take_over: bool,
    /// What the host set for the game, from the library it was picked in.
    pub overrides: Option<GameOverrides>,
}

/// A connect in flight with what it dialled and the session settings.
pub(super) type Started = (PendingConnect, ConnectTarget, store::Settings);

/// Resolves a launch against the document and starts its connect. `pad` is the first pad in
/// hand, which "Automatic" names as the session's default kind.
pub(super) fn start(
    store: &Arc<ConsoleStore>,
    app: &App,
    want: Launch,
    native: Mode,
    overlay: Option<&pf_client_core::presets::SettingsOverlay>,
    pad: Option<PadKind>,
) -> Result<Started> {
    let state = store.snapshot();
    let settings = session_settings(&state, &want, overlay, pad);
    let target = target(&state, want)?;
    let handle = spawn(app, target.clone(), settings.clone(), native, true)?;
    Ok((handle, target, settings))
}

/// The settings a launch streams with: the host's and the preset's, a test run's overlay, then
/// what the host set for the game. "Automatic" names `pad`, the first pad in hand, last.
fn session_settings(
    state: &Persisted,
    want: &Launch,
    overlay: Option<&pf_client_core::presets::SettingsOverlay>,
    pad: Option<PadKind>,
) -> store::Settings {
    let mut settings = shared::launch_settings(
        state,
        &want.fp_hex,
        &want.addr,
        want.port,
        want.launch.as_deref(),
        want.preset.as_deref(),
    );
    if let Some(overlay) = overlay {
        settings = overlay.apply(&settings);
        settings.clamp_to_caps();
        tracing::info!(
            "test run: settings for this run codec={} bitrate_kbps={} {}x{}@{} pyrowave_bpp={} hdr={}",
            settings.codec,
            settings.bitrate_kbps,
            settings.width,
            settings.height,
            settings.refresh_hz,
            settings.pyrowave_bpp,
            settings.hdr_enabled,
        );
    }
    // The game's HDR and pad replace the player's before the pad in hand resolves "Automatic".
    if let Some(overrides) = &want.overrides {
        settings.apply_game_overrides(overrides);
    }
    if let Some(pad) = pad {
        settings.set_gamepad_type(super::pads::resolve_kind(settings.gamepad_type(), pad));
    }
    settings
}

/// What a launch dials: the pin of the record the shell's row names ([`shared::resolve`]), else
/// the one the shell sent, and the ML-DSA-87 pin of the record that pin names. Only a host with
/// no record is held to its advert's: anything on the network can send one.
fn target(state: &Persisted, want: Launch) -> Result<ConnectTarget> {
    let known = shared::resolve(&state.known_hosts, &want.fp_hex, &want.addr, want.port)
        .map(|i| &state.known_hosts[i]);
    let fingerprint = known
        .and_then(crate::core::model::KnownHost::fingerprint)
        .or_else(|| shared::parse_fp(&want.fp_hex))
        .context("that host isn't paired with this console yet")?;
    let named = known.map(|h| &h.name).filter(|n| !n.is_empty());
    let host_name = match (named, &want.launch) {
        (Some(name), _) => name.clone(),
        (None, None) => want.title.clone(),
        (None, Some(_)) => want.addr.clone(),
    };
    Ok(ConnectTarget {
        host: want.addr,
        port: want.port,
        fingerprint,
        host_name,
        launch: want.launch,
        title: want.title,
        profile: want.profile,
        take_over: want.take_over,
        pq: match state.named(&fingerprint) {
            Some(host) => host.pq(),
            None => want.advert_pq.map(PqPin::Pending),
        },
        overrides: want.overrides,
    })
}

/// What the ring says of a stream of `target` before the session tells it more: its host, and the
/// game that it plays.
pub(super) fn names(target: &ConnectTarget) -> RingFacts {
    let game = target.launch.clone().map(|id| (id, target.title.clone()));
    RingFacts {
        addr: target.host.clone(),
        fp_hex: pf_client_core::trust::hex(&target.fingerprint),
        host_name: target.host_name.clone(),
        streamed_game: game,
        ..RingFacts::default()
    }
}

/// What to do on the way out to `host`, the one streamed last: only a host that answered its
/// last reachability check, since a host already down costs the whole budget. The plan names the
/// host; its certificates are read when it runs, so a pin a later dial kept is used.
pub(super) fn exit_plan(service: &Service, host: Option<[u8; 32]>) -> Option<ExitPlan> {
    let state = service.store.snapshot();
    let known = state.named(&host?)?;
    known.exit_action.action_id()?;
    if !service.is_online(known) {
        tracing::debug!("exit action skipped: {} was not reachable", known.addr);
        return None;
    }
    Some(ExitPlan {
        addr: known.addr.clone(),
        mgmt_port: known
            .mgmt_port
            .unwrap_or(crate::services::library::DEFAULT_MGMT_PORT),
        name: known.fingerprint()?,
        action: known.exit_action,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::GamepadType;
    use pf_client_core::trust::hex;

    fn record(addr: &str, fp: u8) -> crate::core::model::KnownHost {
        let mut h = crate::core::model::KnownHost {
            shared: pf_client_core::trust::KnownHost {
                addr: addr.into(),
                port: 9777,
                ..Default::default()
            },
            ..Default::default()
        };
        h.set_fingerprint([fp; 32]);
        h
    }

    fn want(addr: &str, fp_hex: String) -> Launch {
        Launch {
            addr: addr.into(),
            port: 9777,
            fp_hex,
            advert_pq: Some([9; 32]),
            launch: None,
            title: "Living Room PC".into(),
            preset: None,
            profile: None,
            take_over: false,
            overrides: None,
        }
    }

    /// A launch dials the record's ML-DSA-87 pin beside its name; a record without one, none. A
    /// host with no record is held to its advert.
    #[test]
    fn a_target_carries_the_records_pin() {
        let pin = PqPin::Confirmed([7; 32]);
        let mut state = Persisted {
            known_hosts: vec![record("10.0.0.2", 0x11), record("10.0.0.3", 0x22)],
            ..Persisted::default()
        };
        state.known_hosts[0].set_pq(Some(pin));
        let dialed = target(&state, want("10.0.0.2", String::new())).unwrap();
        assert_eq!((dialed.fingerprint, dialed.pq), ([0x11; 32], Some(pin)));
        let unpinned = target(&state, want("10.0.0.3", String::new())).unwrap();
        assert_eq!(unpinned.pq, None, "never the advert's");
        assert!(target(&state, want("10.0.0.9", String::new())).is_err());
        let unsaved = target(&state, want("10.0.0.9", hex(&[0x33; 32]))).unwrap();
        let advert = Some(PqPin::Pending([9; 32]));
        assert_eq!((unsaved.fingerprint, unsaved.pq), ([0x33; 32], advert));
    }

    /// A stream is of the host as this console lists it, and of the game that was picked. A stream of
    /// the desktop plays no game, and the preset of a card is no part of its host's name.
    #[test]
    fn a_stream_names_its_host_and_its_game() {
        let mut state = Persisted {
            known_hosts: vec![record("10.0.0.2", 1)],
            ..Persisted::default()
        };
        state.known_hosts[0].name = "Living Room PC".into();
        let says = |state: &Persisted, launch: Option<&str>, title: &str| {
            let want = Launch {
                launch: launch.map(str::to_owned),
                title: title.into(),
                ..want("10.0.0.2", hex(&[1; 32]))
            };
            let facts = names(&target(state, want).unwrap());
            (facts.host_name, facts.streamed_game)
        };
        let game = Some(("steam:1".to_owned(), "Ember Keep".to_owned()));
        assert_eq!(
            says(&state, Some("steam:1"), "Ember Keep"),
            ("Living Room PC".into(), game.clone())
        );
        assert_eq!(
            says(&state, None, "Living Room PC \u{b7} Couch"),
            ("Living Room PC".into(), None)
        );
        let unsaved = Persisted::default();
        assert_eq!(says(&unsaved, None, "Den PC"), ("Den PC".into(), None));
        assert_eq!(
            says(&unsaved, Some("steam:1"), "Ember Keep"),
            ("10.0.0.2".into(), game)
        );
    }

    /// A row's pin finds its record wherever the row says it is. Another pin at the record's
    /// address is another host: a dual-boot box's other system.
    #[test]
    fn a_target_is_found_by_its_pin_wherever_the_row_says() {
        let mut state = Persisted::default();
        let mut host = record("10.0.0.2", 1);
        host.set_pq(Some(PqPin::Confirmed([2; 32])));
        state.known_hosts.push(host);
        let found = target(&state, want("10.0.0.7", hex(&[1; 32]))).unwrap();
        let held = Some(PqPin::Confirmed([2; 32]));
        assert_eq!((found.fingerprint, found.pq), ([1; 32], held));
        let sibling = target(&state, want("10.0.0.2", hex(&[3; 32]))).unwrap();
        let advert = Some(PqPin::Pending([9; 32]));
        assert_eq!((sibling.fingerprint, sibling.pq), ([3; 32], advert));
    }

    /// What the host set for a game fits the console's output: its lines and rate, never above
    /// the panel. A game with nothing set dials the output.
    #[test]
    fn a_games_own_size_and_rate_fit_the_output() {
        let output = Mode {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let settings = store::Settings::default();
        let set = |lines, hz| GameOverrides {
            lines: Some(lines),
            hz: Some(hz),
            ..GameOverrides::default()
        };
        let ask = |settings: &store::Settings, o: Option<GameOverrides>| {
            launch_mode(settings, output, o.as_ref())
        };
        assert_eq!(ask(&settings, None), (output, None));
        let small = Mode {
            width: 1280,
            height: 720,
            refresh_hz: 30,
            refresh_mhz: 0,
        };
        assert_eq!(ask(&settings, Some(set(720, 30))), (small, None));
        assert_eq!(ask(&settings, Some(set(2160, 120))), (output, None));
        // The game's lines win over render scale, and a picture smaller than the output is
        // encoded as it is.
        let scaled = store::Settings {
            render_scale: 1.5,
            ..settings
        };
        assert_eq!(ask(&scaled, Some(set(720, 30))), (small, None));
    }

    /// Render scale asks for the larger mode and names the output's size as the view, handheld
    /// and docked. At or under 1x the host encodes the mode itself.
    #[test]
    fn a_scaled_console_names_its_output_as_the_view() {
        let ask = |render_scale, width, height| {
            let settings = store::Settings {
                render_scale,
                ..store::Settings::default()
            };
            let (mode, view) = launch_mode(&settings, Mode::exact(width, height, 60_000), None);
            ((mode.width, mode.height), view)
        };
        assert_eq!(ask(1.5, 1280, 720), ((1920, 1080), Some((1280, 720))));
        assert_eq!(ask(1.5, 1920, 1080), ((2880, 1620), Some((1920, 1080))));
        assert_eq!(ask(1.0, 1280, 720), ((1280, 720), None));
        assert_eq!(ask(0.5, 1280, 720), ((640, 360), None));
    }

    /// The host's HDR and pad for a game replace the player's, and "Automatic" names the pad in
    /// hand only where the game set no pad.
    #[test]
    fn a_games_own_hdr_and_pad_replace_the_players() {
        let mut state = Persisted::default();
        state.settings.hdr_enabled = true;
        let game = GameOverrides {
            hdr: Some(false),
            gamepad: Some("xboxone".into()),
            ..GameOverrides::default()
        };
        let launch = Launch {
            overrides: Some(game),
            ..want("10.0.0.2", String::new())
        };
        let set = session_settings(&state, &launch, None, Some(PadKind::DualSense));
        assert!(!set.hdr_enabled);
        assert_eq!(set.gamepad_type(), GamepadType::XboxOne);
        let own = session_settings(
            &state,
            &want("10.0.0.2", String::new()),
            None,
            Some(PadKind::DualSense),
        );
        assert!(own.hdr_enabled);
        assert_eq!(own.gamepad_type(), GamepadType::DualSense);
    }

    /// The mode a console asks for. `pf-client-core` holds the same rows for a desktop client, in
    /// `a_window_asks_for_each_axis_then_scales`.
    #[test]
    fn a_console_asks_for_its_output_or_the_picked_size() {
        const TV: Mode = Mode::exact(3840, 2160, 119_880);
        const NTSC: Mode = Mode::exact(1920, 1080, 59_940);
        const FILM: Mode = Mode::exact(1920, 1080, 24_000);
        // The row, the stored size and rate, match_window, render scale, codec, the display, the
        // mode asked for.
        #[rustfmt::skip]
        let rows = [
            ("both axes native", (0, 0, 0), false, 1.0, "auto", TV, (3840, 2160, 119_880)),
            ("width native", (0, 1080, 0), false, 1.0, "auto", TV, (3840, 2160, 119_880)),
            ("height native", (1920, 0, 0), false, 1.0, "auto", TV, (3840, 2160, 119_880)),
            ("match window", (0, 0, 0), true, 1.0, "auto", TV, (3840, 2160, 119_880)),
            ("match window over a size", (1920, 1080, 0), true, 1.0, "auto", TV, (3840, 2160, 119_880)),
            ("a size", (1920, 1080, 0), false, 1.0, "auto", TV, (1920, 1080, 119_880)),
            ("half scale", (0, 0, 0), false, 0.5, "auto", TV, (1920, 1080, 119_880)),
            ("scale under the codec limit", (1920, 1080, 0), false, 1.5, "h264", TV, (2880, 1620, 119_880)),
            ("scale at the codec limit", (2560, 1440, 0), false, 2.0, "h264", TV, (4096, 2304, 119_880)),
            ("size past the codec limit", (5120, 2880, 0), false, 1.0, "h264", TV, (4096, 2304, 119_880)),
            ("odd size", (1367, 769, 0), false, 1.0, "auto", TV, (1366, 768, 119_880)),
            ("native 59.94 Hz", (0, 0, 0), false, 1.0, "auto", NTSC, (1920, 1080, 59_940)),
            ("native 24 Hz", (0, 0, 0), false, 1.0, "auto", FILM, (1920, 1080, 24_000)),
            ("picked rate", (0, 0, 60), false, 1.0, "auto", TV, (3840, 2160, 60_000)),
        ];
        for (name, (width, height, refresh_hz), match_window, render_scale, codec, native, want) in
            rows
        {
            let settings = store::Settings {
                width,
                height,
                refresh_hz,
                match_window,
                render_scale,
                codec: codec.into(),
                ..store::Settings::default()
            };
            let (asked, _) = launch_mode(&settings, native, None);
            assert_eq!(asked, Mode::exact(want.0, want.1, want.2), "{name}");
        }
    }

    /// A 119.88 Hz output is asked for as that under Native, at any size; a picked rate is whole.
    #[test]
    fn a_native_rate_is_the_outputs_exact_one() {
        let output = Mode::exact(3840, 2160, 119_880);
        let mut s = store::Settings::default();
        assert_eq!(launch_mode(&s, output, None).0.millihz(), 119_880);
        s.width = 1920;
        s.height = 1080;
        let (sized, _) = launch_mode(&s, output, None);
        assert_eq!(
            (sized.width, sized.refresh_hz, sized.millihz()),
            (1920, 120, 119_880)
        );
        s.refresh_hz = 60;
        assert_eq!(launch_mode(&s, output, None).0.millihz(), 60_000);
    }

    /// "Native" (0) dials the console's output; an explicit pick dials itself.
    #[test]
    fn a_native_mode_dials_the_output() {
        for (width, height, refresh_hz) in [(1280, 720, 60), (3840, 2160, 120)] {
            let output = Mode {
                width,
                height,
                refresh_hz,
                refresh_mhz: 0,
            };
            let mut s = store::Settings::default();
            assert_eq!(launch_mode(&s, output, None).0, output);
            s.width = 1920;
            s.height = 1080;
            s.refresh_hz = 60;
            assert_eq!(
                launch_mode(&s, output, None).0,
                Mode {
                    width: 1920,
                    height: 1080,
                    refresh_hz: 60,
                    refresh_mhz: 0,
                }
            );
        }
    }
}
