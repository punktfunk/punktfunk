//! The stream: the picture on the display's stream layer, what [`StreamUi`] draws over it, and the
//! pads on an input thread of their own.
//!
//! The main thread presents each picture as it arrives, and at the display's rate while something
//! over it moves; a display that cannot wait for a picture presents every refresh. The input thread
//! polls the pads, their motion and touch at 250 Hz, sends their input straight to the host, applies
//! the host's rumble and pad feedback, and hands the main thread only what it must act on (the
//! presses for what is over the picture, and what the shortcuts fire).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pf_client_core::library::GameEnd;
use pf_client_core::overlay_actions::{OverlayConfig, RingPlatform, SlotId};
use pf_client_core::ring::{RingCommand, RingFacts, RingInput};
use pf_client_core::shortcuts::{key_events, resolve, Action, Client, Device, Phase, Shortcuts};
use pf_console_ui::theme;
use pf_console_ui::{StreamFacts, StreamUi};
use punktfunk_core::audio::pad_mix::set_speaker_volume;
use punktfunk_core::client::{NativeClient, PunktfunkEndReason, Redial};
use punktfunk_core::config::Mode;
use punktfunk_core::hud::StatsVerbosity;
use punktfunk_core::input::{InputKind, PadMouseMode};
use punktfunk_core::quic::v2::hello::{ScreenEcho, ScreenWish};

use super::connect::{self, ConnectOutcome};
use super::keys::KeyRouter;
use super::motion::MotionRouter;
use super::pads::{has_touchpad, pad_id, resolve_kind, PadRouter, Routed, SLOTS};
use super::rich::RichPads;
use super::rumble::Rumble;
use super::stats::Stats;
use super::testrun::Scenario;
use super::touch::{OverlayFinger, Screen, TouchRouter};
use super::typing::{system_types, Typist};
use super::{App, StreamOutcome};
use crate::core::model::{ConnectTarget, GamepadType};
use crate::core::perf::Uplink;
use crate::core::settings::ConsoleSettings;
use crate::platform::{
    Fit, KeyMouse, PadFeedback, PadKind, PadSample, Pads, SystemEvent, TouchPoint,
};
use crate::services::{library, store};
use crate::session::{Connected, InputSender};

/// Input thread cadence: 250 Hz, under the pad's own report rate.
const INPUT_PERIOD: Duration = Duration::from_millis(4);
/// Feedback events handled per input tick, so a flood cannot starve the pads.
const FEEDBACK_BUDGET: usize = 32;
/// With no picture arriving, a frame still goes out this often.
const IDLE_REDRAW: Duration = Duration::from_millis(100);
/// How long a notice stays up: the desktop client's notice time.
const NOTICE_FOR: Duration = Duration::from_secs(6);
/// The air under a notice, design units: a television cuts off some of the picture's foot.
const NOTICE_AIR: f32 = 48.0;

/// What the main thread tells the input thread.
enum ToInput {
    DialOpened,
    DialClosed,
    ReleaseAll,
    /// The new sizes, after a dock change: the output's, and that of the canvas over the stream.
    Output {
        output: (u32, u32),
        canvas: (u32, u32),
    },
    /// The dial's Controller type: every pad plugs in again as this kind.
    PadType(GamepadType),
    /// The dial's Guide or Quick Access: a tap of this wire bit on `pad`, else the first pad.
    Tap {
        pad: Option<u8>,
        bit: u32,
    },
    /// The dial's controller mouse: the next mode for the wire pads in this mask.
    PadMouse(u16),
}

/// The input thread and its channels. Dropping it without [`Self::stop`] leaks the pads.
struct InputThread {
    stop: Arc<AtomicBool>,
    to: Sender<ToInput>,
    from: Receiver<Routed>,
    handle: std::thread::JoinHandle<Box<dyn Pads>>,
}

/// What the input thread starts from.
struct InputStart {
    router: PadRouter,
    keys: KeyRouter,
    input: InputSender,
    kind: GamepadType,
    output: (u32, u32),
    canvas: (u32, u32),
    rumble: Rumble,
    uplink: Arc<Uplink>,
}

impl InputThread {
    fn start(pads: Box<dyn Pads>, start: InputStart) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (to, rx) = mpsc::channel();
        let (tx, from) = mpsc::channel();
        let thread_stop = stop.clone();
        let handle = std::thread::Builder::new()
            .name("pf-input".into())
            .spawn(move || input_loop(pads, start, &thread_stop, &rx, &tx))
            .expect("spawn the input thread");
        Self {
            stop,
            to,
            from,
            handle,
        }
    }

    /// Stops the thread, which lets go of everything, and takes the pads back.
    fn stop(self) -> Option<Box<dyn Pads>> {
        self.stop.store(true, Ordering::Relaxed);
        self.handle.join().ok()
    }
}

fn input_loop(
    mut pads: Box<dyn Pads>,
    start: InputStart,
    stop: &AtomicBool,
    rx: &Receiver<ToInput>,
    tx: &Sender<Routed>,
) -> Box<dyn Pads> {
    let InputStart {
        mut router,
        mut keys,
        input,
        mut kind,
        mut output,
        mut canvas,
        mut rumble,
        uplink,
    } = start;
    let input = &input;
    let mut motion = MotionRouter::default();
    let mut touch = TouchRouter::default();
    let mut finger = OverlayFinger::default();
    let mut coils = Coils::default();
    let mut rich_pads = RichPads::default();
    let mut batch: Vec<PadSample> = Vec::new();
    let mut pressed: Vec<KeyMouse> = Vec::new();
    let mut fingers: Vec<TouchPoint> = Vec::new();
    let mut wire = Vec::new();
    let mut rich = Vec::new();
    let mut routed = Vec::new();
    let mut dial_open = false;
    // Pads whose motion the host's pad cannot take, logged once each.
    let mut no_motion = [false; SLOTS];
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        wire.clear();
        rich.clear();
        routed.clear();
        for msg in rx.try_iter() {
            match msg {
                ToInput::DialOpened => {
                    dial_open = true;
                    router.dial_opened(&mut wire);
                    keys.let_go(&mut wire);
                    touch.release_all(&mut wire);
                    motion.still_all(&mut rich);
                }
                ToInput::DialClosed => {
                    dial_open = false;
                    router.dial_closed();
                }
                ToInput::ReleaseAll => {
                    router.release_all(&mut wire, &mut routed);
                    keys.let_go(&mut wire);
                    touch.release_all(&mut wire);
                    routed.extend(finger.step(&fingers, false, canvas).map(Routed::Finger));
                    motion.still_all(&mut rich);
                }
                ToInput::Output {
                    output: size,
                    canvas: over,
                } => (output, canvas) = (size, over),
                ToInput::PadType(next) => {
                    kind = next;
                    router.replug_all(kind, &mut wire);
                    motion.still_all(&mut rich);
                }
                ToInput::Tap { pad, bit } => {
                    let client = input.client();
                    let quick_access = |pad| {
                        let declared = declared_pad(kind, pad, client);
                        let (asked, resolved) = (client.requested_gamepad, client.resolved_gamepad);
                        punktfunk_core::config::pad_has_quick_access(declared, asked, resolved)
                    };
                    match router.tap(bit, pad, Instant::now(), quick_access) {
                        Some(pad) => tracing::info!("dial: tap {bit:#x} on pad {pad}"),
                        None => tracing::info!(
                            "dial: tap {bit:#x} with no pad plugged in, nothing sent"
                        ),
                    }
                }
                ToInput::PadMouse(target) => step_pad_mouse(input.client(), target, &batch),
            }
        }
        batch.clear();
        pads.poll(&mut batch);
        router.step(
            &batch,
            Instant::now(),
            dial_open,
            kind,
            &mut wire,
            &mut routed,
        );
        pads.keys(&mut pressed);
        for ev in pressed.drain(..) {
            keys.step(ev, Instant::now(), dial_open, &mut wire, &mut routed);
        }
        rumble.follow(pads.as_mut(), switch_pros(&batch, kind, input.client()));
        let reaches = motion_reaches(&batch, kind, input.client());
        pads.touches(&mut fingers);
        routed.extend(finger.step(&fingers, dial_open, canvas).map(Routed::Finger));
        if !dial_open {
            let client = input.client();
            for pad in 0..SLOTS as u8 {
                let Some(sample) = pads.motion(pad) else {
                    motion.step(pad, None);
                    continue;
                };
                if !reaches[usize::from(pad)] {
                    if !std::mem::replace(&mut no_motion[usize::from(pad)], true) {
                        tracing::info!(
                            "pad {pad}: the host's pad takes no motion; the gyro stays home"
                        );
                    }
                    continue;
                }
                rich.extend(motion.step(pad, Some(sample)));
            }
            let mode = client.mode();
            let screen = Screen {
                output,
                frame: (mode.width, mode.height),
            };
            touch.step(&fingers, screen, &mut wire);
        }
        rich_pads.step(&batch, dial_open, reaches, &mut rich);
        uplink.events(&wire);
        uplink.motion(rich.len(), motion.take_samples());
        for ev in &wire {
            input.send(ev);
        }
        for r in rich.drain(..) {
            let _ = input.client().send_rich_input(r);
        }
        for r in routed.drain(..) {
            let _ = tx.send(r);
        }
        apply_feedback(pads.as_mut(), input, &mut rumble, &mut coils);
        next += INPUT_PERIOD;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
    wire.clear();
    router.release_all(&mut wire, &mut routed);
    touch.release_all(&mut wire);
    for ev in &wire {
        input.send(ev);
    }
    motion.still_all(&mut rich);
    rich_pads.step(&[], true, [false; SLOTS], &mut rich);
    for r in rich.drain(..) {
        let _ = input.client().send_rich_input(r);
    }
    input.release();
    pads.release_all();
    pads
}

/// The kind a pad declared to the host: the session's pad when it declared none (`Auto`).
fn declared_pad(
    kind: GamepadType,
    pad: PadKind,
    client: &NativeClient,
) -> punktfunk_core::config::GamepadPref {
    match resolve_kind(kind, pad).to_core() {
        punktfunk_core::config::GamepadPref::Auto => client.requested_gamepad,
        pref => pref,
    }
}

/// Whether the host's pad in each slot takes motion. A pad that declared no kind of its own
/// (`Auto`) is the session's pad.
fn motion_reaches(batch: &[PadSample], kind: GamepadType, client: &NativeClient) -> [bool; SLOTS] {
    std::array::from_fn(|slot| {
        batch.iter().any(|s| {
            usize::from(s.slot) == slot && {
                let declared = declared_pad(kind, s.kind, client);
                let (asked, resolved) = (client.requested_gamepad, client.resolved_gamepad);
                punktfunk_core::config::pad_motion_reaches(declared, asked, resolved)
            }
        })
    })
}

/// Whether the host built the pad in each slot as a Switch Pro for a pad that plays its rumble
/// reports: the host's answer for a pad that declared the session's ask, the pad's own
/// declaration for the rest.
fn switch_pros(batch: &[PadSample], kind: GamepadType, client: &NativeClient) -> [bool; SLOTS] {
    let built = |pad| match declared_pad(kind, pad, client) {
        declared if declared == client.requested_gamepad => client.resolved_gamepad,
        declared => declared,
    };
    std::array::from_fn(|slot| {
        batch.iter().any(|s| {
            usize::from(s.slot) == slot
                && super::rumble::plays_reports(s.kind)
                && built(s.kind) == punktfunk_core::config::GamepadPref::SwitchPro
        })
    })
}

/// The dial's controller mouse on the wire pads in `target`: off, touchpad, full. Pads without
/// a touchpad skip the touchpad step.
fn step_pad_mouse(client: &NativeClient, target: u16, batch: &[PadSample]) {
    let touchpad = (batch.iter())
        .filter(|s| target & (1 << s.slot) != 0)
        .all(|s| has_touchpad(s.kind));
    let stepped = if touchpad {
        client.cycle_pad_mouse(target).map(|_| ())
    } else {
        let full = client.pad_mouse_mode(target) == PadMouseMode::Full;
        let others = client.pad_mouse() & !target;
        client.set_pad_mouse(if full { others } else { others | target })
    };
    match stepped {
        Ok(()) => tracing::info!(
            "dial: controller mouse {:?} on pads {target:#06b}",
            client.pad_mouse_mode(target)
        ),
        Err(e) => tracing::warn!("dial: controller mouse refused: {e}"),
    }
}

/// Who drives each pad's coils, and the rumble the host last asked of it.
#[derive(Default)]
struct Coils {
    haptics: [bool; SLOTS],
    rumble: [(u16, u16); SLOTS],
}

/// The host's rumble and pad feedback, onto the pads: its HID output first, so a level that
/// arrives with a slot's first Switch rumble report is skipped, then the motor levels. Each tick
/// reads up to [`FEEDBACK_BUDGET`] from each plane: a bounded plane left unread drops its newest
/// events, including the zero that stops a motor. While a pad's haptics frames arrive its coils
/// are theirs, and its rumble waits.
fn apply_feedback(
    pads: &mut dyn Pads,
    input: &InputSender,
    rumble: &mut Rumble,
    coils: &mut Coils,
) {
    use punktfunk_core::quic::HidOutput;
    let client = input.client();
    let now = Instant::now();
    for _ in 0..FEEDBACK_BUDGET {
        let Ok(event) = client.next_hidout(Duration::ZERO) else {
            break;
        };
        match event {
            HidOutput::Led { pad, r, g, b } => pads.feedback(pad, &PadFeedback::Light { r, g, b }),
            HidOutput::Trigger { pad, which, effect } => {
                pads.feedback(pad, &PadFeedback::Trigger { which, effect });
            }
            other => rumble.hidout(pads, other, now),
        }
    }
    for _ in 0..FEEDBACK_BUDGET {
        let Ok(cmd) = client.next_rumble_command(Duration::ZERO) else {
            break;
        };
        let Ok(slot) = u8::try_from(cmd.pad) else {
            continue;
        };
        let Some(held) = coils.rumble.get_mut(usize::from(slot)) else {
            continue;
        };
        *held = (cmd.low, cmd.high);
        if !coils.haptics[usize::from(slot)] {
            rumble.levels(pads, slot, cmd.low, cmd.high);
        }
    }
    for (slot, was) in (0u8..).zip(coils.haptics.iter_mut()) {
        let live = crate::session::haptics::COILS.live(slot);
        if live != *was {
            *was = live;
            pads.feedback(slot, &PadFeedback::Haptics(live));
            if !live {
                // The motors take up where the host left them.
                let (low, high) = coils.rumble[usize::from(slot)];
                rumble.levels(pads, slot, low, high);
            }
        }
    }
    rumble.tick(pads, now);
}

/// What the main loop decided this frame.
enum Next {
    End(StreamOutcome),
    /// The link was lost: dial again.
    Redial,
}

/// Runs one launch until it ends. A lost link dials the host again on the shared [`Redial`]
/// budget; once it is spent the menu says why the stream ended.
pub(super) fn run(app: &mut App, launch: ConnectOutcome) -> StreamOutcome {
    let ConnectOutcome {
        connected,
        mut target,
        settings,
    } = launch;
    let mut connected = match connected {
        Ok(c) => c,
        Err(e) => {
            let why =
                crate::core::errors::friendly(&e, pf_l10n::client::dial_stream_start_failed());
            tracing::warn!("connect failed: {e:#}");
            return end_test_run(app, false, &why)
                .unwrap_or(StreamOutcome::ReturnToMenu(Some(why)));
        }
    };
    // A test run copies the log into its bundle while the stream still runs.
    let _no_file_writes = app.test_run.is_none().then(crate::logger::no_file_writes);
    let mut budget = Redial::default();
    loop {
        match stream(app, &connected, &settings, &target) {
            Next::End(outcome) => {
                super::teardown(connected);
                return outcome;
            }
            Next::Redial => {
                let why = connected.end_message();
                super::teardown(connected);
                let dialed = redial_until(&mut budget, |wait, tries| {
                    tracing::info!("link lost — redial {tries} in {} s", wait.as_secs());
                    redial(app, &mut target, &settings, wait)
                });
                let Some(c) = dialed else {
                    return StreamOutcome::ReturnToMenu(Some(why));
                };
                budget.streamed(Instant::now());
                connected = c;
            }
        }
    }
}

/// Dials until one dial connects or `budget` is spent. `dial` gets the wait the budget handed
/// out and the count of tries so far, this one included.
fn redial_until<C>(
    budget: &mut Redial,
    mut dial: impl FnMut(Duration, u32) -> Option<C>,
) -> Option<C> {
    loop {
        let wait = budget.next(Instant::now())?;
        if let Some(connected) = dial(wait, budget.asked()) {
            return Some(connected);
        }
    }
}

/// Waits `wait`, then dials the same target again, drawing a plain frame meanwhile. What the
/// dial changed of the host's ML-DSA-87 pin is saved and dialed from here on, however the dial
/// ended.
fn redial(
    app: &mut App,
    target: &mut ConnectTarget,
    settings: &store::Settings,
    wait: Duration,
) -> Option<Connected> {
    app.display.set_stream(false, Fit::Contain);
    let waited = Instant::now();
    while waited.elapsed() < wait {
        let _ = app.display.frame(&mut |_| {});
    }
    let native = super::menu::native_mode(app);
    target.take_over = false;
    let pending = connect::spawn(app, target.clone(), settings.clone(), native, false).ok()?;
    while !pending.is_finished() {
        let _ = app.display.frame(&mut |_| {});
    }
    let (connected, pin) = pending.join();
    if let Some(pin) = pin {
        crate::services::store::keep_pq_pin(target.fingerprint, pin);
        target.pq = Some(pin);
    }
    connected
        .inspect_err(|e| tracing::warn!("redial: {e:#}"))
        .ok()
}

/// The quick actions a stream runs, from the stored settings. A ring nobody edited is a console's, with
/// Keyboard on it: the console's own keyboard types into the stream.
fn quick_actions(stored: &str) -> OverlayConfig {
    OverlayConfig::parse(stored, RingPlatform::Console)
}

/// The wire pads a quick action acts on: `opener`, the pad that opened the ring last, else every
/// live one.
fn pads_of(opener: Option<u8>, client: &NativeClient) -> u16 {
    opener.map_or_else(|| client.live_pads(), |pad| 1 << pad)
}

/// The stream chrome's scale on a screen `height` px tall: the console's size for the height
/// with the person's interface size `ui` on top, kept within 4× like the desktop overlay's.
fn chrome_scale(height: u32, ui: f32) -> f32 {
    (theme::scale_for(f64::from(height)) as f32 * ui).clamp(0.5, 4.0)
}

/// What a stream's first seconds say: what opens quick actions, then how to leave. A pad in hand
/// names its own chords, else the keyboard's. `None` when the device binds neither.
fn start_line(shortcuts: &Shortcuts, client: Client, pad: bool) -> Option<String> {
    let on = |device| {
        let ring = shortcuts.ring_line(device, client);
        let lines: Vec<_> = (ring.into_iter())
            .chain(shortcuts.leave_line(device, client))
            .collect();
        (!lines.is_empty()).then(|| lines.join(" · "))
    };
    (pad.then(|| on(Device::Pad)).flatten()).or_else(|| on(Device::Keyboard))
}

/// What is over the picture at `now`: the stats, the start line or a notice, and the ring with
/// what it shows of the session.
fn over<'a>(
    now: Instant,
    size: (u32, u32),
    scale: f32,
    stats: &'a Stats,
    exit: Option<&'a str>,
    notice: Option<&'a str>,
    ring: &'a RingFacts,
) -> StreamFacts<'a> {
    StreamFacts {
        stats: stats.shown(),
        exit,
        notice,
        pill_air: NOTICE_AIR,
        ring: Some(ring),
        ..StreamFacts::new(size, scale, now)
    }
}

/// One session, until it ends or its link is lost.
fn stream(
    app: &mut App,
    connected: &Connected,
    settings: &store::Settings,
    target: &ConnectTarget,
) -> Next {
    let Some(mut pads) = app.pads.take() else {
        tracing::error!("stream: the pads are still held by another loop");
        return Next::End(StreamOutcome::ReturnToMenu(None));
    };
    let mut slow_cpu = super::SlowCpu::default();
    app.clocks_window(&mut slow_cpu);
    // The dial's Controller type steps it for this stream; the next connect reads the setting.
    let mut pad_type = settings.gamepad_type();
    let mut plugged = pad_type;
    let client_kind = app.title.shortcuts;
    let shortcuts = resolve(&settings.shortcuts, client_kind, false, "");
    let hint = |action| {
        shortcuts
            .hint_for(&action, Device::Pad, client_kind)
            .unwrap_or_default()
    };
    tracing::info!(
        dial = %hint(Action::Ring),
        end = %hint(Action::Slot(SlotId::EndStream)),
        "pad shortcuts"
    );
    let actions = quick_actions(&settings.overlay_actions);
    let router = PadRouter::new(&shortcuts, &actions, app.title.face);
    let keys = KeyRouter::new(&shortcuts, &actions);
    pads.stream_starts(settings);
    for slot in 0..SLOTS as u8 {
        let pad = pad_id(&PadSample {
            slot,
            ..PadSample::default()
        });
        set_speaker_volume(slot, settings.pad_speaker_volume(&pad));
    }
    // The start line names the chords of the device in hand: a pad's where one is connected.
    let mut in_hand = Vec::new();
    pads.poll(&mut in_hand);
    let said_at_start = (settings.exit_hint)
        .then(|| start_line(&shortcuts, client_kind, !in_hand.is_empty()))
        .flatten();
    let touch_screen = pads.touch_screen();
    let mut perf = StreamPerf::default();
    let input = InputThread::start(
        pads,
        InputStart {
            router,
            keys,
            input: connected.input(),
            kind: pad_type,
            output: app.display.size(),
            canvas: app.display.ui_size(),
            rumble: Rumble::new(settings.pad_rumble),
            uplink: perf.uplink.clone(),
        },
    );
    let read = super::system_faces(&app.device.fonts);
    let fonts = match theme::build_fonts_with(&super::fallback_faces(app.lifecycle.as_ref(), &read))
    {
        Ok(f) => Some(f),
        Err(e) => {
            tracing::warn!("overlay fonts: {e:#}");
            None
        }
    };
    drop(read);
    let ink = theme::Ink::of(pf_console_ui::palette::palette(&settings.ui_palette));
    let mut look = theme::Frame::new(ink, settings.reduce_motion, true, 0.0);
    let mut ui = StreamUi::default();
    let mut typist = Typist::default();
    let mode = connected.client().mode();
    let (output_w, output_h) = app.display.size();
    // The output size the overlay and the stream mode were last fitted to.
    let mut fitted = (output_w, output_h);
    let (mut width, mut height) = app.display.ui_size();
    let mut facts = RingFacts {
        // Written out, so the ring reads this console's own default and not a desktop's.
        overlay_actions: actions.to_json(),
        stats_tier: settings.stats_verbosity().label().into(),
        mode: (mode.width, mode.height, mode.refresh_hz),
        native_mode: (output_w, output_h, app.display.refresh().hz()),
        pad_type: settings.gamepad_type().to_core(),
        ..connect::names(target)
    };
    if touch_screen {
        // The screen passes touches straight through; the trackpad model is not here yet.
        facts.touch_mode = "touch".into();
        facts.host_accepts_touch = true;
    }
    ui.ring.set_facts(&facts);
    // The pad that opened the ring last: controller mouse and a system button's tap act on it.
    let mut opener = None;
    // A test run records everything; otherwise the player's stats setting.
    let initial_tier = if app.test_run.is_some() {
        StatsVerbosity::Detailed
    } else {
        settings.stats_verbosity()
    };
    let mut stats = Stats::new(initial_tier, settings.advanced_stats);
    let client = connected.client();
    // One notice at a time, each up for NOTICE_FOR.
    let mut notice = pf_client_core::host_text::start_line(
        client.screen() == Some(&ScreenEcho::Shared),
        ScreenWish::parse(&settings.host_screen).as_ref(),
        client.role(),
    )
    .map(|line| (line, Instant::now()));
    if let Some((line, _)) = &notice {
        tracing::info!("stream: start notice: {line}");
    }
    let mut launch_told = None;
    // Set while the host has yet to answer for a game that is to end.
    let mut ending: Option<Receiver<Option<String>>> = None;
    // Core samples for the whole session: the log takes a window every ten seconds.
    connected.set_hud_enabled(true);
    let decoder = app.media.video.lane_name(client.codec);
    let size = punktfunk_core::hud::ui_scale(settings.ui_scale_pct);
    let mut scale = chrome_scale(height, size);
    let period = Duration::from_nanos(app.display.refresh().period_ns());
    app.display.set_stream(true, Fit::Contain);
    app.display.set_sharpen(settings.sharpen);

    let started = Instant::now();
    ui.begin(started);
    let mut last_elapsed = Duration::ZERO;
    let mut dial_was_open = false;
    let mut sockets = None;
    let mut load = None;
    let mut last_frame = Instant::now();
    let mut shown_holding = false;

    let next = loop {
        let events = app.system_events();
        if events.contains(&SystemEvent::FocusLost) {
            let _ = input.to.send(ToInput::ReleaseAll);
        }
        if events.contains(&SystemEvent::Suspend) {
            tracing::info!("sleep: ending the stream");
            break Next::End(StreamOutcome::ReturnToMenu(None));
        }
        // The display resizes inside the frame after a dock change, so the event itself comes a
        // frame early: the size is followed instead.
        if app.display.size() != fitted {
            fitted = app.display.size();
            (width, height) = app.display.ui_size();
            scale = chrome_scale(height, size);
            let _ = input.to.send(ToInput::Output {
                output: fitted,
                canvas: (width, height),
            });
            facts.native_mode = (fitted.0, fitted.1, app.display.refresh().hz());
            follow_output(app, connected, settings, target);
        }
        let fired = take_routed(&input, &mut ui, &mut opener, (width, height));
        if !type_keys(&mut typist, &mut ui, connected) {
            let line = pf_l10n::console::console_keyboard_cannot_type();
            notice = Some((line.into(), Instant::now()));
        }
        // What the ring shows follows what its slots changed.
        let tier = stats.tier.label();
        let kind = pad_type.to_core();
        if SessionFacts::read(client, pads_of(opener, client)).onto(&mut facts)
            || facts.stats_tier != tier
            || facts.pad_type != kind
        {
            facts.stats_tier = tier.into();
            facts.pad_type = kind;
        }
        let mut keyboard = false;
        let mut commands = Commands {
            stats: &mut stats,
            ui: &mut ui,
            opener,
            pad_type: &mut pad_type,
            keyboard: &mut keyboard,
            to_input: &input.to,
            own_pads: app.title.own_pads,
            system_keyboard: system_types(app.lifecycle.has_keyboard(), &app.device.languages),
            native: super::menu::native_mode(app),
            target,
            ending: &mut ending,
        };
        if let Some(n) = commands.run_all(fired, client) {
            break n;
        }
        for cmd in ui.ring.take_cmds() {
            tracing::info!("dial: no host action {cmd:?} on this console");
        }
        // The keyboard over the stream takes the pad the way the ring does.
        let open = ui.ring.open() || ui.typing();
        if open != dial_was_open {
            dial_was_open = open;
            // The host re-plugs the pad once, for the type the dial closed on, not at every step.
            if !open && pad_type != plugged {
                plugged = pad_type;
                tracing::info!("dial: controller type {:?} for this stream", pad_type);
                let _ = input.to.send(ToInput::PadType(pad_type));
            }
            let _ = input.to.send(if open {
                ToInput::DialOpened
            } else {
                ToInput::DialClosed
            });
        }
        // The dial closed itself before asking: its own close went out just above.
        if keyboard {
            type_text(app, client, &input);
        }
        let told = client.launch_outcome();
        if told.as_ref().is_some_and(started_nothing) {
            facts.streamed_game = None;
        }
        if let Some(line) = launch_line(&mut launch_told, told) {
            tracing::info!("stream: launch notice: {line}");
            notice = Some((line, Instant::now()));
        }
        if let Some(stays) = ending.as_ref().and_then(|rx| rx.try_recv().ok()) {
            ending = None;
            match stays {
                None => break Next::End(StreamOutcome::ReturnToMenu(None)),
                Some(line) => notice = Some((line, Instant::now())),
            }
        }
        if connected.stats.decoder_dead.load(Ordering::Relaxed) {
            break Next::End(StreamOutcome::ReturnToMenu(Some(
                pf_l10n::client::ended_unexpected().into(),
            )));
        }
        if connected.is_session_ended() {
            tracing::info!("session ended: {:?}", connected.end_reason());
            break if connected.end_reason() == PunktfunkEndReason::Lost {
                Next::Redial
            } else {
                Next::End(StreamOutcome::ReturnToMenu(Some(connected.end_message())))
            };
        }

        let due = stats.due();
        let window = due.then(|| {
            let snap = connected.hud_snapshot(decoder);
            (snap, connected.client().hud().history())
        });
        if let Some((snap, _)) = &window {
            facts.measured = snap.into();
        }
        if let Some(core) = window.and_then(|(snap, minute)| stats.take(snap, minute)) {
            let clocks = app.clocks_window(&mut slow_cpu);
            tracing::info!("stats: {} | {core}{clocks}", perf.take_window());
            if let Some(line) = app.socket_window(&mut sockets) {
                tracing::info!("{line}");
            }
            for line in app.load_window(&mut load) {
                tracing::info!("{line}");
            }
        }
        // The frame count steps with the stats' window; the keyframe hold shows when it flips.
        let holding = connected.stats.holding.load(Ordering::Relaxed);
        if due || holding != shown_holding {
            shown_holding = holding;
            let mut present =
                pf_l10n::console::console_overlay_present_frames(perf.frames, perf.missed);
            if holding {
                present.push_str(" · ");
                present.push_str(pf_l10n::console::console_overlay_holding_keyframe());
            }
            stats.say(present);
        }
        if notice
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= NOTICE_FOR)
        {
            notice = None;
        }

        let said = notice.as_ref().map(|(line, _)| line.as_str());
        let now = Instant::now();
        let exit = said_at_start.as_deref();
        let over = over(now, (width, height), scale, &stats, exit, said, &facts);
        let draws = (fonts.as_ref()).is_some_and(|f| ui.set(&over, None, &look, f));
        // A frame goes out for something new to show: a picture or a change over it, and after
        // IDLE_REDRAW. A flip per picture lets the display follow the stream's own cadence.
        let show = draws || app.display.wait_picture(period) || last_frame.elapsed() >= IDLE_REDRAW;
        if show {
            last_frame = Instant::now();
            // The layer stays on for the frame that clears it.
            app.display.set_ui_layer(draws || ui.shows());
            // The display clears the layer for each frame, so each draws all that is over the picture.
            let result = app.display.frame(&mut |canvas| {
                if let Some(fonts) = &fonts {
                    ui.frame(canvas, None, &look, fonts);
                }
            });
            look = look.next(ink, settings.reduce_motion, true, 0.0);
            match result {
                Ok(report) => perf.note(&report),
                Err(e) => {
                    tracing::error!("present: {e:#}");
                    break Next::End(StreamOutcome::ReturnToMenu(Some(
                        pf_l10n::client::ended_unexpected().into(),
                    )));
                }
            }
        }

        let elapsed = started.elapsed();
        if let Some(n) = test_run_step(app, last_elapsed, elapsed, &perf, connected) {
            break n;
        }
        last_elapsed = elapsed;
    };

    tracing::info!(
        "stream: {} pictures shown, {} replaced unseen, {} queue full, {} missed vblanks in {} frames",
        perf.pictures,
        perf.replaced,
        perf.overflow,
        perf.missed,
        perf.frames
    );
    app.display.set_stream(false, Fit::Contain);
    connected.set_hud_enabled(false);
    app.pads = input.stop();
    if app.pads.is_none() {
        tracing::error!("the input thread panicked; pads are gone until relaunch");
    }
    next
}

/// The line a launch verdict owes the player, once per verdict: `told` is the last one read.
/// `None` for a verdict already told, and for a game the player got.
fn launch_line(
    told: &mut Option<punktfunk_core::quic::LaunchOutcome>,
    now: Option<punktfunk_core::quic::LaunchOutcome>,
) -> Option<String> {
    if now.is_none() || now == *told {
        return None;
    }
    *told = now;
    told.as_ref()
        .and_then(pf_client_core::host_text::launch_notice)
}

/// The host started nothing for this stream, or it was gone again at once.
fn started_nothing(told: &punktfunk_core::quic::LaunchOutcome) -> bool {
    use punktfunk_core::quic::LaunchOutcomeKind;
    matches!(
        told.kind,
        LaunchOutcomeKind::Refused | LaunchOutcomeKind::Failed
    )
}

/// Asks the host to end the game that `target` plays, on a thread of its own: the host answers once
/// the game is gone, and the picture goes on meanwhile. What comes back is [`stays`].
fn ask_end(
    client: &NativeClient,
    target: &ConnectTarget,
    app_id: String,
    title: String,
) -> Receiver<Option<String>> {
    let (tx, rx) = mpsc::channel();
    let (addr, profile) = (target.host.clone(), target.profile.clone());
    let mgmt = match client.mgmt_port() {
        0 => library::DEFAULT_MGMT_PORT,
        told => told,
    };
    let certs = store::mgmt_certs(target.fingerprint, target.pq);
    let asks = std::thread::Builder::new()
        .name("pf-end-game".into())
        .spawn(move || {
            let answer = library::end_game((&addr, mgmt), certs, &app_id, profile.as_deref());
            tracing::info!(app = %app_id, ?answer, "dial: end game");
            let _ = tx.send(stays(&title, &answer));
        });
    if let Err(e) = asks {
        tracing::warn!("dial: end game: {e}");
    }
    rx
}

/// Why the stream goes on after its game was to end: a line for the player. `None` ends it, as the
/// game is gone.
fn stays(title: &str, answer: &GameEnd) -> Option<String> {
    match answer {
        GameEnd::Ended | GameEnd::NotRunning => None,
        _ => Some(answer.notice(title)),
    }
}

/// Docked or undocked: a session on "Native" asks the host for the display's new mode, with the
/// game's own lines and rate fitted to it, without a redial. A refused ask streams on at the old
/// size, scaled by the presenter.
fn follow_output(
    app: &App,
    connected: &Connected,
    settings: &store::Settings,
    target: &ConnectTarget,
) {
    if !connect::follows_output(settings) {
        return;
    }
    let (want, view) = connect::launch_mode(
        settings,
        super::menu::native_mode(app),
        target.overrides.as_ref(),
    );
    let client = connected.client();
    let picture = client.picture_mode();
    let shown = view.unwrap_or((want.width, want.height));
    if want == client.mode() && shown == (picture.width, picture.height) {
        return;
    }
    tracing::info!(
        ?view,
        "operation mode: asking for {}x{}@{}",
        want.width,
        want.height,
        want.refresh_hz
    );
    if let Err(e) = client.request_mode_view(want, view) {
        tracing::warn!("operation mode: the mode request did not go out: {e:#}");
    }
}

/// The input thread's hand-offs: the presses for what is over the stream, and the quick actions the
/// shortcuts fired.
fn take_routed(
    input: &InputThread,
    ui: &mut StreamUi,
    opener: &mut Option<u8>,
    size: (u32, u32),
) -> Vec<RingCommand> {
    let routed = input.from.try_iter();
    routed.filter_map(|r| route(r, ui, opener, size)).collect()
}

/// Sends the host what was typed on the keyboard over the stream. Answers `false` when the host can't
/// type some of it.
fn type_keys(typist: &mut Typist, ui: &mut StreamUi, connected: &Connected) -> bool {
    let caps = connected.client().host_caps();
    let takes_text = caps & punktfunk_core::quic::HOST_CAP_TEXT_INPUT != 0;
    let keys = connected.input();
    let typed = typist.type_keys(ui, takes_text, |ev| keys.send(ev));
    if !typed {
        tracing::info!("keyboard: a character without a key, and this host takes no text");
    }
    typed
}

/// One hand-off, for a stream of `size` px. Answers with the quick action a shortcut fired.
fn route(
    routed: Routed,
    ui: &mut StreamUi,
    opener: &mut Option<u8>,
    (width, height): (u32, u32),
) -> Option<RingCommand> {
    match routed {
        // The chord that opens the ring closes the keyboard instead.
        Routed::ToggleDial(_) if ui.typing() => ui.keyboard(false),
        Routed::ToggleDial(pad) => {
            *opener = pad;
            ui.ring.input(RingInput::Toggle {
                x: width as f32 / 2.0,
                y: height as f32 / 2.0,
            });
        }
        Routed::Dial(ev) => {
            ui.menu(ev);
        }
        Routed::Press(ev) => {
            ui.press(ev);
        }
        Routed::Release(ev) => ui.release(ev),
        // The ring is the pad's alone.
        Routed::Finger(p) => {
            if ui.typing() {
                ui.pointer(p);
            }
        }
        Routed::Command(cmd) => {
            tracing::info!(?cmd, "shortcut fired");
            return Some(cmd);
        }
    }
    None
}

/// What a quick action reaches on the main thread.
struct Commands<'a> {
    stats: &'a mut Stats,
    ui: &'a mut StreamUi,
    /// The pad that opened the ring last.
    opener: Option<u8>,
    pad_type: &'a mut GamepadType,
    /// Set when the system keyboard is to show, once the dial's close has gone out.
    keyboard: &'a mut bool,
    to_input: &'a Sender<ToInput>,
    /// The console's own pad kinds, which the Controller type steps through first.
    own_pads: &'a [GamepadType],
    /// The stream types on the system's keyboard ([`system_types`]), and not on the console's own.
    system_keyboard: bool,
    /// The screen's own mode, whose rate may be a fraction of a hertz.
    native: Mode,
    target: &'a ConnectTarget,
    /// The answer for a game that is to end.
    ending: &'a mut Option<Receiver<Option<String>>>,
}

impl Commands<'_> {
    /// Runs what the shortcuts `fired`, then what was picked on the ring.
    fn run_all(&mut self, mut fired: Vec<RingCommand>, client: &NativeClient) -> Option<Next> {
        fired.extend(std::iter::from_fn(|| self.ui.ring.take_command()));
        fired.into_iter().find_map(|cmd| self.run(cmd, client))
    }

    /// One quick action, picked on the ring or fired by a shortcut.
    fn run(&mut self, cmd: RingCommand, client: &NativeClient) -> Option<Next> {
        match cmd {
            RingCommand::EndStream | RingCommand::DisconnectLinger => {
                return Some(Next::End(StreamOutcome::ReturnToMenu(None)));
            }
            RingCommand::EndGame { app_id, title } => {
                *self.ending = Some(ask_end(client, self.target, app_id, title));
            }
            RingCommand::CycleStats => self.stats.cycle(),
            RingCommand::CyclePadMouse => {
                let pads = pads_of(self.opener, client);
                let _ = self.to_input.send(ToInput::PadMouse(pads));
            }
            // Only the slot steps here; the pad is re-plugged when the dial closes.
            RingCommand::CyclePadType => {
                *self.pad_type = next_on_dial(*self.pad_type, self.own_pads);
            }
            // Touch is the screen's one model so far: nothing to step to.
            RingCommand::CycleTouchMode => {}
            RingCommand::Keyboard if self.system_keyboard => *self.keyboard = true,
            RingCommand::Keyboard => self.ui.keyboard(!self.ui.typing()),
            RingCommand::Shortcut(keys) => send_chord(client, &keys),
            // This console's speakers only: the host and a joined session keep the sound.
            RingCommand::ToggleStreamMute => {
                let muted = client.audio_mute() & punktfunk_core::client::AUDIO_MUTE_LOCAL != 0;
                client.set_audio_muted(!muted);
            }
            RingCommand::ToggleScrollInvert => client.set_invert_scroll(!client.invert_scroll()),
            // Guide and Quick Access: the input thread taps them on the ring's pad.
            RingCommand::TapButton(bit) => {
                let pad = self.opener;
                let _ = self.to_input.send(ToInput::Tap { pad, bit });
            }
            RingCommand::RequestMode {
                width,
                height,
                refresh_hz,
            } => {
                let mode = picked_mode(self.native, (width, height, refresh_hz));
                if let Err(e) = client.request_mode(mode) {
                    tracing::warn!("dial: the mode request did not go out: {e:#}");
                }
            }
            other => tracing::info!("dial: {other:?} does nothing on this console"),
        }
        None
    }
}

/// The mode a pick on the dial asks the host for. The rate of the screen, `native`, goes out with
/// its fraction of a hertz. Every other rate the dial offers is whole hertz.
fn picked_mode(native: Mode, (width, height, hz): (u32, u32, u32)) -> Mode {
    let mhz = match hz == native.refresh_hz {
        true => native.millihz(),
        false => hz.saturating_mul(1000),
    };
    Mode::exact(width, height, mhz)
}

/// The dial's Controller type step: Automatic, then `own`, the kinds this console's pads are,
/// then the shared order ([`GamepadType::next_on_dial`]) without the kinds `own` already
/// visited, so each kind comes once a turn.
fn next_on_dial(kind: GamepadType, own: &[GamepadType]) -> GamepadType {
    let shared_after = |mut k: GamepadType| loop {
        k = k.next_on_dial();
        if k == GamepadType::Auto || !own.contains(&k) {
            return k;
        }
    };
    match kind {
        GamepadType::Auto => own
            .first()
            .copied()
            .unwrap_or_else(|| shared_after(GamepadType::Auto)),
        _ => match own.iter().position(|&k| k == kind) {
            Some(i) => own
                .get(i + 1)
                .copied()
                .unwrap_or_else(|| shared_after(GamepadType::Auto)),
            None => shared_after(kind),
        },
    }
}

/// A dial shortcut, tapped on the host ([`key_events`]). A name this build does not know fires
/// nothing.
fn send_chord(client: &NativeClient, keys: &[String]) {
    let events = key_events(keys, Phase::Tap);
    if events.is_empty() {
        tracing::info!("dial: shortcut {keys:?} names a key this build does not know");
        return;
    }
    for event in &events {
        let _ = client.send_input(event);
    }
    tracing::info!("dial: shortcut {} sent", keys.join("+"));
}

/// The dial's Keyboard on a platform with one: the system keyboard over the stream, then its
/// text typed on the host as committed characters. The main thread waits on the keyboard, so no
/// frame is presented meanwhile; the stream and the audio go on.
fn type_text(app: &mut App, client: &NativeClient, input: &InputThread) {
    use punktfunk_core::quic::{GRANT_KEYBOARD, HOST_CAP_TEXT_INPUT};
    if client.host_caps() & HOST_CAP_TEXT_INPUT == 0 {
        tracing::info!("keyboard: this host cannot type text");
        return;
    }
    if client.access_grants() & GRANT_KEYBOARD == 0 {
        tracing::info!("keyboard: this host does not grant the keyboard");
        return;
    }
    // The pads stay off the wire while the keyboard has them, as under the dial.
    let _ = input.to.send(ToInput::DialOpened);
    let text = app.lifecycle.keyboard();
    let _ = input.to.send(ToInput::DialClosed);
    // What the pads did meanwhile was typing, not the dial's.
    while input.from.try_recv().is_ok() {}
    let Some(text) = text.filter(|t| !t.is_empty()) else {
        return;
    };
    for c in text.chars() {
        let typed = crate::core::input::event(InputKind::TextInput, u32::from(c), (0, 0), 0);
        let _ = client.send_input(&typed);
    }
    tracing::info!(
        "keyboard: typed {} characters on the host",
        text.chars().count()
    );
}

/// What the dial shows of the session: the pointer grant, the controller mouse of the pads it
/// acts on, the mute, the scroll direction, the mode and how often the host turned one down.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SessionFacts {
    mode: (u32, u32, u32),
    mode_refusals: u32,
    pointer_granted: bool,
    pad_mouse_target: u16,
    pad_mouse: PadMouseMode,
    audio_mute: u8,
    invert_scroll: bool,
}

impl SessionFacts {
    /// The session as it is now, with the controller mouse of the pads in `target`.
    fn read(client: &NativeClient, target: u16) -> Self {
        let mode = client.mode();
        Self {
            mode: (mode.width, mode.height, mode.refresh_hz),
            mode_refusals: client.mode_refusals(),
            pointer_granted: client.access_grants() & punktfunk_core::quic::GRANT_POINTER != 0,
            pad_mouse_target: target,
            pad_mouse: client.pad_mouse_mode(target),
            audio_mute: client.audio_mute(),
            invert_scroll: client.invert_scroll(),
        }
    }

    /// Writes these into `facts`; whether anything changed.
    fn onto(self, facts: &mut RingFacts) -> bool {
        let shown = Self {
            mode: facts.mode,
            mode_refusals: facts.mode_refusals,
            pointer_granted: facts.pointer_granted,
            pad_mouse_target: facts.pad_mouse_target,
            pad_mouse: facts.pad_mouse,
            audio_mute: facts.audio_mute,
            invert_scroll: facts.invert_scroll,
        };
        if shown == self {
            return false;
        }
        facts.mode = self.mode;
        facts.mode_refusals = self.mode_refusals;
        facts.pointer_granted = self.pointer_granted;
        facts.pad_mouse_target = self.pad_mouse_target;
        facts.pad_mouse = self.pad_mouse;
        facts.audio_mute = self.audio_mute;
        facts.invert_scroll = self.invert_scroll;
        true
    }
}

/// What the presenter reported over the session, for a test run's `perf.json`, and over the
/// current window, for the `stats:` log line with the input thread's uplink.
#[derive(Default)]
struct StreamPerf {
    frames: u64,
    missed: u64,
    pictures: u64,
    replaced: u64,
    overflow: u64,
    decode_to_present_us: Vec<u32>,
    window: PerfWindow,
    uplink: Arc<Uplink>,
}

#[derive(Default)]
struct PerfWindow {
    since: Option<Instant>,
    frames: u32,
    missed: u32,
    pictures: u32,
    replaced: u32,
    overflow: u32,
    decode_to_present_us: Vec<u32>,
    /// The composition's GPU time per frame, where the presenter can time it.
    gpu_us: Vec<u32>,
}

impl StreamPerf {
    fn note(&mut self, report: &crate::platform::FrameReport) {
        self.frames += 1;
        self.missed += u64::from(report.missed);
        self.pictures += u64::from(report.new_picture);
        self.replaced += u64::from(report.replaced);
        self.overflow += u64::from(report.overflow);
        let w = &mut self.window;
        w.since.get_or_insert_with(Instant::now);
        w.frames += 1;
        w.missed += u32::from(report.missed);
        w.pictures += u32::from(report.new_picture);
        w.replaced += report.replaced;
        w.overflow += report.overflow;
        if let Some(us) = report.decode_to_present_us {
            if self.decode_to_present_us.len() < 1 << 16 {
                self.decode_to_present_us.push(us);
            }
            w.decode_to_present_us.push(us);
        }
        if let Some(us) = report.gpu_us {
            w.gpu_us.push(us);
        }
    }

    /// The presenter's figures and the uplink's since the last call, and a new window.
    fn take_window(&mut self) -> String {
        let mut w = std::mem::take(&mut self.window);
        let secs = w.since.map_or(0.0, |t| t.elapsed().as_secs_f64());
        w.decode_to_present_us.sort_unstable();
        w.gpu_us.sort_unstable();
        let ms = |us: Option<&u32>| {
            us.map_or("-".to_string(), |&us| {
                format!("{:.1}", f64::from(us) / 1000.0)
            })
        };
        let fine = |us: Option<&u32>| {
            us.map_or("-".to_string(), |&us| {
                format!("{:.2}", f64::from(us) / 1000.0)
            })
        };
        let d = &w.decode_to_present_us;
        let g = &w.gpu_us;
        format!(
            "present {secs:.1}s: {} frames, {} missed vblanks, {} pictures, {} unseen ({} replaced, {} queue full), decode to present p50 {} p95 {} max {} ms, compose on the gpu p50 {} p95 {} max {} ms | {}",
            w.frames,
            w.missed,
            w.pictures,
            w.replaced + w.overflow,
            w.replaced,
            w.overflow,
            ms(d.get(d.len() / 2)),
            ms(d.get(d.len() * 95 / 100)),
            ms(d.last()),
            fine(g.get(g.len() / 2)),
            fine(g.get(g.len() * 95 / 100)),
            fine(g.last()),
            self.uplink.take(secs),
        )
    }

    fn json(&self, connected: &Connected) -> serde_json::Value {
        let mut sorted = self.decode_to_present_us.clone();
        sorted.sort_unstable();
        let pct = |p: usize| sorted.get(sorted.len() * p / 100).copied();
        serde_json::json!({
            "frames": self.frames,
            "missed_vblanks": self.missed,
            "new_pictures": self.pictures,
            "unseen_pictures": { "replaced": self.replaced, "queue_full": self.overflow },
            "decode_to_present_us": { "p50": pct(50), "p95": pct(95), "p99": pct(99), "n": sorted.len() },
            "frames_dropped": connected.client().frames_dropped(),
            "rtt_us": connected.client().rtt_us(),
        })
    }
}

/// The stream scenario: captures on schedule, then the verdict and the exit.
fn test_run_step(
    app: &mut App,
    before: Duration,
    after: Duration,
    perf: &StreamPerf,
    connected: &Connected,
) -> Option<Next> {
    let run = app
        .test_run
        .as_ref()
        .filter(|r| r.scenario == Scenario::Stream)?;
    if let Some(second) = run.capture_due(before, after) {
        match app.display.read_back() {
            Ok(Some(frame)) => {
                if let Err(e) = run.capture(&format!("{second}s"), frame) {
                    tracing::warn!("test run: {e:#}");
                }
            }
            Ok(None) => tracing::info!(
                "test run: no read-back at {second}s — this output has no 8-bit pixels"
            ),
            Err(e) => tracing::warn!("test run: read-back at {second}s: {e:#}"),
        }
    }
    if after < Duration::from_secs(run.seconds) {
        return None;
    }
    let run = app.test_run.take()?;
    if let Err(e) = run.write_json("perf.json", &perf.json(connected)) {
        tracing::warn!("test run: perf.json: {e:#}");
    }
    let ok = perf.pictures > 0;
    run.finish(
        app,
        ok,
        &format!("{} pictures over {}s", perf.pictures, run.seconds),
    );
    Some(Next::End(StreamOutcome::Quit))
}

/// A failed connect in a stream scenario ends the run with its reason.
fn end_test_run(app: &mut App, ok: bool, detail: &str) -> Option<StreamOutcome> {
    let run = app
        .test_run
        .take()
        .filter(|r| r.scenario == Scenario::Stream)?;
    run.finish(app, ok, detail);
    Some(StreamOutcome::Quit)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dial shows the session's own mute and scroll direction, and redraws only when one
    /// changed.
    #[test]
    fn the_dial_shows_the_sessions_mute_and_scroll_direction() {
        let mut facts = RingFacts::default();
        let live = SessionFacts {
            mode: (1920, 1080, 60),
            mode_refusals: 0,
            pointer_granted: true,
            pad_mouse_target: 0b1,
            pad_mouse: PadMouseMode::Off,
            audio_mute: punktfunk_core::client::AUDIO_MUTE_LOCAL,
            invert_scroll: true,
        };
        assert!(live.onto(&mut facts));
        assert_eq!(facts.audio_mute, punktfunk_core::client::AUDIO_MUTE_LOCAL);
        assert!(facts.invert_scroll);
        assert!(!live.onto(&mut facts), "nothing new");
        let unmuted = SessionFacts {
            audio_mute: 0,
            ..live
        };
        assert!(unmuted.onto(&mut facts));
        assert_eq!(facts.audio_mute, 0);
        let refused = SessionFacts {
            mode_refusals: 1,
            ..unmuted
        };
        assert!(
            refused.onto(&mut facts),
            "a mode the host turned down is news"
        );
        assert_eq!((facts.mode, facts.mode_refusals), ((1920, 1080, 60), 1));
    }

    /// A pick at the screen's own rate asks for that rate to the millihertz, and any other for
    /// whole hertz.
    #[test]
    fn a_picked_mode_keeps_the_screens_own_rate() {
        let native = Mode::exact(1280, 800, 59_940);
        assert_eq!(picked_mode(native, (1920, 1080, 60)).millihz(), 59_940);
        assert_eq!(picked_mode(native, (1280, 800, 120)).millihz(), 120_000);
        let size = picked_mode(native, (1920, 1080, 60));
        assert_eq!((size.width, size.height), (1920, 1080));
    }

    /// A pad in hand reads its own chords when a stream starts. Without one the keyboard's are
    /// read, and a console that binds no keys says nothing.
    #[test]
    fn the_start_line_names_the_chords_of_the_device_in_hand() {
        let ps5 = resolve("", Client::Ps5, false, "");
        let line = start_line(&ps5, Client::Ps5, true);
        let both = "Touchpad + Cross opens quick actions · \
                    Hold L1 + R1 + Options + Touchpad to leave";
        assert_eq!(line.as_deref(), Some(both));
        assert_eq!(start_line(&ps5, Client::Ps5, false), None);
        let kodi = resolve("", Client::Kodi, false, "");
        let keys = "Ctrl+Alt+Shift+O opens quick actions · Ctrl+Alt+Shift+D to leave";
        assert_eq!(
            start_line(&kodi, Client::Kodi, false).as_deref(),
            Some(keys)
        );
    }

    /// A host that refused the game says so over the picture, once; a game the player got says
    /// nothing.
    #[test]
    fn a_refused_launch_is_said_once() {
        use punktfunk_core::quic::{LaunchOutcome, LaunchOutcomeKind};
        let refused = LaunchOutcome::new(LaunchOutcomeKind::Refused, "Quail is already running.");
        let mut told = None;
        assert_eq!(
            launch_line(&mut told, Some(refused.clone())).as_deref(),
            Some("Quail is already running.")
        );
        assert_eq!(launch_line(&mut told, Some(refused)), None, "once");
        assert_eq!(launch_line(&mut told, None), None);
        let started = LaunchOutcome::new(LaunchOutcomeKind::Spawned, "");
        assert_eq!(launch_line(&mut None, Some(started)), None);
    }

    /// The stream ends with its game, also where that was gone before. A host that keeps the game keeps
    /// the stream, and the picture says why.
    #[test]
    fn a_stream_ends_with_its_game() {
        assert_eq!(stays("Ember Keep", &GameEnd::Ended), None);
        assert_eq!(stays("Ember Keep", &GameEnd::NotRunning), None);
        let kept = GameEnd::Failed("the host is busy".into());
        let line = stays("Ember Keep", &kept).expect("the stream goes on");
        assert!(line.contains("Ember Keep") && line.contains("the host is busy"));
    }

    /// The menu names no game, and offers no End game, once the host said that it started none.
    #[test]
    fn a_refused_game_is_not_the_streams() {
        use punktfunk_core::quic::{LaunchOutcome, LaunchOutcomeKind as Kind};
        let none = |kind| started_nothing(&LaunchOutcome::new(kind, ""));
        assert!(none(Kind::Refused) && none(Kind::Failed));
        assert!(!none(Kind::Spawned) && !none(Kind::Adopted) && !none(Kind::SignInNeeded));
    }

    /// A lost link redials after 0, 1, 2, 4 and 8 s, and a dial that fails asks for the next
    /// wait instead of ending the stream.
    #[test]
    fn a_lost_link_redials_on_the_shared_schedule_until_one_connects() {
        let mut budget = Redial::default();
        let mut waits = Vec::new();
        let never = redial_until(&mut budget, |wait, _| {
            waits.push(wait.as_secs());
            None::<()>
        });
        assert_eq!(never, None);
        assert_eq!(waits, [0, 1, 2, 4, 8]);

        let mut budget = Redial::default();
        let third = redial_until(&mut budget, |_, tries| (tries == 3).then_some(tries));
        assert_eq!(third, Some(3));
        let mut waits = Vec::new();
        redial_until(&mut budget, |wait, _| {
            waits.push(wait.as_secs());
            None::<()>
        });
        assert_eq!(
            waits,
            [4, 8],
            "a stream that fell again at once goes on with the budget"
        );
    }

    /// The dial steps the console's own kinds, then the shared order over this client's rows.
    #[test]
    fn the_dial_steps_the_consoles_own_pads_first() {
        let walk = |own: &[GamepadType]| {
            let mut seen = vec![GamepadType::Auto];
            let mut kind = next_on_dial(GamepadType::Auto, own);
            while kind != GamepadType::Auto {
                seen.push(kind);
                kind = next_on_dial(kind, own);
            }
            seen
        };
        let shared = [
            GamepadType::XboxOne,
            GamepadType::DualSense,
            GamepadType::DualShock4,
        ];
        let nintendo = [GamepadType::JoyConPair, GamepadType::SwitchPro];
        assert_eq!(
            walk(&nintendo),
            [&[GamepadType::Auto][..], &nintendo, &shared].concat()
        );
        assert_eq!(walk(&[]), [&[GamepadType::Auto][..], &shared].concat());
        // A console whose own pad is also a shared kind meets it once, first.
        assert_eq!(
            walk(&[GamepadType::DualSense]),
            [
                GamepadType::Auto,
                GamepadType::DualSense,
                GamepadType::XboxOne,
                GamepadType::DualShock4
            ]
        );
    }

    /// A pad types into the host on the keyboard over the stream: as text, or as keys where the host
    /// takes none. The chord that opens the ring puts that keyboard away first, and sends no Return.
    #[test]
    fn a_pad_types_into_the_host() {
        use pf_client_core::menu_nav::MenuEvent::{Confirm, Tertiary};
        const BACK: u32 = 0x08;
        let (mut ui, mut opener, mut typist) = (StreamUi::default(), None, Typist::default());
        let mut press = |ui: &mut StreamUi, routed, takes_text| {
            assert_eq!(route(routed, ui, &mut opener, (1280, 720)), None);
            let mut sent = Vec::new();
            assert!(typist.type_keys(ui, takes_text, |ev| sent.push((ev.kind, ev.code))));
            (sent, opener)
        };
        let tap = |code| vec![(InputKind::KeyDown, code), (InputKind::KeyUp, code)];
        ui.keyboard(true);
        let text = vec![(InputKind::TextInput, u32::from('q'))];
        assert_eq!(press(&mut ui, Routed::Dial(Confirm), true).0, text);
        let q = tap(u32::from(b'Q'));
        assert_eq!(press(&mut ui, Routed::Dial(Confirm), false).0, q);
        assert_eq!(press(&mut ui, Routed::Dial(Tertiary), false).0, tap(BACK));
        let (down, up) = (Routed::Press(Tertiary), Routed::Release(Tertiary));
        assert_eq!(press(&mut ui, down, true).0, tap(BACK)[..1], "held");
        assert_eq!(press(&mut ui, up, true).0, tap(BACK)[1..]);

        let chord = |pad| Routed::ToggleDial(Some(pad));
        assert_eq!(press(&mut ui, chord(1), true), (Vec::new(), None));
        assert!(!ui.typing() && !ui.ring.open());
        assert_eq!(press(&mut ui, chord(1), true), (Vec::new(), Some(1)));
        assert!(ui.ring.open());
    }

    /// A ring nobody edited reaches the stream with Keyboard on a disc, and one that was edited as it is.
    #[test]
    fn an_unedited_ring_has_the_keyboard() {
        let ring = |stored: &str| {
            let ui = OverlayConfig::parse(&quick_actions(stored).to_json(), RingPlatform::Desktop);
            ui.ring.map(|slot| slot.map(|slot| slot.id()))
        };
        assert_eq!(ring("")[5].as_deref(), Some("keyboard"));
        let own = r#"{"v":2,"ring":["stats",null,null,null,null,"send_text"]}"#;
        assert_eq!(ring(own)[0].as_deref(), Some("stats"));
        assert_eq!(ring(own)[5].as_deref(), Some("send_text"));
        assert_eq!(ring(own)[1], None);
    }

    /// A finger on the console's screen types on the keyboard over the stream: a tap on a key, one held
    /// on Delete for as long as it stays, and one beside the keys puts them away. A button of the keyboard
    /// row is a key, or runs its quick action where a pick on the ring comes from. The ring has no finger.
    #[test]
    fn a_finger_types_into_the_host() {
        const SIZE: (u32, u32) = (1280, 720);
        let (mut ui, mut opener, mut typist) = (StreamUi::default(), None, Typist::default());
        let (mut finger, mut now) = (OverlayFinger::default(), Instant::now());
        let (fonts, look) = (
            theme::build_fonts().expect("fonts"),
            theme::Frame::default(),
        );
        let mut canvas = skia_safe::surfaces::raster_n32_premul((1280, 720)).expect("a canvas");
        // A second of the stream's loop.
        let mut runs = |ui: &mut StreamUi| {
            for _ in 0..60 {
                now += Duration::from_millis(17);
                if ui.set(&StreamFacts::new(SIZE, 1.0, now), None, &look, &fonts) {
                    ui.frame(canvas.canvas(), None, &look, &fonts);
                }
            }
        };
        let mut touches = |ui: &mut StreamUi, at: Option<(f32, f32)>| {
            let fingers = at.map(|(x, y)| TouchPoint { id: 1, x, y });
            let routed = finger.step(fingers.as_slice(), true, SIZE);
            let routed = Routed::Finger(routed.expect("it lands or lifts"));
            assert_eq!(route(routed, ui, &mut opener, SIZE), None);
        };
        let mut sent = |ui: &mut StreamUi| {
            let mut sent = Vec::new();
            assert!(typist.type_keys(ui, true, |ev| sent.push((ev.kind, ev.code))));
            sent
        };

        ui.keyboard(true);
        runs(&mut ui);
        // The keys stand on 602 by 270 px in the middle of the foot. A place there, in tenths of the one
        // and rows of the other.
        let place = |across: f32, row: f32| {
            let x = 640.0 + 602.0 * (across / 10.0 - 0.5);
            let y = 720.0 - 270.0 + 270.0 * (row + 0.5) / 5.0;
            Some((x / 1280.0, y / 720.0))
        };
        touches(&mut ui, place(2.5, 1.0));
        assert!(sent(&mut ui).is_empty(), "it types as it lifts");
        touches(&mut ui, None);
        assert_eq!(sent(&mut ui), [(InputKind::TextInput, u32::from('e'))]);

        touches(&mut ui, place(8.5, 4.0));
        runs(&mut ui);
        assert_eq!(sent(&mut ui), [(InputKind::KeyDown, 0x08)], "held");
        touches(&mut ui, None);
        assert_eq!(sent(&mut ui), [(InputKind::KeyUp, 0x08)]);

        touches(&mut ui, Some((0.5, 0.1)));
        assert!(ui.typing());
        touches(&mut ui, None);
        assert!(!ui.typing() && sent(&mut ui).is_empty());

        ui.ring.set_facts(&RingFacts {
            overlay_actions: r#"{"v":2,"row":["key:f5","end_stream"]}"#.into(),
            ..RingFacts::default()
        });
        ui.keyboard(true);
        runs(&mut ui);
        // The row is as high as a key, over the digits. Its second button is as wide as one.
        let button = |i: f32| Some(((374.0 + 59.0 * i) / 1280.0, 429.0 / 720.0));
        touches(&mut ui, button(0.0));
        touches(&mut ui, None);
        let f5 = [InputKind::KeyDown, InputKind::KeyUp].map(|kind| (kind, 0x74));
        assert_eq!(sent(&mut ui), f5);
        for fires in [None, Some(RingCommand::EndStream)] {
            touches(&mut ui, button(1.0));
            touches(&mut ui, None);
            assert_eq!(ui.ring.take_command(), fires);
        }
        assert!(ui.typing() && !ui.ring.open() && sent(&mut ui).is_empty());
        ui.keyboard(false);

        ui.ring.input(RingInput::Toggle { x: 640.0, y: 360.0 });
        runs(&mut ui);
        for at in [Some((0.02, 0.02)), None] {
            touches(&mut ui, at);
        }
        runs(&mut ui);
        assert!(ui.ring.open(), "the ring is the pad's");
    }
}
