//! App-lifetime SDL3 gamepad service: Settings pad list, a forwarded slot per connected
//! pad, and in-session buttons/axes, DualSense touchpad + motion (`0xCC`), rumble, lightbar,
//! DualSense raw effects, and Steam Controller 2 raw passthrough ([`crate::sc2_capture`]).
//! Held state is zeroed on slot close or detach.
//!
//! Every ask that concerns a stream or a console names its side of the window
//! ([`SideId`]); with one side every call names [`SideId::FIRST`]. A side with a stream
//! attached forwards its controllers; a side without one steers its console with them.
//!
//! Idle never opens a device and keeps the Deck's HIDAPI driver off ([`set_valve_hidapi`]):
//! it kills lizard mode (trackpad-mouse) at *enumeration*. Settings uses ID-based metadata
//! getters. Menu mode ([`GamepadService::set_menu_mode`]) is the exception: a side's pads stay
//! open for [`PadMenuEvent`]s, folded into one sample so any of them navigates; the Deck
//! driver stays off while no side streams. This thread is the single rumble/HID-output
//! consumer. Menu types live in `menu_nav`.
//!
//! `worker` owns SDL and the forwarded slots; `numbers` keeps the player numbers, and a slot's
//! wire index is its number minus one; `route` decides where pad input goes, through each
//! slot's [`crate::shortcuts::Engine`]; `feedback` decides what rumble and HID output a pad is
//! told; `cue` decides how a menu pad plays a haptic cue and `cue_player` plays it;
//! [`crate::ds5`] builds the DualSense effects packets.

mod cue;
mod cue_player;
mod feedback;
mod numbers;
mod route;
mod worker;

use crate::haptics::Feel;
pub use crate::menu_nav::{MenuDir, MenuEvent, MenuPulse, PadBattery, PadInfo};
use crate::shortcuts::{Action, Binding, Phase};
use crate::sides::{SideId, Sides};
pub(crate) use cue::PortState;
use punktfunk_core::client::NativeClient;
use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::gamepad as wire;
pub use route::PadMenuEvent;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use worker::{run, Worker};

/// A shortcut a forwarded pad fired: the pad's side and wire index, the action and its phase.
pub type ShortcutFired = (SideId, u8, Action, Phase);

/// What the console's input test reads of the pads under test: wire bits held on any of them,
/// and the axes of the one pushed furthest. On a two-trackpad pad `BTN_TOUCHPAD` is the right
/// pad.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PadReading {
    pub buttons: u32,
    /// LX LY RX RY (−1…1, +y down), then LT RT (0…1).
    pub axes: [f32; 6],
    /// A two-trackpad pad's left pad is clicked; the wire has no bit for it.
    pub left_pad: bool,
    /// A finger on the touchpad (a Valve pad's right one), then on the left pad: −1…1, +y down.
    pub fingers: [Option<(f32, f32)>; 2],
    /// A menu pad of the test's side holds B, the pad under test or another: the hold that
    /// ends the test.
    pub leave: bool,
}

pub type PadTestSink = Box<dyn Fn(PadReading) + Send>;

/// One console's input test. While it runs, the menu pads of `side` move no menu.
pub struct PadTest {
    /// The side whose console shows the test.
    pub side: SideId,
    /// The controller it reads, as [`PadInfo::id`] names it. `None`: every menu pad of `side`.
    pub pad: Option<u32>,
    /// Hears each reading that differs from the last.
    pub sink: PadTestSink,
}

/// Told the connected-pad count, on the gamepad thread ([`GamepadService::on_pads_changed`]).
pub type PadsHook = Box<dyn Fn(usize) + Send>;

/// What the console asks of a controller's Bluetooth link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkAction {
    /// Disconnect it, which turns it off.
    TurnOff,
    /// Remove its pairing from the system.
    Forget,
}

/// Told, on the gamepad thread, what the console asks of the link of a controller on Bluetooth,
/// with the serial it reports ([`GamepadService::on_link_action`]). The serial is a Bluetooth
/// address for a PlayStation or Switch controller and never reaches a log.
pub type LinkHook = Box<dyn Fn(LinkAction, &str) + Send>;

/// Wakes the loop that pumps a [`GamepadPump`], from the pad thread ([`GamepadPump::bind`]).
pub type PadWake = Box<dyn Fn() + Send>;

// One list per process: the console's service thread never holds the pumped service.
static PAD_TEST: Mutex<Vec<PadTest>> = Mutex::new(Vec::new());

/// The input tests that run now, at most one a side. A side with a test feeds it instead of
/// moving its menu; a side whose test ended gets its pads back, what is still held adopted,
/// not fired.
pub fn set_pad_tests(tests: Vec<PadTest>) {
    *PAD_TEST.lock().unwrap_or_else(|e| e.into_inner()) = tests;
}

/// The Deck's HIDAPI driver on/off. It sends `ID_CLEAR_DIGITAL_MAPPINGS` +
/// `TRACKPAD_NONE` at *enumeration* and feeds the lizard-mode watchdog, so the
/// trackpad-mouse dies while the driver merely runs. Enable only in-session and in an input
/// test of the Deck (paddles, trackpads, gyro). SDL3 applies live; disable restores lizard mode in seconds.
///
/// The Steam Controller drivers (SC1, SC2) stay on: they touch lizard mode only on open,
/// and without them an idle Steam Controller exists only as Steam Input's virtual pad.
fn set_valve_hidapi(enabled: bool) {
    let v = if enabled { "1" } else { "0" };
    sdl3::hint::set("SDL_JOYSTICK_HIDAPI_STEAMDECK", v);
    sdl3::hint::set("SDL_JOYSTICK_HIDAPI_STEAM", "1");
}

/// Disable the Deck driver **before** `SDL_Init`. Enumeration is part of joystick init:
/// setting the hint afterwards detaches the driver only after it has already cleared
/// lizard mode. [`run`] orders this correctly; the pumped path receives a subsystem
/// after enumeration, so callers must invoke this with the other pre-init hints.
pub fn preinit_disable_valve_hidapi() {
    set_valve_hidapi(false);
}

/// Steam Deck probe. `SteamDeck=1` short-circuits; else DMI (Valve + Jupiter/Galileo,
/// readable in the flatpak). Cached — the answer cannot change while we run.
pub fn is_steam_deck() -> bool {
    static DECK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DECK.get_or_init(|| {
        // Valve documents the VALUE: desktop Steam exports `SteamDeck=0`, so a presence
        // check would call every Steam PC a Deck.
        if std::env::var("SteamDeck").is_ok_and(|v| v.trim() == "1") {
            return true;
        }
        let dmi = |f: &str| std::fs::read_to_string(format!("/sys/class/dmi/id/{f}"));
        dmi("board_vendor").is_ok_and(|v| v.trim() == "Valve")
            && dmi("product_name").is_ok_and(|p| matches!(p.trim(), "Jupiter" | "Galileo"))
    })
}

enum Ctl {
    Attach(SideId, Arc<NativeClient>),
    Detach(SideId),
    KindOverride(SideId, GamepadPref),
    Forwarding(SideId, bool),
    /// Physical Guide and Quick Access reach the host.
    SystemButtons(SideId, bool),
    /// `None`: the side the keyboard is on.
    TapButton(Option<SideId>, u32),
    /// Pad-audio streams to render: bit0 = haptics, bit1 = speaker. Settings half of
    /// the tier-A capability declared at slot open.
    PadAudioPrefs(SideId, u8),
    /// Speaker volume in percent per pad key; a key missing from the map plays at full.
    PadSpeakerVolumes(SideId, std::collections::BTreeMap<String, u8>),
    /// Off drops the host's rumble ([`GamepadService::set_rumble`]).
    Rumble(SideId, bool),
    MenuMode(SideId, bool),
    /// The window's sides, and who is on each.
    Sides(Sides),
    Feel(SideId, Feel),
    Mask(SideId, bool),
    /// The ring or a console launch hold is up on a side: its forwarded pads → menu events, or
    /// its menu pads before a stream attaches. It does not mask: without [`Ctl::Mask`] the
    /// same presses also reach the host.
    RingNav(SideId, bool),
    /// The pad shortcuts the forwarded slots of a side run ([`GamepadService::set_shortcuts`]).
    Shortcuts(SideId, Vec<Binding>),
    /// [`GamepadService::on_pads_changed`].
    PadsHook(Option<PadsHook>),
    /// [`GamepadService::on_link_action`].
    LinkHook(Option<LinkHook>),
    /// [`GamepadService::pad_action`], on the controller with this SDL instance id.
    Pad(u32, PadCmd),
    /// Change order, on every controller.
    Order(crate::players::Ask),
}

/// What the console asks of one controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PadCmd {
    /// The Player row: take this number, swapping with whoever holds it.
    Step(u8),
    /// Rumble, and flash the light where no stream holds the controller.
    Identify,
    /// Leave the remembered order, and the system's pairing where the link is Bluetooth.
    Forget,
    /// Disconnect a controller on Bluetooth.
    TurnOff,
}

#[derive(Clone)]
pub struct GamepadService {
    pads: Arc<Mutex<Vec<PadInfo>>>,
    active: Arc<Mutex<Option<PadInfo>>>,
    /// The last [`Self::set_kind_override`] of each side.
    kind: Arc<Mutex<std::collections::BTreeMap<SideId, GamepadPref>>>,
    ctl: Sender<Ctl>,
    menu_rx: async_channel::Receiver<PadMenuEvent>,
    shortcut_rx: async_channel::Receiver<ShortcutFired>,
}

impl GamepadService {
    pub fn start() -> GamepadService {
        let pads = Arc::new(Mutex::new(Vec::new()));
        let active = Arc::new(Mutex::new(None));
        let (ctl, ctl_rx) = std::sync::mpsc::channel();
        let (menu_tx, menu_rx) = async_channel::unbounded();
        let (shortcut_tx, shortcut_rx) = async_channel::unbounded();
        let (p, a) = (pads.clone(), active.clone());
        if let Err(e) = std::thread::Builder::new()
            .name("punktfunk-gamepad".into())
            .spawn(move || {
                if let Err(e) = run(p, a, &ctl_rx, &menu_tx, &shortcut_tx) {
                    tracing::warn!(error = %e, "gamepad service ended — pads disabled");
                }
            })
        {
            tracing::warn!(error = %e, "gamepad service start failed");
        }
        GamepadService {
            pads,
            active,
            kind: Arc::default(),
            ctl,
            menu_rx,
            shortcut_rx,
        }
    }

    /// Caller-pumped variant: SDL grants one thread the event queue, so the session
    /// binary (video+events on its main thread) cannot use [`start`]. Feed every event
    /// to [`GamepadPump::handle_event`] and [`GamepadPump::tick`] once per loop. The worker
    /// still runs on a thread of its own ([`PadThread`]).
    ///
    /// The pump idles until [`GamepadPump::bind`] hands it the subsystem. What the service
    /// is told before then waits for the first tick after it.
    ///
    /// `console`: this process opens on the console. Controllers connected at its start then
    /// rest until their first press. A process that starts straight into a stream has one
    /// controller in use at once, and rests several.
    pub fn pumped(console: bool) -> (GamepadService, GamepadPump) {
        let pads = Arc::new(Mutex::new(Vec::new()));
        let active = Arc::new(Mutex::new(None));
        let (ctl, ctl_rx) = std::sync::mpsc::channel();
        let (menu_tx, menu_rx) = async_channel::unbounded();
        let (shortcut_tx, shortcut_rx) = async_channel::unbounded();
        let (p, a) = (pads.clone(), active.clone());
        let seed: Box<dyn FnOnce(sdl3::GamepadSubsystem) -> Worker> =
            Box::new(move |subsystem| Worker::new(subsystem, p, a, menu_tx, shortcut_tx, console));
        (
            GamepadService {
                pads,
                active,
                kind: Arc::default(),
                ctl,
                menu_rx,
                shortcut_rx,
            },
            GamepadPump {
                pads: None,
                worker: None,
                seed: Some(seed),
                ctl_rx: Some(ctl_rx),
            },
        )
    }

    /// Clone of the shared mpmc channel. A side's events flow while its menu mode or its ring
    /// reads pads; each carries its side and the controller that sent it.
    pub fn menu_events(&self) -> async_channel::Receiver<PadMenuEvent> {
        self.menu_rx.clone()
    }

    /// What the forwarded pads' shortcuts fire, mask or not. A pad's Guide and Quick Access
    /// go to its own wire instead and never show up here.
    pub fn shortcut_events(&self) -> async_channel::Receiver<ShortcutFired> {
        self.shortcut_rx.clone()
    }

    /// The pad bindings of the next stream on `side`: only actions this client can take. A
    /// binding to something nothing performs holds back a press the game was owed. A slot of
    /// the side open now lets go of what its old bindings held; another side's keep theirs.
    pub fn set_shortcuts(&self, side: SideId, bindings: Vec<Binding>) {
        let _ = self.ctl.send(Ctl::Shortcuts(side, bindings));
    }

    /// The forwarded pads of `side` drive its ring, or its menu pads do before a stream attaches
    /// there (a launch hold). Without [`Self::set_masked`] the same presses also reach the host.
    pub fn set_ring_nav(&self, side: SideId, on: bool) {
        let _ = self.ctl.send(Ctl::RingNav(side, on));
    }

    /// While on and no stream is attached on `side`, its pads stay open for menu events.
    pub fn set_menu_mode(&self, side: SideId, on: bool) {
        let _ = self.ctl.send(Ctl::MenuMode(side, on));
    }

    /// A menu cue on the pad of `side` that acted last. No-op while a stream is attached there
    /// or no pad of that side is open.
    pub fn feel(&self, side: SideId, feel: Feel) {
        let _ = self.ctl.send(Ctl::Feel(side, feel));
    }

    pub fn pads(&self) -> Vec<PadInfo> {
        self.pads.lock().unwrap().clone()
    }

    /// Each number held on `side` with the seconds its place still waits, read without a copy
    /// of the list: the stream's chrome asks every frame. A hold no side keeps shows on each.
    pub fn held(&self, side: SideId) -> Vec<(u8, u32)> {
        (self.pads.lock().unwrap().iter())
            .filter(|p| p.side.is_none_or(|on| on == side))
            .filter_map(|p| Some((p.number?, p.held?)))
            .collect()
    }

    /// A Deck's own controls play on `side` without grips, trackpads or gyro
    /// ([`PadInfo::limited`]).
    pub fn limited(&self, side: SideId) -> bool {
        let pads = self.pads.lock().unwrap();
        pads.iter().any(|p| p.limited && p.side == Some(side))
    }

    pub fn active(&self) -> Option<PadInfo> {
        self.active.lock().unwrap().clone()
    }

    /// Explicit controller-type of `side` (`Auto` = per pad). The host builds a pad from its
    /// [`InputKind::GamepadArrival`](punktfunk_core::input::InputKind::GamepadArrival) and
    /// never swaps a built one, so a change mid-session re-plugs each forwarded pad of the side
    /// whose declared kind moves. Another side's pads keep theirs.
    pub fn set_kind_override(&self, side: SideId, pref: GamepadPref) {
        self.kind.lock().unwrap().insert(side, pref);
        let _ = self.ctl.send(Ctl::KindOverride(side, pref));
    }

    /// The controller-type [`Self::set_kind_override`] last asked for on `side`.
    pub fn kind_override(&self, side: SideId) -> GamepadPref {
        let kinds = self.kind.lock().unwrap();
        kinds.get(&side).copied().unwrap_or(GamepadPref::Auto)
    }

    /// Off, `side` holds no slot: no arrival and the hidraw node stays free for a passthrough
    /// tool (SDL HIDAPI takes it at open). Pad shortcuts listen only on forwarded pads;
    /// menu navigation is untouched. Call before [`Self::attach`]; the default is on.
    pub fn set_forwarding(&self, side: SideId, on: bool) {
        let _ = self.ctl.send(Ctl::Forwarding(side, on));
    }

    /// Overlay owns the controllers of `side`: hold each of its forwarded pads NEUTRAL. Not
    /// [`set_forwarding`](Self::set_forwarding) — that sends
    /// [`GamepadRemove`](punktfunk_core::input::InputKind::GamepadRemove) (the game sees an
    /// unplug). Masking keeps slots open, flushes held state so a
    /// stick stops steering, and adopts (does not replay) on the way back.
    ///
    /// SDL's own unfocused-window gate cannot fire on a Deck in Gaming Mode:
    /// gamescope keeps this client focused in its own Xwayland ctx.
    pub fn set_masked(&self, side: SideId, on: bool) {
        let _ = self.ctl.send(Ctl::Mask(side, on));
    }

    /// `forward_raw` gates physical Guide/QAM of the pads on `side` onto the wire (off = local
    /// shell; on a Gaming-Mode host, forwarding opens both overlays). A local one never reaches
    /// the pad shortcuts; a shortcut's Guide still reaches the host.
    pub fn set_system_buttons(&self, side: SideId, forward_raw: bool) {
        let _ = self.ctl.send(Ctl::SystemButtons(side, forward_raw));
    }

    /// Synthetic host Guide on the stream of the side the keyboard is on, for a caller outside
    /// the window: down now, up [`TAP_PRESS`](crate::shortcuts::TAP_PRESS) later, on its first
    /// forwarded slot (pad 0 if none). No-op with no stream there.
    pub fn tap_guide(&self) {
        let _ = self.ctl.send(Ctl::TapButton(None, wire::BTN_GUIDE));
    }

    /// A synthetic tap of any system button on the stream of `side` — the quick-action ring's
    /// route, which carries the bit its slot stands for. `MISC1` stands for Quick Access
    /// ([`Self::tap_qam`]).
    pub fn tap_button(&self, side: SideId, bit: u32) {
        let _ = self.ctl.send(Ctl::TapButton(Some(side), bit));
    }

    /// The host's Quick Access, as [`Self::tap_guide`] taps Guide: `MISC1` where that pad's
    /// host device has the button, else Guide and then A, the chord Steam reads on every other
    /// pad ([`wire::quick_access_presses`]). Synthetic only: a physical press is never rewritten.
    pub fn tap_qam(&self) {
        let _ = self.ctl.send(Ctl::TapButton(None, wire::BTN_MISC1));
    }

    /// Tier-A capability bits declared at slot open on `side` (DualSense/Edge only; others
    /// 0). Call before [`Self::attach`]. Default is nothing — an embedder that never
    /// calls this keeps the wire bytes unchanged.
    pub fn set_pad_audio_prefs(&self, side: SideId, haptics: bool, speaker: bool) {
        let bits = (haptics as u8) | ((speaker as u8) << 1);
        let _ = self.ctl.send(Ctl::PadAudioPrefs(side, bits));
    }

    /// DualSense speaker volume per pad key ([`PadInfo::key`]) on `side`, in percent. Replaces
    /// the side's whole map; its open pads pick it up at once, a pad that opens later at its
    /// slot open.
    pub fn set_pad_speaker_volumes(
        &self,
        side: SideId,
        volumes: std::collections::BTreeMap<String, u8>,
    ) {
        let _ = self.ctl.send(Ctl::PadSpeakerVolumes(side, volumes));
    }

    /// Off, the host's rumble never reaches a pad on `side`. Call before [`Self::attach`]; the
    /// default is on.
    pub fn set_rumble(&self, side: SideId, on: bool) {
        let _ = self.ctl.send(Ctl::Rumble(side, on));
    }

    /// `hook` hears the connected-pad count at once and then on every change, on the gamepad
    /// thread. The worker owns it: it is dropped when replaced, by `None`, or when the service's
    /// last handle goes and the worker ends.
    pub fn on_pads_changed(&self, hook: Option<PadsHook>) {
        let _ = self.ctl.send(Ctl::PadsHook(hook));
    }

    /// `hook` hears what the console asks of the link of a controller on Bluetooth (`turn_off`
    /// and `forget`), on the gamepad thread. The worker owns it, as it owns the pads hook.
    pub fn on_link_action(&self, hook: Option<LinkHook>) {
        let _ = self.ctl.send(Ctl::LinkHook(hook));
    }

    /// The console's `action` on controller `pad` ([`PadInfo::id`]): `step` to player `to`,
    /// `identify`, `forget` or `turn_off`. `order_start`, `order_done` and `order_back` run
    /// Change order on every controller, whatever `pad` names. Another action, or a `pad` that
    /// names no controller, does nothing.
    pub fn pad_action(&self, action: &str, pad: &str, to: Option<u8>) {
        use crate::players::Ask;
        let ask = match action {
            "order_start" => Some(Ask::Start),
            "order_done" => Some(Ask::Done),
            "order_back" => Some(Ask::Back),
            _ => None,
        };
        if let Some(ask) = ask {
            let _ = self.ctl.send(Ctl::Order(ask));
            return;
        }
        let Ok(pad) = pad.parse::<u32>() else {
            return;
        };
        let cmd = match (action, to) {
            ("step", Some(to)) => PadCmd::Step(to),
            ("identify", _) => PadCmd::Identify,
            ("forget", _) => PadCmd::Forget,
            ("turn_off", _) => PadCmd::TurnOff,
            _ => return,
        };
        let _ = self.ctl.send(Ctl::Pad(pad, cmd));
    }

    /// The window's sides changed: which are open and which controller is on each. Call after
    /// every change to the window's [`Sides`]. A controller that changes sides lets go on the old
    /// one first; until the first call every controller is on [`SideId::FIRST`].
    pub fn set_sides(&self, sides: &Sides) {
        let _ = self.ctl.send(Ctl::Sides(sides.clone()));
    }

    /// A stream on `side`: its controllers become slots on `connector`.
    pub fn attach(&self, side: SideId, connector: Arc<NativeClient>) {
        let _ = self.ctl.send(Ctl::Attach(side, connector));
    }

    /// The stream on `side` ends. Its slots and held places go; another side's stream plays on.
    pub fn detach(&self, side: SideId) {
        let _ = self.ctl.send(Ctl::Detach(side));
    }

    /// The active pad's kind, or the host default if none. Read *before* attach, when a
    /// Deck's built-in controls are still Steam Input's pad, which already reads as a Deck.
    /// A Deck with no pad at all is still a Deck, so paddles and gyro land.
    pub fn auto_pref(&self) -> GamepadPref {
        match self.active() {
            Some(p) => p.pref,
            None if is_steam_deck() => GamepadPref::SteamDeck,
            None => GamepadPref::Auto,
        }
    }
}

/// A pumped service's worker on a thread of its own. Left to SDL, the joystick update runs
/// inside every event pump of the caller's thread, a millisecond apart while a pad is open,
/// and a driver may block in it: the Steam Deck's feeds its lizard-mode watchdog with three
/// feature reports, 8 ms in all. The caller's thread presents the video.
///
/// So the update leaves SDL's pump for this thread, and with it everything the worker asks
/// of a pad: SDL holds its joystick lock through an update, and a caller reading a pad
/// then would wait as long. The caller's event wait blocks until an event or its timeout.
/// Pad events still land in the caller's queue; [`GamepadPump::handle_event`] hands them on.
struct PadThread {
    tx: Sender<PadMsg>,
    thread: std::thread::JoinHandle<(Parked, Receiver<Ctl>)>,
}

enum PadMsg {
    Event(sdl3::event::Event),
    Stop,
}

/// The worker between threads: built on the caller's, run on the pad thread, handed back.
struct Parked(Worker);

// SAFETY: SDL's joystick API is thread-safe behind its own lock, the sdl3 handles the worker
// holds are counted atomically, and one thread at a time owns the worker.
unsafe impl Send for Parked {}

impl PadThread {
    const AUTO_UPDATE: &'static str = "SDL_AUTO_UPDATE_JOYSTICKS";

    /// `None`: the thread did not start, and the worker is lost with it.
    fn start(worker: Worker, ctl: Receiver<Ctl>, wake: PadWake) -> Option<PadThread> {
        let (tx, rx) = std::sync::mpsc::channel();
        let parked = Parked(worker);
        let thread = std::thread::Builder::new()
            .name("pf-pads".into())
            .spawn(move || Self::run(parked, ctl, &rx, &wake))
            .map_err(|e| tracing::warn!(error = %e, "pad thread did not start — pads disabled"))
            .ok()?;
        sdl3::hint::set(Self::AUTO_UPDATE, "0");
        Some(PadThread { tx, thread })
    }

    fn run(
        mut parked: Parked,
        ctl: Receiver<Ctl>,
        rx: &Receiver<PadMsg>,
        wake: &PadWake,
    ) -> (Parked, Receiver<Ctl>) {
        crate::audio_rt::boost_and_log("pads");
        let w = &mut parked.0;
        'run: loop {
            // A millisecond with a pad open, as SDL's pump updated. Closed, only hotplug
            // and the control queue are due.
            let nap = Duration::from_millis(if w.has_open_pad() { 1 } else { 30 });
            let mut next = match rx.recv_timeout(nap) {
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break 'run,
                first => first.ok(),
            };
            while let Some(msg) = next {
                match msg {
                    PadMsg::Event(event) => w.handle_event(event),
                    PadMsg::Stop => break 'run,
                }
                next = rx.try_recv().ok();
            }
            // SAFETY: callable from any thread by SDL's contract; the worker holds the
            // subsystem.
            unsafe { sdl3::sys::joystick::SDL_UpdateJoysticks() };
            let _ = w.drain_ctl(&ctl);
            w.shortcut_poll();
            w.menu_poll();
            w.battery_poll();
            w.players_poll();
            w.feel_poll();
            w.render_feedback();
            if w.take_posted() {
                wake();
            }
        }
        w.close_all_slots();
        (parked, ctl)
    }

    /// Stop the thread, every slot closed, and take back what it held. `None`: it panicked.
    fn stop(self) -> Option<(Worker, Receiver<Ctl>)> {
        let _ = self.tx.send(PadMsg::Stop);
        let held = self.thread.join().ok();
        sdl3::hint::set(Self::AUTO_UPDATE, "1");
        held.map(|(parked, ctl)| (parked.0, ctl))
    }
}

/// Caller-pumped half of [`GamepadService::pumped`]: events plus a periodic tick, each a
/// no-op until [`Self::bind`].
pub struct GamepadPump {
    /// Holds the worker and the control queue while it runs.
    pads: Option<PadThread>,
    worker: Option<Worker>,
    /// Builds the worker at [`Self::bind`].
    seed: Option<Box<dyn FnOnce(sdl3::GamepadSubsystem) -> Worker>>,
    ctl_rx: Option<Receiver<Ctl>>,
}

impl GamepadPump {
    /// Start the worker on `subsystem`; a second call does nothing. Valve HIDAPI is held off
    /// here too late, since enumeration already ran: call [`preinit_disable_valve_hidapi`]
    /// with the other pre-`SDL_Init` hints. This still re-asserts off after an earlier session.
    ///
    /// `wake` runs on the pad thread after the worker posts menu or shortcut events, for a
    /// caller that polls for them. The pad event behind one reaches the caller's loop before
    /// the worker has handled it, so that pass finds nothing yet.
    pub fn bind(&mut self, subsystem: sdl3::GamepadSubsystem, wake: PadWake) {
        if let Some(seed) = self.seed.take() {
            set_valve_hidapi(false);
            let worker = seed(subsystem);
            if let Some(ctl) = self.ctl_rx.take() {
                self.pads = PadThread::start(worker, ctl, wake);
                return;
            }
            self.worker = Some(worker);
        }
    }

    pub fn handle_event(&mut self, event: sdl3::event::Event) {
        if let Some(pads) = &self.pads {
            let _ = pads.tx.send(PadMsg::Event(event));
            return;
        }
        if let Some(w) = &mut self.worker {
            w.handle_event(event);
        }
    }

    /// Per-wakeup work: ctl drain, shortcut holds, menu repeat, the player numbers' clock, menu
    /// cues, rumble/HID. ≲30 ms keeps shortcut holds and haptics inside the threaded worker's
    /// tolerances. Nothing while the pad thread holds the worker: it does this work itself.
    pub fn tick(&mut self) {
        let (Some(w), Some(ctl)) = (&mut self.worker, &self.ctl_rx) else {
            return;
        };
        let _ = w.drain_ctl(ctl);
        w.shortcut_poll();
        w.menu_poll();
        w.battery_poll();
        w.players_poll();
        w.feel_poll();
        w.render_feedback();
    }

    /// Close every forwarded slot now. [`GamepadService::detach`] only posts `Ctl::Detach`;
    /// without another [`tick`](Self::tick) the flush never runs, and slots have no `Drop`
    /// that silences them. Closes directly rather than draining ctl: this also runs from
    /// `Drop`, and `drain_ctl` would `unwrap` a poisoned lock during unwind.
    pub fn shutdown(&mut self) {
        // The worker comes back to drop on this thread, where SDL was started.
        if let Some((worker, ctl)) = self.pads.take().and_then(PadThread::stop) {
            self.worker = Some(worker);
            self.ctl_rx = Some(ctl);
        }
        if let Some(w) = &mut self.worker {
            w.close_all_slots();
        }
    }
}

/// Last-resort silence: a `?` exit skips an explicit [`shutdown`](GamepadPump::shutdown).
/// Call `shutdown` at the normal exit so the pad goes quiet before a long teardown.
impl Drop for GamepadPump {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unbound pump runs nothing: what the service is told waits for the worker, and Auto
    /// reads no pad, as it did when the pump was built bound.
    #[test]
    fn an_unbound_pump_keeps_what_the_service_is_told() {
        let (service, mut pump) = GamepadService::pumped(true);
        service.set_kind_override(SideId::FIRST, GamepadPref::Auto);
        service.set_forwarding(SideId::FIRST, false);
        pump.tick();
        pump.shutdown();
        assert!(service.active().is_none());
        let no_pad = if is_steam_deck() {
            GamepadPref::SteamDeck
        } else {
            GamepadPref::Auto
        };
        assert_eq!(service.auto_pref(), no_pad);
        let queued: Vec<Ctl> = pump.ctl_rx.iter().flat_map(|rx| rx.try_iter()).collect();
        assert!(matches!(
            queued[..],
            [
                Ctl::KindOverride(SideId::FIRST, GamepadPref::Auto),
                Ctl::Forwarding(SideId::FIRST, false)
            ]
        ));
    }

    /// Each side reads back the controller type it was given; the ring of one side cycles
    /// from its own.
    #[test]
    fn each_side_keeps_its_own_controller_type() {
        let (service, _pump) = GamepadService::pumped(true);
        let mut window = Sides::new(2);
        let right = window
            .open(crate::sides::Who::Keyboard)
            .expect("a second side");
        service.set_kind_override(SideId::FIRST, GamepadPref::DualSense);
        service.set_kind_override(right, GamepadPref::Xbox360);
        assert_eq!(service.kind_override(SideId::FIRST), GamepadPref::DualSense);
        assert_eq!(service.kind_override(right), GamepadPref::Xbox360);
        window.close(right);
        let unset = window
            .open(crate::sides::Who::Keyboard)
            .expect("a new side");
        assert_eq!(service.kind_override(unset), GamepadPref::Auto);
    }

    /// The console's step, identify, forget and turn off reach the worker for the controller its
    /// id names. Rumble is Android's, and a step names its number. Change order names no
    /// controller.
    #[test]
    fn the_consoles_commands_name_a_controller_by_its_id() {
        let (service, pump) = GamepadService::pumped(true);
        service.pad_action("step", "7", Some(2));
        service.pad_action("identify", "7", None);
        service.pad_action("forget", "12", None);
        service.pad_action("turn_off", "9", None);
        service.pad_action("rumble", "7", None);
        service.pad_action("step", "7", None);
        service.pad_action("identify", "054c:0ce6:DualSense", None);
        service.pad_action("order_start", "", None);
        service.pad_action("order_done", "7", None);
        service.pad_action("order_back", "", None);
        let queued: Vec<Ctl> = pump.ctl_rx.iter().flat_map(|rx| rx.try_iter()).collect();
        use crate::players::Ask;
        assert!(matches!(
            queued[..],
            [
                Ctl::Pad(7, PadCmd::Step(2)),
                Ctl::Pad(7, PadCmd::Identify),
                Ctl::Pad(12, PadCmd::Forget),
                Ctl::Pad(9, PadCmd::TurnOff),
                Ctl::Order(Ask::Start),
                Ctl::Order(Ask::Done),
                Ctl::Order(Ask::Back)
            ]
        ));
    }
}
