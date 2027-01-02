//! Session lifecycle: one SDL context on the caller's main thread drives the window,
//! Vulkan presenter, input capture, pumped gamepad service, and the session pump's
//! event/frame channels.
//!
//! Two modes, one loop. **single** (`run_session`) is one `--connect` stream and
//! exits when it ends. **browse** (`run_browse`) idles the console library between
//! streams; overlay actions launch, session end returns to the library.
//!
//! Stdout is the machine interface ([`SessionLine`]). With `json_status`, `ready` after the
//! first presented frame. Once per window, `stats` with the snapshot: while the overlay tier
//! is not Off, and at every tier under [`SessionOpts::control`]. Logs go to stderr.
//!
//! Each pass runs the same phases in order: SDL events and the input ticks (`events.rs`),
//! browse actions and the session drain (`stream.rs`), the overlay (`shell.rs`), then the
//! video present and its 1 Hz window (`pace.rs`). [`Shell`] holds what setup built, [`Side`]
//! one side of the window and [`StreamState`] one stream's life. The window starts with one
//! side; each phase runs over every side, and `aim.rs` says which side an event acts on. One
//! present a pass shows every side.
//!
//! A side's shortcuts are its launch's bindings (`shortcuts.rs`): the keyboard's engine runs
//! here over the side the keyboard types on, each forwarded pad's in the gamepad worker over
//! the side the pad is on.

use crate::backend::Presenter;
use crate::input::Capture;
use crate::overlay::{
    FrameCtx, Overlay, OverlayAction, OverlayFrame, PointerButton, PointerInput, RingCommand,
    RingFacts, RingInput, SessionPhase,
};
use crate::present_pace::{off_grid_ns, Cadence, FrameStore, SourcePacer};
use crate::touch::{Abs, Act, FingerPhase};
use crate::vk::{FrameInput, Presented, SidePicture};
use anyhow::{Context as _, Result};
use pf_client_core::gamepad::{GamepadPump, GamepadService, PadMenuEvent, ShortcutFired};
use pf_client_core::orchestrate::{emit, SessionLine};
use pf_client_core::session::{self, DecodeFacts, SessionEvent, SessionHandle, SessionParams};
use pf_client_core::sides::{Rect, SideId, Sides, Who};
use pf_client_core::trust::{MouseMode, PresentPriority, StatsVerbosity, TouchMode};
use pf_client_core::video::VulkanDecodeDevice;
use pf_client_core::video::{DecodeHealth, DecodedFrame, DecodedImage};
use punktfunk_core::client::{NativeClient, Redial};
use punktfunk_core::config::Mode;
use punktfunk_core::hud::{self, StatsSnapshot};
use punktfunk_core::quic::HdrMeta;
use punktfunk_core::video_fit::{self, VideoFit};
use sdl3::event::{DisplayEvent, Event, WindowEvent};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod aim;
mod battery;
mod control;
mod events;
mod map;
mod overlay_facts;
mod pace;
mod pace_step;
mod restart;
mod screens;
mod shell;
mod shortcuts;
mod stream;

use pace::{OverlayDamage, PresentHealth, PresentWindow, WindowClock};
use stream::ResizeIndicator;

/// [`SessionOpts::on_connected`]: host fingerprint, then Welcome's management-API
/// port (`0` = none advertised).
pub type ConnectedFn = Box<dyn FnMut([u8; 32], u16)>;

/// The input and present fields seed the window. Browse mode replaces them with each launch's
/// [`SessionParams`] values, so a setting changed in the console applies to the next stream.
/// Each stream sizes itself and grabs shortcuts by its own launch's params.
pub struct SessionOpts {
    pub window_title: String,
    pub fullscreen: bool,
    /// Desktop top-left; `None` = primary-display center. Shells pass their own window so
    /// the stream opens on the same monitor (fullscreen follows that display).
    pub window_pos: Option<(i32, i32)>,
    /// The overlay's tier at start; a shortcut cycles it live. Off writes no `stats` line,
    /// unless [`Self::control`] is set.
    pub stats_verbosity: StatsVerbosity,
    /// Per stream. A mouse-only client leaves the default and never sees a finger.
    pub touch_mode: TouchMode,
    /// `Capture` (pointer lock + relative) or `Desktop` (uncaptured absolute). A shortcut flips
    /// it live; while the host is in Game Mode the mouse stays captured.
    pub mouse_mode: MouseMode,
    pub invert_scroll: bool,
    /// The `shortcuts` blob, resolved; empty is the desktop's defaults. Each side starts with
    /// it and takes its own launch's ([`SessionParams::shortcuts`]).
    pub shortcuts: String,
    /// `Latency` = newest-wins arrival pacing; `Smooth { buffer }` = FIFO one frame per latch
    /// slot. `PUNKTFUNK_PRESENTER=arrival` forces the latency drain without a rebuild.
    pub present_priority: PresentPriority,
    /// Tear-free present, from `Settings::vsync`. Off asks for a tearing mode; the mode that
    /// took is named in the stats line.
    pub vsync: bool,
    /// Prefer a present mode that drives VRR when the session starts fullscreen.
    pub allow_vrr: bool,
    /// Upscale a stream shown larger than it was sent, from `Settings::upscale`.
    pub upscale: bool,
    pub json_status: bool,
    /// The parent's commands for the first side's stream, and the `state` line that answers
    /// them ([`pf_client_core::session_control`]).
    pub control: Option<std::sync::mpsc::Receiver<pf_client_core::session_control::Received>>,
    /// Once on `Connected`: host fingerprint and Welcome's management-API port (`0` = none).
    /// This loop stays store-agnostic. The port is the one moment a client has it without mDNS.
    pub on_connected: Option<ConnectedFn>,
    /// `None` is the Skia-free build (stats stay stdout-only). Init failure degrades to `None`
    /// with a warning rather than killing the session. Browse mode requires one.
    pub overlay: Option<Box<dyn Overlay>>,
    /// Starting logical size; `None` = `Shell::open`'s fallback, which a single stream
    /// without Match-window then resizes to the stream. Match-window passes the persisted
    /// last size so the first connect's mode already matches the glass.
    pub window_size: Option<(u32, u32)>,
    /// Gets the logical size at each Match-window resize-end, for persist.
    pub on_window_size: Box<dyn FnMut(u32, u32)>,
    /// How a frame of another aspect fills the window. The blit and every absolute input
    /// map through the same [`video_fit::place`].
    pub video_fit: VideoFit,
    /// Browse mode: return, as Quit does, once no controller has been attached for
    /// [`NO_PAD_GRACE`] while no stream is up. Set by a desktop shell that opened the
    /// console because a controller connected.
    pub until_no_pads: bool,
}

/// How long [`SessionOpts::until_no_pads`] waits: a Bluetooth reconnect or Steam Input
/// re-enumerating a pad is not a player putting the controller down.
pub const NO_PAD_GRACE: Duration = Duration::from_secs(3);

/// [`SessionOpts::until_no_pads`]' clock: armed once a controller was seen, running while
/// none is attached.
#[derive(Default)]
struct PadAbsence {
    seen: bool,
    since: Option<Instant>,
}

impl PadAbsence {
    /// `pads` is `None` while a stream is up, which holds the clock. `true` once no
    /// controller has been attached for [`NO_PAD_GRACE`].
    fn tick(&mut self, pads: Option<usize>, now: Instant) -> bool {
        match pads {
            Some(0) if self.seen => {
                now.duration_since(*self.since.get_or_insert(now)) >= NO_PAD_GRACE
            }
            Some(0) => false,
            Some(_) => {
                self.seen = true;
                self.since = None;
                false
            }
            None => {
                self.since = None;
                false
            }
        }
    }
}

#[cfg(test)]
mod pad_absence_tests {
    use super::{PadAbsence, NO_PAD_GRACE};
    use std::time::{Duration, Instant};

    #[test]
    fn leaves_after_the_grace_never_mid_stream() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut clock = PadAbsence::default();
        // No controller yet: the console was opened some other way, or SDL is still counting.
        assert!(!clock.tick(Some(0), at(0)));
        assert!(!clock.tick(Some(0), at(10_000)));
        assert!(!clock.tick(Some(1), at(10_000)));
        assert!(!clock.tick(Some(0), at(11_000)));
        // A pad back inside the grace resets it.
        assert!(!clock.tick(Some(1), at(12_000)));
        assert!(!clock.tick(Some(0), at(13_000)));
        // A stream holds the clock; the grace starts again once it ends.
        assert!(!clock.tick(None, at(20_000)));
        assert!(!clock.tick(Some(0), at(21_000)));
        let limit = 21_000 + NO_PAD_GRACE.as_millis() as u64;
        assert!(!clock.tick(Some(0), at(limit - 1)));
        assert!(clock.tick(Some(0), at(limit)));
    }
}

pub enum Outcome {
    /// `None` = user quit; `Some` = the reason the pump reported.
    Ended(Option<String>),
    ConnectFailed {
        msg: String,
        trust_rejected: bool,
        /// The host's typed refusal, when it answered with one.
        refused: Option<punktfunk_core::reject::RejectReason>,
    },
    /// The invite led to no host.
    JoinFailed {
        msg: String,
        why: punktfunk_core::error::InviteError,
    },
}

/// Browse-mode overlay action result.
pub enum ActionOutcome {
    Handled,
    /// Launch. Boxed because SessionParams is large next to the unit variants.
    Start(Box<SessionParams>),
    /// The launch was refused before any dial, and the handler said why on its own: the
    /// console's connect ends.
    Refused,
    Quit,
}

/// The pads' service and the pump that drives it from this loop
/// ([`GamepadService::pumped`]). The caller builds them, so it keeps a clone of the service.
pub type Pads = (GamepadService, GamepadPump);

/// One `--connect` stream; returns when it ends.
pub fn run_session<F>(opts: SessionOpts, pads: Pads, build_params: F) -> Result<Outcome>
where
    F: FnOnce(
        &GamepadService,
        Mode,
        Option<HdrMeta>,
        Arc<AtomicBool>,
        Option<VulkanDecodeDevice>,
    ) -> SessionParams,
{
    let mut build = Some(build_params);
    run_inner(
        opts,
        pads,
        ModeCtl::Single(Box::new(move |gp, native, hdr, fs, vk| {
            (build.take().expect("single build runs once"))(gp, native, hdr, fs, vk)
        })),
    )
}

/// Console library idles between streams. `on_action` gets every overlay action with the side
/// whose console raised it, plus what a launch needs: gamepad service, native display mode,
/// the window display's HDR volume ([`window_display_hdr`]), a fresh `force_software` flag,
/// the presenter's Vulkan decode device.
pub fn run_browse<F>(opts: SessionOpts, pads: Pads, on_action: F) -> Result<()>
where
    F: FnMut(
        SideId,
        OverlayAction,
        &GamepadService,
        Mode,
        Option<HdrMeta>,
        Arc<AtomicBool>,
        Option<VulkanDecodeDevice>,
    ) -> ActionOutcome,
{
    anyhow::ensure!(
        opts.overlay.is_some(),
        "--browse needs the console UI (a build with the `ui` feature)"
    );
    run_inner(opts, pads, ModeCtl::Browse(Box::new(on_action))).map(|_| ())
}

/// Params builder for the one single-mode session. It runs once, after the presenter and
/// before the overlay and the pads' SDL subsystem.
type BuildParams<'a> = Box<
    dyn FnMut(
            &GamepadService,
            Mode,
            Option<HdrMeta>,
            Arc<AtomicBool>,
            Option<VulkanDecodeDevice>,
        ) -> SessionParams
        + 'a,
>;
type OnAction<'a> = Box<
    dyn FnMut(
            SideId,
            OverlayAction,
            &GamepadService,
            Mode,
            Option<HdrMeta>,
            Arc<AtomicBool>,
            Option<VulkanDecodeDevice>,
        ) -> ActionOutcome
        + 'a,
>;

/// The two run modes, type-erased so one loop serves both.
enum ModeCtl<'a> {
    Single(BuildParams<'a>),
    Browse(OnAction<'a>),
}

/// Custom SDL event pushed when a decoded frame lands ([`stream::FrameQueue`]) and when a
/// present completes. Pure wake-up: the loop drains the frame channels regardless of why it
/// woke.
struct FrameWake;

/// What setup builds and every pass of the loop reads, across streams. Field order is
/// drop order: the overlay before the presenter it renders on, the presenter before the
/// window, the SDL context after everything that uses it.
struct Shell {
    overlay_damage: OverlayDamage,
    /// Files of the drop that is arriving: SDL names them one event each, then says it is done.
    dropped: Vec<std::path::PathBuf>,
    /// The side whose ring Keyboard slot holds text input on, which summons Steam's OSK under
    /// gamescope. `None` while off.
    ring_keyboard: Option<SideId>,
    /// A key press held while SDL text input is on toward a text host. The `TextInput` SDL
    /// queues behind it replaces it; any other event sends it as the key.
    typed_key: Option<(sdl3::keyboard::Scancode, bool)>,
    /// Why SDL text input is on (IME, Steam's keyboard); `None` while off. Toggled edge-wise —
    /// start/stop are not free on Wayland.
    text_input_on: Option<events::TextWant>,
    overlay_frame: Option<OverlayFrame>,
    /// The stats tier the next stream starts with: the last launch's. Each stream then keeps
    /// its own ([`Chosen`]).
    stats_verbosity: StatsVerbosity,
    fullscreen: bool,
    /// A pad's Release input left fullscreen; its press back in restores it.
    pad_left_fullscreen: bool,
    mouse: sdl3::mouse::MouseUtil,
    event_pump: sdl3::EventPump,
    /// Native display mode — the `0 = native` fallback for the requested stream mode.
    native: Mode,
    /// Window focus is one input to the pad mask (`ui_wants_mask`).
    focus_lost: bool,
    /// Gaming Mode's Steam menu / QAM drive the same physical pad we forward, and
    /// gamescope never takes our X focus away, so SDL's background-input gate cannot
    /// fire there. `None` everywhere else, where window focus is the signal.
    #[cfg(target_os = "linux")]
    overlay_focus: Option<pf_client_core::overlay_focus::OverlayFocus>,
    menu_rx: async_channel::Receiver<PadMenuEvent>,
    /// What the forwarded pads' shortcuts fire.
    shortcut_rx: async_channel::Receiver<ShortcutFired>,
    /// SDL's screen saver hold as last set. SDL holds it from start, so this begins `true`.
    screen_held: bool,
    /// The same hold on the screen saver's bus name, for a flatpak, where SDL's reaches no
    /// Steam Game Mode. Held exactly while `screen_held` is.
    #[cfg(target_os = "linux")]
    screen_hold: Option<pf_client_core::screen_hold::ScreenHold>,
    /// A title this device's own host started plays on every side: the console draws nothing
    /// and holds no screen saver ([`Overlay::playing_here`]). Each side lets its pads go on
    /// its own ([`Side::let_go`]).
    let_go: bool,
    pump: GamepadPump,
    gamepad: GamepadService,
    overlay: Option<Box<dyn Overlay>>,
    /// `knobs.osd_scale` on top of the display DPI: a preference, read once.
    osd_scale_pref: f32,
    /// [`FrameCtx::game_mode`]: read at open and again on each return of the focus, which is
    /// when the person may have moved Steam's slider.
    game_mode: Option<f32>,
    /// `false` under `knobs.presenter_arrival`: no glass gate, no presenter window line.
    pacing_active: bool,
    /// The latch grid, the glass gate, the refresh probe and the slot pick: the panel's, so
    /// the window's. A stream that starts alone starts it over.
    clock: WindowClock,
    /// Read once at open; each stream's pacer and each further screen's presenter take theirs.
    knobs: crate::knobs::Knobs,
    /// Chosen once at open; each further screen's presenter is the same backend.
    backend: crate::backend::Backend,
    /// Latched after a `VK_ERROR_DEVICE_LOST` rebuild so Vulkan Video decode stays off for the
    /// rest of this process (including future `--browse` launches and `--all-screens` windows).
    vulkan_decode_disabled: bool,
    present_priority: PresentPriority,
    presenter: PresenterSlot,
    scroll_routing: crate::scroll_routing::ScrollRouting,
    window: sdl3::video::Window,
    sdl_events: sdl3::EventSubsystem,
    sdl_video: sdl3::VideoSubsystem,
    sdl: sdl3::Sdl,
    opts: SessionOpts,
    control: control::Control,
    /// Browse mode: the console idles between streams.
    browse: bool,
    pad_absence: PadAbsence,
    /// The window's sides: each one's part of it, and the side the keyboard is on.
    layout: Sides,
    /// The sides a held mouse button and each finger act on.
    aim: aim::Aim,
    /// Each side and whether its stream is engaged, as the consoles last heard them.
    streams_told: Vec<(SideId, bool)>,
    /// HDR or SDR for every stream on the screen ([`stream::screen_step`]).
    screen: stream::ScreenMode,
    /// A side closed since the last [`Shell::screen_tick`]: the one moment SDR turns back.
    side_closed: bool,
}

/// Presenter slot that lets [`Shell::recover_vulkan_device_lost`] drop the dead presenter before
/// creating its replacement on the same SDL window (required by Vulkan surface ownership).
/// Always `Some` during the run loop; only `None` if a rebuild itself failed, which teardown
/// handles without panicking.
struct PresenterSlot<T = Presenter>(Option<T>);

impl<T> PresenterSlot<T> {
    fn new(p: T) -> Self {
        Self(Some(p))
    }

    fn as_ref(&self) -> Option<&T> {
        self.0.as_ref()
    }

    fn as_mut(&mut self) -> Option<&mut T> {
        self.0.as_mut()
    }

    fn rebuild(&mut self, build: impl FnOnce() -> Result<T>) -> Result<()> {
        drop(self.0.take());
        self.0 = Some(build()?);
        Ok(())
    }
}

impl PresenterSlot<Presenter> {
    fn wait_idle_if_present(&self) {
        if let Some(p) = &self.0 {
            p.wait_idle();
        }
    }
}

impl<T> std::ops::Deref for PresenterSlot<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("presenter absent outside rebuild")
    }
}

impl<T> std::ops::DerefMut for PresenterSlot<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().expect("presenter absent outside rebuild")
    }
}

/// Error from one pass of `run_inner`'s main loop, tagging whether it came directly from
/// Vulkan Video decode (`SessionEvent::DeviceLost` or secondary screen decode).
pub(super) struct StepError {
    err: anyhow::Error,
    from_vk_decode: bool,
}

impl From<anyhow::Error> for StepError {
    fn from(err: anyhow::Error) -> Self {
        Self {
            err,
            from_vk_decode: false,
        }
    }
}

impl StepError {
    pub(super) fn from_vk_decode(err: anyhow::Error) -> Self {
        Self {
            err,
            from_vk_decode: true,
        }
    }
}

#[cfg(test)]
mod presenter_slot_tests {
    use super::PresenterSlot;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Tracked {
        log: Rc<RefCell<Vec<&'static str>>>,
        tag: &'static str,
    }

    impl Drop for Tracked {
        fn drop(&mut self) {
            self.log.borrow_mut().push(self.tag);
        }
    }

    #[test]
    fn rebuild_drops_old_before_building_new_and_handles_failure_cleanly() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut slot = PresenterSlot::new(Tracked {
            log: log.clone(),
            tag: "drop-old",
        });
        slot.rebuild(|| {
            log.borrow_mut().push("build-new");
            Ok(Tracked {
                log: log.clone(),
                tag: "drop-new",
            })
        })
        .unwrap();
        assert_eq!(&*log.borrow(), &["drop-old", "build-new"]);

        let err = slot.rebuild(|| anyhow::bail!("rebuild failed"));
        assert!(err.is_err());
        assert!(slot.as_ref().is_none());
        assert!(slot.as_mut().is_none());
        assert_eq!(&*log.borrow(), &["drop-old", "build-new", "drop-new"]);
    }
}

/// One side of the window: its stream, or none while its console shows, and what the loop
/// keeps of that side's ring, mask, capture hint, armed action and mute badges.
struct Side {
    id: SideId,
    stream: Option<StreamState>,
    /// The shortcuts of this side's last launch, for the hints; the keyboard's engine over
    /// them while the keyboard types here.
    shortcuts: std::rc::Rc<pf_client_core::shortcuts::Shortcuts>,
    keys: shortcuts::Keys,
    /// The capture hint as last built: for a pad or not, over which shortcuts.
    capture_hint: Option<(
        bool,
        std::rc::Rc<pf_client_core::shortcuts::Shortcuts>,
        std::rc::Rc<str>,
    )>,
    /// End game or a dangerous host action fired once, and when: a second fire within
    /// `shortcuts::ARM` runs it.
    armed: Option<(pf_client_core::overlay_actions::SlotId, Instant)>,
    /// Last audio-mute mask drawn and when it changed: a local mute's badge is timed off it.
    audio_mute_at: Instant,
    audio_mute_seen: u8,
    /// The microphone's mute as last drawn, and when it last changed in this stream. `None`
    /// until it does: a stream that starts live says nothing, and one that starts muted (the
    /// player's saved mute) says so once its uplink runs.
    mic_muted_seen: bool,
    mic_muted_at: Option<Instant>,
    /// The pad whose shortcut opened the ring; `None` for a keyboard, touch or closed ring.
    ring_opener: Option<u8>,
    /// Ring pad ownership, edge-tracked: open masks the pads (a held trigger is released
    /// on the host) and polls them into menu events; close re-adopts them.
    ring_was_open: bool,
    /// The pad mask as last pushed, so the mask changes on an edge only.
    mask_applied: bool,
    /// A title this device's own host started plays on this side: its console holds no pad,
    /// edge-tracked.
    let_go: bool,
}

impl Side {
    /// Side `id` with `shortcuts`, from [`shortcuts::adopt`].
    fn new(
        id: SideId,
        stream: Option<StreamState>,
        (shortcuts, keys): (
            std::rc::Rc<pf_client_core::shortcuts::Shortcuts>,
            shortcuts::Keys,
        ),
    ) -> Side {
        Side {
            id,
            stream,
            shortcuts,
            keys,
            capture_hint: None,
            armed: None,
            audio_mute_at: Instant::now(),
            audio_mute_seen: 0,
            mic_muted_seen: false,
            mic_muted_at: None,
            ring_opener: None,
            ring_was_open: false,
            mask_applied: false,
            let_go: false,
        }
    }

    /// Its stream has connected: the worker forwards its pads, and its console hears none.
    fn engaged(&self) -> bool {
        self.stream
            .as_ref()
            .is_some_and(|st| st.connector.is_some())
    }

    /// The side's capture, once its stream is connected.
    fn capture_mut(&mut self) -> Option<&mut Capture> {
        self.stream.as_mut().and_then(|s| s.capture.as_mut())
    }
}

/// What a launch chose for its own stream: how the picture fills its side, the stats tier and
/// the input models. Each side's stream keeps its own, and a retry carries it over.
#[derive(Clone, Copy)]
struct Chosen {
    video_fit: VideoFit,
    stats: StatsVerbosity,
    touch_mode: TouchMode,
    mouse_mode: MouseMode,
    invert_scroll: bool,
}

/// Decoded frame plus when the source cadence says it is due on glass. Due time is
/// from the arrival process the store saw, not from whatever survived it.
struct Paced {
    frame: DecodedFrame,
    /// `session::now_ns` domain (`DecodedFrame::decoded_ns` is the same clock). `0`
    /// under the latency intent on a fixed panel, which never asks.
    due_ns: i64,
}

/// One stream session's live state. Created at start, dropped at end; browse cycles
/// several per process.
struct StreamState {
    handle: SessionHandle,
    /// Decoded frames from `handle.frames`. A send into the empty queue wakes the loop
    /// ([`stream::FrameQueue`]).
    frames: stream::FrameQueue,
    connector: Option<Arc<NativeClient>>,
    capture: Option<Capture>,
    /// What the capture and the cursor channel took from the host ([`Shell::caps_tick`]);
    /// `None` until connected.
    caps: Option<crate::live_caps::CapsSeen>,
    force_software: Arc<AtomicBool>,
    /// User canceled this connect: skip capture/attach on a late `Connected` and
    /// route its end back silently.
    canceled: bool,
    /// User asked this stream to stop (`request_quit` or `DisconnectLinger`), distinct from the
    /// session pump setting `handle.stop` itself on exit (e.g. before emitting `DeviceLost`).
    user_stopping: bool,
    /// The redial budget this stream carries: new for a plain dial, handed on from the stream
    /// it redials. A loss, or a failed redial, asks it for the next wait.
    redial: Redial,
    /// The first picture is presented: told to the overlay, and to the shell unless another
    /// side's stream showed one first.
    ready_announced: bool,
    /// The host's newest mastering metadata, until the presenter takes it.
    hdr_meta: Option<punktfunk_core::quic::HdrMeta>,
    /// The host's last [`StartStatus`](punktfunk_core::quic::StartStatus) passed on, until the
    /// first picture.
    start_said: Option<punktfunk_core::quic::StartStatus>,
    mode_line: String,
    /// The stats line's preset field ([`SessionParams::hud_preset`]); `None` shows nothing.
    preset: Option<String>,
    /// Host↔client clock offset (`None` until Connected). Loaded per present so a
    /// mid-stream re-sync keeps e2e honest after an NTP step.
    clock_offset: Option<Arc<std::sync::atomic::AtomicI64>>,
    /// Video-leg e2e in ns, published on every presented frame for the audio plane.
    video_e2e: Option<Arc<std::sync::atomic::AtomicU64>>,
    /// Keeps the overlay's battery figure current. Held from `Connected`, never read.
    _battery: Option<battery::BatteryWatch>,
    hdr: bool,
    /// OSD `HDR→SDR (raw)`: this lane showed PQ with no tone-map. Nothing sets it —
    /// every lane goes through planar CSC. Kept so a future bypass can say so.
    hdr_untonemapped: bool,
    /// This second of presents: timings, latch misses, glass steps, busy retries.
    win: PresentWindow,
    /// Last closed window, so a tier cycle re-renders at once rather than up to 1 s later.
    last_snap: Option<StatsSnapshot>,
    /// Latest decoder facts from the pump, and the integrity counters as of the last window.
    facts: DecodeFacts,
    health_seen: Option<DecodeHealth>,
    /// Newest-wins under latency, smoothing FIFO under smoothness. A smoothing store
    /// holds decoder-pool frames up to `buffer` deep on top of the depth-2 frame
    /// channel — headroom for 1..=3; deeper must revisit pool sizing.
    store: FrameStore<Paced>,
    /// Plays smoothness frames on the source's cadence, not on arrival. Inert under
    /// latency, which never folds a frame into it.
    pacer: SourcePacer,
    /// Source's nominal frame interval: the negotiated stream mode's refresh, never
    /// the panel's. A 120 fps stream on a 60 Hz panel would otherwise license twice the hold.
    source_interval_ns: i64,
    last_displayed_ns: u64,
    /// Source stamp of the frame last seen on glass, for the spacing-error ledger.
    last_shown_pts_ns: u64,
    /// The newest wavelet frame taken in: its stream's present turn and its number there.
    newest_turn: Option<(std::sync::Arc<pf_client_core::video_vk::PresentTurn>, u64)>,
    /// One-shot log latch: smoothness was requested but PyroWave collapsed the store
    /// to latency (plane-ring retirement assumes newest-wins).
    #[cfg(all(any(target_os = "linux", windows), feature = "pyrowave"))]
    pyro_latency_forced: bool,
    /// Present-failure streaks and the once-per-session demote to software.
    health: PresentHealth,
    /// What the stats overlay shows of `last_snap`. `None` while it is off.
    osd: Option<hud::Panel>,
    /// Last resize event's stamp. `Some` = pending; the tick fires once `resize_decision`'s
    /// debounce passes with no further size events (never per drag-frame — each switch
    /// rebuilds the host).
    resize_pending: Option<Instant>,
    /// When the last `Reconfigure` was sent; `resize_decision` spaces requests from it. The
    /// accept ack round-trips in milliseconds, so this also keeps at most ~one request
    /// outstanding.
    resize_sent_at: Option<Instant>,
    /// Last size and view actually requested. Each distinct ask at most once: a rejected
    /// one is not re-asked until it changes, and a host-side rollback cannot loop forever. A
    /// new compositor on the host forgets it ([`stream::ask_again`]).
    resize_requested: Option<stream::SizeAsk>,
    /// Its first picture is SDR and waits while another side still shows HDR.
    waits_sdr: bool,
    /// Its microphone was live and unmuted last pass ([`Shell::mic_tick`]).
    mic_open: bool,
    /// The size this stream asks for alone, which a split gives back once the window is whole.
    lone_size: (u32, u32),
    /// A split asked this stream for its part's size ([`stream::side_ask`]).
    split_sized: bool,
    /// A size the sides asked is on its way: until it arrives the picture shows whole
    /// ([`StreamState::fit`]).
    contain: bool,
    /// Connector mode last shown in the HUD/title — a change refreshes both.
    shown_mode: Option<Mode>,
    /// The picture size and refresh the window title names.
    titled: Option<((u32, u32), u32)>,
    /// The compositor clock held boosted while this stream's rate needs it ([`stream::hud_mode_tick`]).
    #[cfg(windows)]
    clock_boost: crate::win32::ClockBoost,
    /// Scrim + spinner. Armed by [`resize_tick`](stream::resize_tick) when it requests a
    /// switch; cleared when a decoded frame reaches the target (or on timeout).
    resize_overlay: ResizeIndicator,
    /// Last presented frame's video dimensions. Touch passthrough maps a finger into
    /// this letterboxed rect; `None` until the first frame, and touches before then drop.
    last_video: Option<(u32, u32)>,
    /// Created with the connector; inert while the host grants no channel.
    cursor_chan: Option<crate::cursor::CursorChannel>,
    /// Who draws the pointer, the host hint's settle, and the follow-warp's echo.
    cursor: crate::cursor_model::CursorModel,
    /// Welcome advert, then every mid-session `AccessUpdate` (latest wins). Default is
    /// full control, permanent — what a host that never sent access decodes to.
    access: pf_client_core::access::SessionAccess,
    /// Transient notice (an access change, a host action's answer, a confirm prompt) and when
    /// it went up — cleared after [`ACCESS_NOTICE_S`](shell::ACCESS_NOTICE_S). An access
    /// change outranks "click to capture" for a few seconds.
    session_notice: Option<(String, Instant)>,
    /// The file sends to this host that are running, by their ids.
    sends: Vec<u32>,
    /// The notice that a Deck's grips, trackpads and gyro do not reach the host is up or was.
    limited_said: bool,
    /// The last launch verdict handed to the overlay: each one is told once.
    launch_told: Option<punktfunk_core::quic::LaunchOutcome>,
    /// The ring's End game in flight: the title, and the host's answer once it lands.
    ending_game: Option<(
        String,
        std::sync::mpsc::Receiver<pf_client_core::library::GameEnd>,
    )>,
    /// A shortcut's host action in flight: the host's answer, once it lands, is the notice.
    host_notice: Option<std::sync::mpsc::Receiver<String>>,
    /// Gaming Mode touch-as-mouse: drops leaked Steam Input positions sent as deltas, and
    /// says so once.
    touch_mouse: crate::touch::SteamTouchMouse,
    /// Host's pinned fingerprint once connected — the key the pre-fetched host-actions cache uses.
    fp_hex: String,
    native_mode: (u32, u32, u32),
    /// The exact rate of `native_mode` in millihertz: the fraction its whole hertz rounds off.
    native_mhz: u32,
    /// The further screens' windows, empty unless the stream asked for screens.
    screens: screens::ScreenWindows,
    chosen: Chosen,
    /// Launch params, kept for codec-fallback re-dial. Clone is at start, so a mid-session
    /// accepted mode switch is not in here — the retry re-reads it from the connector. The
    /// view of the last mode request is written back here.
    /// The latch grid rides by `Arc` (it is the presenter's). `force_software` does not:
    /// it is a per-session demote latch, and the retry replaces it.
    params: SessionParams,
}

/// One event, waiting up to `timeout` for it.
///
/// The sdl3 crate floors a timeout to whole milliseconds and SDL's Windows wait floors what is
/// left again, so a wait under 2 ms returns early (at once on Windows) and a loop holding a
/// frame for its due time spins a core. Those waits sleep here in half-millisecond slices:
/// that is how long an arriving frame or a key can wait to be seen while one is held.
fn wait_event(pump: &mut sdl3::EventPump, timeout: Duration) -> Option<Event> {
    const SLICE: Duration = Duration::from_micros(500);
    if !timeout.is_zero() && timeout < Duration::from_millis(2) {
        std::thread::sleep(timeout.min(SLICE));
        return pump.poll_event();
    }
    pump.wait_event_timeout(timeout)
}

/// One process's loop over the window's sides. A single stream dials as soon as the presenter
/// is up, and [`Shell::finish_open`] builds the overlay and the pads while the handshake runs.
fn run_inner(opts: SessionOpts, pads: Pads, mut mode: ModeCtl) -> Result<Outcome> {
    let mut sh = Shell::open(opts, pads, matches!(mode, ModeCtl::Browse(_)))?;
    let stream = match &mut mode {
        ModeCtl::Single(build) => {
            let force_software = Arc::new(AtomicBool::new(false));
            let vulkan = sh.presenter.vulkan_decode();
            let params = build(
                &sh.gamepad,
                sh.native,
                window_display_hdr(&sh.window, vulkan.as_ref().map(|v| v.vendor_id)),
                force_software.clone(),
                vulkan,
            );
            let picture = (params.view).unwrap_or((params.mode.width, params.mode.height));
            let asked = sh.size_to_stream(picture, params.match_window);
            Some(sh.start_stream(SideId::FIRST, params, force_software, asked, true))
        }
        ModeCtl::Browse(_) => None,
    };
    // With the ring the overlay will carry; `finish_open` adopts again if it does not.
    let ring = sh.opts.overlay.is_some();
    let first = shortcuts::adopt(&sh.opts.shortcuts, &sh.gamepad, SideId::FIRST, ring);
    let mut sides = vec![Side::new(SideId::FIRST, stream, first)];

    // A closure, so an error exit (the shell's rest, device lost, a failed resize) still
    // reaches the teardown, which stops a dial already running.
    let outcome = (|| -> Result<Outcome> {
        sh.finish_open(&mut sides)?;
        // One pass's SDL events, the buffer kept across passes so a mid-batch recovery
        // delivers remaining queued events on the next iteration instead of dropping them.
        let mut queued: std::collections::VecDeque<Event> = std::collections::VecDeque::new();
        Ok('main: loop {
            let step = (|| -> std::result::Result<ControlFlow<Outcome>, StepError> {
                // Block in SDL's wait: input/window events and decoded frames (FrameWake) all
                // land in this queue. The timeout only bounds stop-flag/pump-tick latency.
                // Smoothness tightens it to the next latch-slot deadline.
                if queued.is_empty() {
                    let streams: Vec<&StreamState> =
                        sides.iter().filter_map(|s| s.stream.as_ref()).collect();
                    let timeout = match streams.is_empty() {
                        true => Duration::from_millis(15),
                        false => sh.clock.wake_timeout(&streams),
                    };
                    let first = wait_event(&mut sh.event_pump, timeout);
                    queued.extend(first);
                }
                while let Some(e) = sh.event_pump.poll_event() {
                    queued.push_back(e);
                }
                // Scroll routing reads the side the keyboard was on as the batch began.
                let batch = keyboard_at(&sides, &sh.layout);
                sh.scroll_routing.begin(
                    sides[batch]
                        .stream
                        .as_ref()
                        .and_then(|s| s.capture.as_ref()),
                    sh.overlay_holds(sides[batch].id),
                );
                while let Some(event) = queued.pop_front() {
                    if let ControlFlow::Break(outcome) = sh.on_event(&mut sides, event)? {
                        return Ok(ControlFlow::Break(outcome));
                    }
                }
                let kb = keyboard_at(&sides, &sh.layout);
                sh.send_typed_key(&mut sides[kb]);
                // Native events forward only when capture owns the entire SDL batch.
                let holds = sh.overlay_holds(sides[batch].id);
                sh.scroll_routing.finish(sides[batch].capture_mut(), holds);
                let want_mask_ui = sh.ui_wants_mask(&sides[kb]);
                sh.pump.tick();
                // One coalesced MouseMove per iteration — pure motion must reach the host
                // without waiting for a click/key to flush it.
                for side in sides.iter_mut() {
                    if let Some(cap) = side.capture_mut() {
                        cap.flush_motion();
                    }
                }
                for side in sides.iter_mut() {
                    sh.caps_tick(side);
                }
                // The window has one local pointer: the keyboard's side drives it.
                let side = &mut sides[kb];
                if let Some(st) = side.stream.as_mut() {
                    sh.cursor_tick(st, side.id, side.ring_was_open);
                }
                sh.text_input_tick(sides[kb].id);
                sh.pad_owner_tick(&mut sides, want_mask_ui);
                if sh.browse && (!sides.iter().all(Side::engaged) || sh.layout.count() > 1) {
                    sh.menu_tick(&sides, false);
                }
                sh.placement_tick(&sides);
                sh.players_tick(&sides);
                sh.map_tick(&mut sides);
                for i in 0..sides.len() {
                    if let ModeCtl::Browse(on_action) = &mut mode {
                        let others = others_stream(&sides, i);
                        let side = &mut sides[i];
                        if let ControlFlow::Break(outcome) = sh.browse_tick(side, others, on_action)
                        {
                            return Ok(ControlFlow::Break(outcome));
                        }
                    }
                    let others = others_stream(&sides, i);
                    if let ControlFlow::Break(outcome) = sh
                        .drain_session_events(&mut sides[i], others)
                        .map_err(StepError::from_vk_decode)?
                    {
                        return Ok(ControlFlow::Break(outcome));
                    }
                }

                for side in sides.iter_mut() {
                    if let Some(st) = side.stream.as_mut() {
                        sh.stream_tick(side.id, st);
                    }
                }
                sh.screen_tick(&mut sides);
                sh.clipboard_tick(&sides);
                sh.mic_tick(&mut sides);
                sh.lean_tick(&sides);
                for side in sides.iter_mut() {
                    sh.ring_tick(side);
                }
                let told = match &mode {
                    ModeCtl::Browse(_) => sh.console_tick(&mut sides),
                    _ => sh.control_tick(&mut sides),
                };
                if let ControlFlow::Break(outcome) = told {
                    return Ok(ControlFlow::Break(outcome));
                }
                sh.overlay_tick(&mut sides)?;

                let presented_video = sh.video_tick(&mut sides)?;
                let recover_decode = sh.can_recover_vulkan(&sides, true);
                let recover_present = sh.can_recover_vulkan(&sides, false);
                for side in sides.iter_mut() {
                    if let Some(st) = side.stream.as_mut() {
                        sh.screens_tick(st, recover_decode, recover_present)?;
                    }
                }

                sh.present_overlay_alone(&sides, presented_video)?;
                Ok(ControlFlow::Continue(()))
            })();
            match step {
                Ok(ControlFlow::Continue(())) => {}
                Ok(ControlFlow::Break(outcome)) => break 'main outcome,
                Err(StepError {
                    err,
                    from_vk_decode,
                }) if pace::device_lost(&err) => {
                    match sh.vulkan_device_lost_action(&sides, from_vk_decode) {
                        restart::VulkanDeviceLostAction::Recover => {
                            sh.recover_vulkan_device_lost(&mut sides, &err)?;
                        }
                        restart::VulkanDeviceLostAction::CleanExit => {
                            break 'main Outcome::Ended(None);
                        }
                        restart::VulkanDeviceLostAction::Propagate => return Err(err),
                    }
                }
                Err(StepError { err, .. }) => return Err(err),
            }
        })
    })();

    // Every loop exit, errors included, converges here, so gamepad teardown belongs here,
    // not on the individual breaks. `shutdown` closes every slot itself (flush,
    // GamepadRemove, rumble stop); `GamepadService::detach` only queues a close that waits
    // for the next pump tick.
    sh.pump.shutdown();
    // Join the pumps before the device-wide idle: their decode submissions would race
    // vkDeviceWaitIdle otherwise.
    for side in sides.iter_mut() {
        if let Some(st) = side.stream.take() {
            if let Some(p) = sh.presenter.as_mut() {
                st.shutdown(p, side.id);
            }
        }
    }
    // Overlay resources live on the presenter's device: quiesce the queue first, drop
    // the overlay, then the presenter tears down.
    sh.presenter.wait_idle_if_present();
    drop(sh.overlay.take());
    outcome
}

/// Where `side` is in `sides`; `None` for a side the window closed.
fn at(sides: &[Side], side: SideId) -> Option<usize> {
    sides.iter().position(|s| s.id == side)
}

/// Where the keyboard's side is in `sides`. The layout and `sides` open and close a side
/// together, and a closed side's keyboard moves to the side that takes its room.
fn keyboard_at(sides: &[Side], layout: &Sides) -> usize {
    at(sides, layout.keyboard()).expect("the keyboard's side is open")
}

/// A side other than `sides[i]` has a stream.
fn others_stream(sides: &[Side], i: usize) -> bool {
    (sides.iter().enumerate()).any(|(j, s)| j != i && s.stream.is_some())
}

impl Shell {
    /// Opens a side for `who`, cut from the side `who` is on, with its console in front. The
    /// first split keeps every controller in use on the side it plays on. The pad worker hears
    /// the new sides first, so its menu mode names a side it holds; every console hears them
    /// once the new one is built. `None` once the window offers no more sides.
    fn open_side(&mut self, sides: &mut Vec<Side>, who: Who) -> Option<SideId> {
        if self.layout.count() == 1 {
            self.place_in_use();
        }
        let id = self.layout.open(who)?;
        self.gamepad.set_sides(&self.layout);
        if self.browse {
            self.gamepad.set_menu_mode(id, true);
        }
        let ring = self.overlay.is_some();
        let set = shortcuts::adopt(&self.opts.shortcuts, &self.gamepad, id, ring);
        sides.push(Side::new(id, None, set));
        if let Some(o) = self.overlay.as_mut() {
            o.open_side(id);
        }
        self.sides_changed();
        map::ask_sizes(sides);
        Some(id)
    }

    /// Closes `side`: its pads let go of its stream, which quits and stops, then its picture
    /// and its console go, and every other console hears the sides. The side that takes its
    /// room takes the keyboard if it was there, and the ring's Keyboard slot goes off if this
    /// side turned it on. The last side stays open.
    fn close_side(&mut self, sides: &mut Vec<Side>, side: SideId) {
        let Some(i) = sides.iter().position(|s| s.id == side) else {
            return;
        };
        if self.layout.close(side).is_none() {
            return;
        }
        self.gamepad.set_sides(&self.layout);
        if let Some(mut st) = sides.remove(i).stream {
            self.gamepad.detach(side);
            let held = st.capture.as_ref().is_some_and(|cap| cap.captured());
            st.request_quit();
            if held {
                self.capture_off();
            }
            st.shutdown(&mut self.presenter, side);
        }
        self.presenter.close_side(side);
        if let Some(o) = self.overlay.as_mut() {
            o.close_side(side);
        }
        self.aim.forget(side);
        self.ring_keyboard = events::ring_keyboard_ended(self.ring_keyboard, side);
        self.side_closed = true;
        self.sides_changed();
        map::ask_sizes(sides);
    }
}

/// An `SDL_DisplayMode` as the panel's real pixels — the `0 = native` stream mode.
///
/// SDL3 reports a display mode in screen coordinates and hands the ratio separately as
/// `pixel_density`. On X11 and Windows that ratio is 1.0, so this is a no-op. Under
/// Wayland fractional scaling, taking `m.w`/`m.h` raw negotiates the point size and
/// streams a blurry image. The density is the exact `pixels / points` ratio, so the
/// multiplication recovers the panel size to the pixel.
fn native_mode(w: i32, h: i32, pixel_density: f32, refresh_rate: f32) -> Mode {
    // A non-finite or non-positive density is SDL telling us nothing useful; 1×
    // preserves the reported size instead of collapsing the mode to zero.
    let density = if pixel_density.is_finite() && pixel_density > 0.0 {
        pixel_density
    } else {
        1.0
    };
    let px = |v: i32| (v.max(0) as f32 * density).round().max(0.0) as u32;
    // To the millihertz: a 59.94 Hz panel is not a 60 Hz one.
    let mhz = (refresh_rate * 1000.0).round().max(0.0) as u32;
    Mode::exact(px(w), px(h), mhz)
}

/// The HDR volume of the display the window is on now, read per launch, so a console
/// moved to a TV asks for the TV's HDR. `None` for an SDR display, and off Windows.
///
/// A fullscreen window's own SDR swapchain can hold the display in SDR. The user's HDR
/// switch then counts too on Intel (`vendor_id` 0x8086, the Vulkan presenter's card), where
/// an HDR10 swapchain reaches the screen as HDR while the driver holds the display. The log
/// says who holds the display.
fn window_display_hdr(window: &sdl3::video::Window, vendor_id: Option<u32>) -> Option<HdrMeta> {
    #[cfg(windows)]
    crate::win32::note_exclusive_ownership();
    #[cfg(windows)]
    return pf_client_core::video_d3d11::display_hdr_volume(
        crate::win32::window_monitor(window),
        vendor_id == Some(0x8086) && crate::win32::hdr_switched_on(window),
    );
    #[cfg(not(windows))]
    {
        let _ = (window, vendor_id);
        None
    }
}

/// The size in millimetres of the panel the window is on, from its EDID. `None` when the panel
/// states none, or no single connector is the window's.
fn window_panel_mm(window: &sdl3::video::Window) -> Option<(u32, u32)> {
    #[cfg(windows)]
    return crate::display_size::edid_size_mm(&crate::win32::window_edid(window)?);
    #[cfg(target_os = "linux")]
    {
        let display = window.get_display().and_then(|d| d.get_name()).ok()?;
        crate::display_size::panel_mm(&display, &crate::display_size::connected_edids())
    }
}

/// The size in millimetres of display `display`'s panel, from its EDID. `None` when the panel
/// states none, or no single connector is the display's.
fn display_panel_mm(display: &sdl3::video::Display) -> Option<(u32, u32)> {
    #[cfg(windows)]
    return crate::display_size::edid_size_mm(&crate::win32::display_edid(display)?);
    #[cfg(target_os = "linux")]
    {
        let name = display.get_name().ok()?;
        crate::display_size::panel_mm(&name, &crate::display_size::connected_edids())
    }
}

/// Inside a gamescope session? Off Linux, no.
fn in_gamescope() -> bool {
    pf_client_core::gamescope::under_gamescope()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A side the window closed is nowhere in the list: no lookup lands on another side.
    #[test]
    fn a_closed_side_is_not_found() {
        let mut layout = Sides::new(2);
        let first = layout.keyboard();
        let second = layout.open(Who::Keyboard).expect("room for a second side");
        let none = || (std::rc::Rc::default(), shortcuts::Keys::new(Vec::new()));
        let sides = [
            Side::new(first, None, none()),
            Side::new(second, None, none()),
        ];
        assert_eq!(at(&sides, second), Some(1));
        layout.close(second);
        assert_eq!(at(&sides[..1], second), None);
        assert_eq!(
            keyboard_at(&sides[..1], &layout),
            0,
            "the keyboard moved to the first"
        );
    }

    /// KDE fractional scaling advertises points; "Native" must recover the panel pixels.
    #[test]
    fn native_is_the_panels_pixels_under_fractional_wayland_scaling() {
        let density = 2560.0 / 1707.0;
        let m = native_mode(1707, 1067, density, 165.0);
        assert_eq!((m.width, m.height, m.refresh_hz), (2560, 1600, 165));
        // Survives the even-floor `validate_dimensions` forces (1707×1067 lost its odd
        // pixel and became 1706×1066).
        assert_eq!(
            punktfunk_core::render_scale::apply(m.width, m.height, 1.0, 8192),
            (2560, 1600)
        );
        assert_eq!(
            punktfunk_core::render_scale::apply(1707, 1067, 1.0, 8192),
            (1706, 1066),
            "the pre-fix mode, kept here so the regression is legible"
        );
    }

    /// The display's rate is read to the millihertz, so Native asks for 59.94 Hz and not 60.
    #[test]
    fn native_keeps_the_fraction_of_the_displays_rate() {
        let m = native_mode(1920, 1080, 1.0, 59.94);
        assert_eq!((m.refresh_hz, m.millihz()), (60, 59_940));
        let ntsc = native_mode(3840, 2160, 1.0, 60_000.0 / 1001.0);
        assert_eq!(ntsc.millihz(), 59_940);
        assert_eq!(native_mode(1920, 1080, 1.0, 59.8).millihz(), 59_800);
        let whole = native_mode(1920, 1080, 1.0, 120.0);
        assert_eq!((whole.refresh_hz, whole.refresh_mhz), (120, 0));
        assert_eq!(native_mode(1920, 1080, 1.0, f32::NAN).refresh_hz, 0);
    }

    #[test]
    fn native_is_unchanged_where_the_density_is_one() {
        // X11, Windows, and Wayland at 100 % all report 1.0 — density 1.0 is a no-op.
        let m = native_mode(2560, 1600, 1.0, 165.0);
        assert_eq!((m.width, m.height, m.refresh_hz), (2560, 1600, 165));
        // Integer scaling (a 200 % 4K panel reported as 1920×1080 points) doubles cleanly.
        let m = native_mode(1920, 1080, 2.0, 60.0);
        assert_eq!((m.width, m.height), (3840, 2160));
    }

    #[test]
    fn a_nonsense_density_falls_back_to_one_rather_than_zeroing_the_mode() {
        // SDL normalizes an unset density to 1.0, but this must not be the one place a
        // driver quirk can hand the host a 0×0 mode request.
        for bogus in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let m = native_mode(2560, 1600, bogus, 60.0);
            assert_eq!((m.width, m.height), (2560, 1600), "density {bogus}");
        }
        // A negative mode size is clamped, not wrapped into a huge u32.
        let m = native_mode(-1, -1, 1.5, 60.0);
        assert_eq!((m.width, m.height), (0, 0));
    }
}
