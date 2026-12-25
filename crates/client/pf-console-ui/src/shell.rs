//! Console shell: the screen stack, shared chrome, and modal overlays.
//!
//! Screens draw content. This module owns push/pop, the pinned title, controller
//! chip, hint bar, toasts, and the connect, wake and speed takeovers.
//!
//! A transition is one sprung 0→1 scalar; both layers composite through
//! `save_layer_alpha` so a screen fades as a unit. The backdrop crossfades when
//! the layers disagree (aurora ↔ form). Paint recipes live in `render.rs`.

use crate::anim::{springs, Spring};
use crate::glyphs::GlyphStyle;
use crate::library::LibraryShared;
use crate::model::{
    ConsoleBus, ConsoleCmd, ConsoleShared, HostRow, PairPhase, PairStatus, SpeedPhase, SpeedStatus,
    WakeStatus,
};
use crate::platform::Platform;
#[cfg(test)]
use crate::pointer::DRAG_TICK_DP;
use crate::pointer::{Pointer, PointerKind, Touch};
use crate::screens::home::HomeScreen;
use crate::screens::players::PadAction;
use crate::screens::{Bg, ConnectIntent, Ctx, Device, Nav, Outbox, Screen};
use crate::store::SettingsStore;
use anyhow::Result;
use pf_client_core::console::OverlayAction;
use pf_client_core::haptics::{Feel, Hands};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse, PadInfo};
use pf_client_core::start;
use pf_client_core::trust;
use skia_safe::{Canvas, Color4f, Image, Rect};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

mod backdrop;
mod connect;
mod overlays;
mod render;

use backdrop::Backdrop;
use connect::{Connect, Launching};

/// Reduced-motion nav: 0.22 s, critically damped. `render.rs` draws it as a
/// crossfade (no slide, no scale). Instant swap would drop the only spatial cue.
const REDUCED_NAV: crate::anim::SpringSpec = crate::anim::SpringSpec {
    response: 0.22,
    damping: 1.0,
};
/// Push/pop slide, design units. Named so a test can pin it; a paint-site
/// literal cannot.
const NAV_SLIDE_DP: f64 = 36.0;
/// Incoming start scale on a push. Just under 1 so the arrival is felt.
const NAV_ENTER_SCALE: f64 = 0.985;
/// Outgoing/revealed scale. Deeper than enter: the screen being left reads further away.
const NAV_EXIT_SCALE: f64 = 0.96;
/// Revealed-screen alpha at the start of a pop. Not 0: it was already behind the leaving screen.
const NAV_REVEAL_ALPHA: f64 = 0.4;
/// Spring position at which non-Back input is accepted. Position, not elapsed time:
/// the question is whether the screen under the cursor is the one being aimed at.
const NAV_INPUT_OPENS: f64 = 0.85;
/// Chrome bands, design units: pinned title above, hints below.
pub(crate) const TOP_BAND: f64 = 88.0;
const BOTTOM_BAND: f64 = 86.0;
/// The hint bar's bottom over the window's foot, design units.
const HINT_FOOT: f64 = 18.0;
/// A tab switch slides the new root this share of the width.
pub(crate) const TAB_SLIDE: f64 = 0.25;
/// Seconds OK stays down on a remote before it opens the focused card's menu instead.
/// UIKit's default long press (`minimumPressDuration`), so a hold here lasts as long as one
/// anywhere on the TV.
const HOLD_S: f64 = 0.5;

/// A step this close behind the last one is a held direction's repeat, in seconds: one
/// repeat interval and a little slack.
const REPEAT_S: f64 = 0.2;
/// A repeat's share of a first step's strength, so a held direction reads as a ratchet.
const REPEAT_GAIN: f32 = 0.6;
/// Cues kept for a host that has not drained them yet.
const FEELS_KEPT: usize = 8;

/// Top-level tabs, in strip order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tab {
    Hosts,
    Games,
    Players,
    Settings,
}

pub(crate) const TABS: [Tab; 4] = [Tab::Hosts, Tab::Games, Tab::Players, Tab::Settings];

impl Tab {
    /// The id `console-vectors.json` pins; also the pill's element id.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Tab::Hosts => "hosts",
            Tab::Games => "games",
            Tab::Players => "players",
            Tab::Settings => "settings",
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Tab::Hosts => pf_l10n::client::hosts_tab(),
            Tab::Games => pf_l10n::console::console_tab_games(),
            // Labelled Controllers: the tab lists the connected pads.
            Tab::Players => pf_l10n::console::console_tab_controllers(),
            Tab::Settings => pf_l10n::client::hosts_tab_settings(),
        }
    }

    /// What a screen reader speaks for the focused tab.
    fn announcement(self) -> &'static str {
        match self {
            Tab::Hosts => pf_l10n::console::console_tab_hosts_a11y(),
            Tab::Games => pf_l10n::console::console_tab_games_a11y(),
            Tab::Players => pf_l10n::console::console_tab_controllers_a11y(),
            Tab::Settings => pf_l10n::console::console_tab_settings_a11y(),
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    /// The tab a root screen belongs to.
    fn of(root: &Screen) -> Tab {
        match root {
            Screen::Library(_) => Tab::Games,
            Screen::Players(_) => Tab::Players,
            Screen::Settings(_) => Tab::Settings,
            _ => Tab::Hosts,
        }
    }
}

/// Paint recipe for a transition. Distinct from spring direction: a reversed
/// push still paints as a push.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NavKind {
    Push,
    Pop,
}

/// One transition as a sprung scalar, not a timer.
///
/// Back mid-push retargets this spring 1.0 → 0.0 with the current velocity.
/// A tween is elapsed time; reversing it is a snap or a second animation.
enum Motion {
    None,
    Nav {
        spring: Spring,
        /// 1.0 = completing, 0.0 = undoing. Only a push is retargeted to 0.0
        /// (see [`Shell::nav_back`]).
        target: f64,
        kind: NavKind,
        /// Screen no longer on the stack, still needed to paint. A pop always
        /// carries one. A REPLACE does too: `n - 2` would be the replaced
        /// screen's parent. A plain push does not — the parent stays at `n - 2`.
        leaving: Option<Box<Screen>>,
    },
    /// A tab switch: the new root slides in a quarter width over the parked one.
    Tab {
        spring: Spring,
        from: Tab,
    },
}

/// Toast severity: mark plus hairline. Error is the one kind that must not
/// take its colour from the palette.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToastKind {
    Info,
    Success,
    /// Failure. Colour is fixed: a pale field's accent can be mint or orange.
    Error,
}

/// Mark ahead of toast text. Geometric on purpose: glyph art is Skia paths
/// that must read from 0.75× to 3× `k`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ToastMark {
    Dot,
    Check,
    Bang,
}

impl ToastKind {
    pub(crate) fn look(self, ui: &crate::theme::Frame) -> (Color4f, ToastMark) {
        match self {
            ToastKind::Info => (ui.ink(crate::theme::Tone::THIRD), ToastMark::Dot),
            ToastKind::Success => (ui.accent(crate::theme::ACCENT), ToastMark::Check),
            // Fixed RGB: the `emerald` accent is green, `copper` is orange — either
            // would paint a failure in the "this is fine" colour.
            ToastKind::Error => (crate::theme::FAILURE_RED, ToastMark::Bang),
        }
    }
}

struct Toast {
    text: String,
    at: f64,
    kind: ToastKind,
    /// A player's number leads it in place of the kind's mark.
    tag: Option<u8>,
    /// Slide-in 0 → 1 on `springs::MODAL`.
    seat: Spring,
}

/// Seconds between `/status` reads while the shelf polls. Often enough that a download's
/// percentage moves, rare enough that a long download is not a stream of requests.
const STATUS_POLL: f64 = 2.0;

/// Seconds after a console starts Change order in which the ask the pad list reports is its
/// own. The pad worker answers a start within a frame or two.
const OWN_ORDER: f64 = 1.0;

/// Seconds between the renewals of the controller search. The adapter ends a search 5 s after
/// its last renewal, so a console that stops renewing stops the search.
const SCAN_BEAT: f64 = 2.0;

/// Seconds after a stream ends that the shelf keeps reading `/status`. The host may still
/// be closing the game when the stream ends, and its first answer still lists it.
const AFTER_STREAM: f64 = 30.0;

/// Host-supplied construction options.
pub struct ConsoleOptions {
    /// This device, as the host describes it.
    pub device: Device,
    /// Settings and preset catalog. `None` uses the desktop file store
    /// (`pf_client_core::trust`); every other host must supply one.
    pub store: Option<Arc<dyn SettingsStore>>,
    /// Skia GPU resource-cache budget, bytes. Desktop default is
    /// [`DEFAULT_GPU_CACHE_BYTES`]; a memory-tight box may go down to
    /// [`MIN_GPU_CACHE_BYTES`] and should not go below it.
    pub gpu_cache_bytes: usize,
    /// The host answers [`ConsoleCmd::FetchProfiles`], so a connect checks the box's profiles
    /// first. False connects with the card's remembered pick, unchecked, and offers no pick.
    pub profiles: bool,
    /// The host dials each `Launch` with [`ConsoleShared::take_unlock`] and reports a
    /// `ProfileLocked` close before its failure, so the console asks for a locked profile's
    /// password. False dials a locked profile as it stands.
    pub prompts_unlock: bool,
    /// The OS's preferred languages, BCP-47, most preferred first. A non-empty list sets the
    /// process's language ([`pf_l10n::set_languages`]) when the console is built; empty leaves it.
    pub languages: Vec<String>,
}

/// A built-in screen in landscape pixels, whole and clear of its cutout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceScreen {
    pub full: (u32, u32),
    pub safe: (u32, u32),
}

impl ConsoleOptions {
    pub fn desktop(device_name: String, system_keyboard: bool) -> ConsoleOptions {
        ConsoleOptions {
            device: Device {
                platform: Platform::Desktop,
                name: device_name,
                system_keyboard,
                // The desktop probe reads the session's Vulkan device, which the console does
                // not own yet. A GPU that runs this shell is a Vulkan 1.3 one, so it is yes.
                pyrowave_ok: true,
                // AV1 is not that safe an assumption, so the overlay corrects this from the
                // presenter's device (`SkiaOverlay::init`) before the first frame.
                av1_ok: true,
                hides: true,
                ..Device::default()
            },
            store: None,
            gpu_cache_bytes: DEFAULT_GPU_CACHE_BYTES,
            profiles: true,
            prompts_unlock: true,
            languages: Vec::new(),
        }
    }
}

/// Skia GPU resource-cache ceiling (not an allocation), bytes.
///
/// 160 MB, above a 1440p screenful (~107 MB of covers plus ~25 MB of render targets): a
/// budget under that set evicts covers the next frame draws again, and the render thread
/// re-decodes them. A TV box passes its own through [`ConsoleOptions::gpu_cache_bytes`].
pub const DEFAULT_GPU_CACHE_BYTES: usize = 160 << 20;

/// The floor a host should keep [`ConsoleOptions::gpu_cache_bytes`] above, bytes. Nothing
/// clamps to it; the bridge's `CreateOptions` only floors at 16 MB.
///
/// A screenful of covers plus the render targets is ~74 MB at `k` 1.35, the
/// scale a 1080p surface gives. Under that the cache evicts covers it is about
/// to draw again and the next frame re-decodes them on the render thread, which
/// on a television costs more than the frame. 96 MB leaves that ~30% of room.
/// It is a ceiling, not an allocation.
pub const MIN_GPU_CACHE_BYTES: usize = 96 << 20;

/// The desktop overlay's budget for consoles drawn at `ks`, one `k` each. One console gets
/// `base` through 1080p (`k` 1.35), then more with the surface's area, as covers and
/// offscreens grow, to 4× at 4K (`k` 2.7); a taller surface gets no more. Consoles that share
/// the window add their budgets: each keeps its own screen of covers.
#[cfg(any(
    test,
    all(any(target_os = "linux", windows), feature = "vulkan-overlay")
))]
pub(crate) fn gpu_cache_budget(base: usize, ks: impl IntoIterator<Item = f64>) -> usize {
    let grow = |k: f64| (k / 1.35).powi(2).clamp(1.0, 4.0);
    ks.into_iter()
        .map(|k| (base as f64 * grow(k)) as usize)
        .sum()
}

/// The full-screen card that owns input: the connect's phase, else the wake card, else the
/// speed test. A woken host goes on to connect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Takeover {
    Launching,
    /// A title plays on this device: nothing to press until the card is up.
    PlayingHere,
    Asking,
    SeatWait,
    Connecting,
    Wake,
    Speed,
}

pub(crate) struct Shell {
    /// `stack[0]` is [`Self::tab`]'s root.
    stack: Vec<Screen>,
    tab: Tab,
    /// The other tabs' roots, kept while another tab is up. Indexed by [`Tab::index`].
    parked: [Option<Screen>; TABS.len()],
    /// The host key the Games root was built for.
    games_key: Option<String>,
    /// Focus is on the tab strip, not the screen.
    strip_focus: bool,
    /// The shell moved focus to the strip because the root had nothing to focus. It goes
    /// back once the root has something, unless the strip is used meanwhile.
    strip_parked: bool,
    /// Focus targets the root placed when last painted; `None` until it paints.
    root_targets: Option<usize>,
    /// The strip's pills and focus plate.
    strip: crate::el::Tree,
    /// OK down on a remote: when, and whether the hold already fired.
    ok_down: Option<(f64, bool)>,
    motion: Motion,
    console: ConsoleShared,
    library: LibraryShared,
    /// When [`Shell::tick_status`] last asked the host.
    status_polled: f64,
    /// Until when [`Shell::tick_status`] polls after a stream ended.
    status_until: f64,
    bus: ConsoleBus,
    actions: VecDeque<OverlayAction>,
    settings: trust::Settings,
    store: Arc<dyn SettingsStore>,
    /// What this console last saw of `store`: another console's save reloads `settings`.
    settings_seen: crate::store::Seen,
    /// This device. The overlay corrects `av1_ok` and `native_mode` in place.
    pub(crate) device: crate::screens::Device,
    hosts: Vec<HostRow>,
    hosts_gen: u64,
    /// The host was last told the input test is on.
    pad_testing: bool,
    /// Change order's screen was last seen on top: its leaving tells the pad worker.
    ordering: bool,
    /// The last pad list said Change order runs.
    order_asks: bool,
    /// When this console last started Change order itself, on the shell's clock.
    order_own: Option<f64>,
    /// When the host was last told to keep searching for controllers, while the Add card
    /// wants it.
    scan_beat: Option<f64>,
    /// The `host_sort` / `host_grouping` values `hosts` was last arranged by.
    hosts_order: (Option<serde_json::Value>, Option<serde_json::Value>),
    pub(crate) in_stream: bool,
    /// A Wi-Fi scan stalled the stream that runs or just ended; `session_over` asks on it.
    pub(crate) scan_stalled: bool,
    /// The embedder reports each stream's first picture ([`Self::first_picture`]), so the
    /// connect card stays up until it. Otherwise the card goes when the host answers.
    pub(crate) pictures: bool,
    /// What the host waits on before the first picture, as the connect card says it.
    pub(super) start: Option<String>,
    /// Where the connect is, from the press to the stream. Input waits while it raises a
    /// takeover.
    connect: Connect,
    /// The next dial is the one retry after an unknown-profile refusal.
    retry: bool,
    /// [`ConsoleOptions::prompts_unlock`].
    prompts_unlock: bool,
    /// The last dial, which its end is read against.
    dialed: Option<connect::Dialed>,
    /// What each paired host listed of its profiles this run, and this run's picks.
    profiles: crate::screens::profiles::ProfileBook,
    /// Host title of the last connect. [`Self::session_reconnecting`] has no
    /// `Launch` of its own, so nothing else can name the host.
    last_connect_title: Option<String>,
    /// How far a takeover's field was up in the last frame drawn, 0 with none. The next
    /// phase of a connect starts from it.
    field_up: f64,
    /// The wake card, as the shared slot holds it. [`Self::send_cmd`] raises the slot with
    /// the `Wake`, so input is gated in the same press.
    wake: Option<WakeStatus>,
    /// The connect that waits for the wake card's host ([`Self::connect_awake`]). `None` for a
    /// wake sent by its row alone, whose connect is the host's own.
    waking: Option<ConnectIntent>,
    /// The speed-test takeover, as the shared slot holds it. [`Self::send_cmd`] seeds the slot,
    /// so the service thread only ever advances the phase and `sync` can mirror the slot
    /// verbatim — including the `None` a dismiss writes.
    speed: Option<SpeedStatus>,
    /// The speed chart as drawn, chasing `speed` every frame.
    speed_view: overlays::SpeedView,
    toast: Option<Toast>,
    /// Notices about controllers that wait for the toast in front to go: text and number.
    pad_toasts: VecDeque<(String, u8)>,
    /// Fingerprint of a first pairing whose shelf has not opened yet. See
    /// [`Self::open_first_paired_library`].
    first_pair: Option<String>,
    /// The field behind every screen and takeover.
    backdrop: Backdrop,
    glyphs: GlyphStyle,
    /// Last input device (pad or keys), noted at [`Shell::note_input_source`]
    /// and [`Shell::key`]. `None` until anything drives: then the connected
    /// pad, or the platform's key device.
    input_source: Option<crate::console::InputSource>,
    /// Where a cue plays: what last acted, if it has an actuator in the player's hands. `None`
    /// for keys, a remote and a mouse.
    hands: Option<Hands>,
    /// When the last step cue played, in [`Self::t`] seconds.
    stepped: f64,
    /// Cues no input call returned: a finger's, and results that arrive later.
    feels: VecDeque<Feel>,
    chip: Option<String>,
    /// The chip as last drawn, safe-area px. A click or a touch on it asks for the map.
    chip_rect: Option<Rect>,
    /// The sides, once the host splits the screen ([`Self::set_sides`]): the hint tray offers
    /// the map and the board groups by side. `None` is a host with no sides.
    split: Option<crate::screens::map::Split>,
    /// The map, open over this console for the person who asked.
    map: Option<crate::screens::map::Map>,
    /// What the map asked for, oldest first, for the run loop ([`Self::take_map_action`]).
    map_actions: VecDeque<crate::screens::map::MapAction>,
    /// A click or a touch asked for the map, for the run loop ([`Self::map_asked`]).
    map_asked: bool,
    pads: Vec<PadInfo>,
    /// The notices the controller list gives.
    pad_watch: crate::screens::players::Watch,
    /// Settled top screen's hint-bar hit boxes, from [`Shell::render`].
    /// For a pointer, which has no face buttons, this *is* the button bar.
    hint_rects: Vec<(crate::glyphs::HintKey, Rect)>,
    /// (left, top) inset of the last layout. Pointer coords arrive in surface
    /// pixels; hit boxes were published in this space.
    last_insets: (f32, f32),
    /// Full surface of the last layout, insets included. A backdrop paints here,
    /// not in the safe rect, or it seams at the cutout edge.
    last_full: (f32, f32),
    /// Design-unit scale of the last frame. Touch slop, drag ticks and the overlay's cache
    /// budget grow with it.
    pub(crate) last_k: f64,
    /// Finger state. The stream overlay resets it while the ring owns the pointer.
    pub(crate) touch: Touch,
    /// A finger's drag is under way and has not played an end yet ([`Self::cue_end`]).
    pull: bool,
    pub(crate) gpu_cache_bytes: usize,
    t0: Instant,
    last_frame: Option<Instant>,
    /// Last menu, pointer, key or text input — the idle clock ([`crate::console::IDLE_AFTER`]).
    last_input: Instant,
    /// An input method's text in progress for the open field ([`Self::preedit`]). Non-empty,
    /// the input method owns the keys.
    preedit: String,
    /// The last frame's ink, motion and inset: what the next frame follows on from, what
    /// input between frames reads, and what a host's chrome over a stream draws in.
    pub(crate) ui: crate::theme::Frame,
    /// Test-only `(t, step)`: clock reads `t` and each frame adds `step`.
    /// The aurora phase *is* the clock; wall time never agrees across dumps.
    #[cfg(test)]
    pub(crate) fake_clock: Option<(f64, f64)>,
}

impl Shell {
    pub(crate) fn new(
        console: ConsoleShared,
        library: LibraryShared,
        bus: ConsoleBus,
        opts: ConsoleOptions,
        stack: Vec<Screen>,
    ) -> Result<Shell> {
        anyhow::ensure!(!stack.is_empty(), "the console needs a root screen");
        let store: Arc<dyn SettingsStore> = match opts.store {
            Some(store) => store,
            None => {
                #[cfg(any(target_os = "linux", windows))]
                {
                    Arc::new(crate::store::FileSettingsStore::new())
                }
                #[cfg(not(any(target_os = "linux", windows)))]
                {
                    anyhow::bail!("the console needs a settings store on this platform")
                }
            }
        };
        let mut settings_seen = crate::store::Seen::default();
        let settings = (store.load_if_changed(&mut settings_seen)).unwrap_or_else(|| store.load());
        let backdrop = Backdrop::new(
            &settings.ui_palette,
            match stack.last().expect("non-empty").background() {
                Bg::Aurora => 0.0,
                Bg::Form => 1.0,
            },
        )?;
        Ok(Shell {
            tab: Tab::of(&stack[0]),
            stack,
            parked: [None, None, None, None],
            games_key: None,
            strip_focus: false,
            strip_parked: false,
            root_targets: None,
            strip: crate::el::Tree::new(),
            ok_down: None,
            motion: Motion::None,
            console,
            library,
            status_polled: f64::NEG_INFINITY,
            status_until: f64::NEG_INFINITY,
            bus,
            actions: VecDeque::new(),
            settings,
            store,
            settings_seen,
            device: opts.device,
            hosts: Vec::new(),
            hosts_gen: u64::MAX,
            hosts_order: (None, None),
            pad_testing: false,
            ordering: false,
            order_asks: false,
            order_own: None,
            scan_beat: None,
            in_stream: false,
            scan_stalled: false,
            pictures: false,
            start: None,
            connect: Connect::Idle,
            retry: false,
            prompts_unlock: opts.prompts_unlock,
            dialed: None,
            profiles: crate::screens::profiles::ProfileBook::new(opts.profiles),
            last_connect_title: None,
            field_up: 0.0,
            wake: None,
            waking: None,
            speed: None,
            speed_view: overlays::SpeedView::default(),
            toast: None,
            pad_toasts: VecDeque::new(),
            first_pair: None,
            backdrop,
            glyphs: GlyphStyle::Keyboard,
            input_source: None,
            hands: None,
            stepped: f64::NEG_INFINITY,
            feels: VecDeque::new(),
            chip: None,
            chip_rect: None,
            split: None,
            map: None,
            map_actions: VecDeque::new(),
            map_asked: false,
            pads: Vec::new(),
            pad_watch: Default::default(),
            hint_rects: Vec::new(),
            last_insets: (0.0, 0.0),
            last_full: (0.0, 0.0),
            last_k: 1.0,
            touch: Touch::default(),
            pull: false,
            gpu_cache_bytes: opts.gpu_cache_bytes,
            t0: Instant::now(),
            last_frame: None,
            last_input: Instant::now(),
            preedit: String::new(),
            ui: crate::theme::Frame::default(),
            #[cfg(test)]
            fake_clock: None,
        })
    }

    /// The screen on top of the stack.
    pub(crate) fn top(&self) -> Option<&Screen> {
        self.stack.last()
    }

    /// Push a screen the host asked for ([`crate::console::Console::prompt`]).
    pub(crate) fn push_screen(&mut self, screen: Screen) {
        self.apply_nav(Nav::Push(Box::new(screen)));
    }

    /// Replace the stack (deep link, return-to-shelf). Cut, no transition:
    /// this is re-entry, not navigation the user watched.
    pub(crate) fn replace_stack(&mut self, stack: Vec<Screen>) {
        if stack.is_empty() {
            return;
        }
        let tab = Tab::of(&stack[0]);
        if tab != self.tab {
            self.parked[self.tab.index()] = self.stack.drain(..).next();
        }
        self.parked[tab.index()] = None;
        self.tab = tab;
        self.strip_focus = false;
        self.root_targets = None;
        self.stack = stack;
        self.motion = Motion::None;
        self.backdrop.bg_mix = match self.stack.last().expect("non-empty").background() {
            Bg::Aurora => 0.0,
            Bg::Form => 1.0,
        };
    }

    /// Host pointer events through the shared touch model ([`Touch`]): a finger acts
    /// on its lift or scrolls, a mouse acts on press.
    pub(crate) fn pointer_input(&mut self, input: pf_client_core::console::PointerInput) -> bool {
        use pf_client_core::console::PointerInput;
        self.last_input = Instant::now();
        match input {
            PointerInput::Down { touch, .. } => {
                self.hands = touch.then_some(Hands::Body);
                self.pull = false;
            }
            PointerInput::Wheel { .. } => self.hands = None,
            _ => {}
        }
        let now = self.t();
        let mut touch = std::mem::take(&mut self.touch);
        let consumed = touch.feed(input, self.last_k, now, |p| self.pointer(p));
        self.touch = touch;
        consumed
    }

    /// Once a frame: a finger held still becomes a long press.
    pub(crate) fn tick_touch(&mut self) {
        let now = self.t();
        let mut touch = std::mem::take(&mut self.touch);
        touch.tick(now, |p| self.pointer(p));
        self.touch = touch;
    }

    /// A session's phase. `Streaming` is the host's answer; the stream then plays until its
    /// end, which nudges the binary. `Connecting` needs nothing: the shell showed the takeover
    /// when it raised Launch.
    pub(crate) fn session_phase(&mut self, phase: pf_client_core::console::SessionPhase) {
        use pf_client_core::console::SessionPhase;
        match phase {
            SessionPhase::Streaming | SessionPhase::Reconnecting(_) => {
                self.console.set_streaming(true)
            }
            SessionPhase::Ended(_) => {
                self.console.set_streaming(false);
                self.bus.nudge();
                self.start = None;
            }
            SessionPhase::Connecting
            | SessionPhase::AwaitingApproval
            | SessionPhase::LaunchRefused(_) => {}
        }
        match phase {
            SessionPhase::Connecting => {}
            SessionPhase::AwaitingApproval => self.session_awaiting_approval(),
            SessionPhase::Streaming => self.session_streaming(),
            SessionPhase::Ended(outcome) => self.session_ended(outcome),
            SessionPhase::Reconnecting(msg) => self.session_reconnecting(msg),
            SessionPhase::LaunchRefused(line) => self.console.set_launch_refused(line.into()),
        }
    }

    fn t(&self) -> f64 {
        #[cfg(test)]
        if let Some((t, _)) = self.fake_clock {
            return t;
        }
        self.t0.elapsed().as_secs_f64()
    }

    /// Nothing to back out of: one screen, focus on its tab, no modal, no takeover, no map. A
    /// host whose Back belongs to the system when the console does not want it (tvOS's Menu)
    /// asks before it binds.
    pub(crate) fn at_root(&self) -> bool {
        self.stack.len() == 1 && self.strip_focus && self.takeover().is_none() && self.map.is_none()
    }

    /// The takeover that owns input. A service thread can raise the wake or speed card under
    /// a connect, so those come after it.
    pub(crate) fn takeover(&self) -> Option<Takeover> {
        self.connect
            .takeover()
            .or(self.wake.as_ref().map(|_| Takeover::Wake))
            .or(self.speed.as_ref().map(|_| Takeover::Speed))
    }

    /// A field is open on the screen in front and takes the keys and the typing. Under a
    /// takeover the field waits: the card owns the input.
    pub(crate) fn editing(&self) -> bool {
        !self.in_stream
            && self.takeover().is_none()
            && self.stack.last().is_some_and(|s| s.view().editing())
    }

    pub(crate) fn edit_field(&self) -> Option<crate::screens::EditField> {
        if !self.editing() {
            return None;
        }
        self.stack.last()?.view().edit_field()
    }

    /// What a screen reader should speak for the focused row. `None` while a takeover owns
    /// the input, or on a screen that names no focus.
    /// `&mut` only to hand `Ctx` the settings it wants by `&mut`; nothing on this
    /// path writes them. A host polls this once per frame, so an `&self` that cloned
    /// the settings would allocate their strings every frame of a still screen.
    pub(crate) fn focus_announcement(&mut self) -> Option<String> {
        if self.in_stream || self.takeover().is_some() {
            return None;
        }
        if self.strip_focus && self.stack.len() == 1 {
            return Some(self.tab.announcement().into());
        }
        let (ctx, screen) = self.ctx_and_top();
        screen.view().announcement(&ctx)
    }

    /// The top screen and a [`Ctx`] over the rest of the shell, borrowed apart.
    fn ctx_and_top(&mut self) -> (Ctx<'_>, &mut Screen) {
        let t = self.t();
        let ctx = Ctx {
            hosts: &self.hosts,
            library: &self.library,
            settings: &mut self.settings,
            store: &*self.store,
            pads: &self.pads,
            streaming: self.console.streaming(),
            device: &self.device,
            t,
            profiles: &self.profiles,
            split: self.split.as_ref(),
            ui: &self.ui,
        };
        (ctx, self.stack.last_mut().expect("non-empty stack"))
    }

    /// The console is covering a live stream — a launch hold, or the connect card before the
    /// first picture — and wants the pad as menu events, masked off the wire. A hold on this
    /// device covers none.
    pub(crate) fn holds_stream(&self) -> bool {
        self.connect.launching().is_some_and(|l| !l.local) || self.card_over_stream()
    }

    /// What the host waits on before the first picture: the connect card's line until then.
    pub(crate) fn start_status(&mut self, status: punktfunk_core::quic::StartStatus) {
        self.start = pf_client_core::connect::start_line(status);
    }

    /// A title plays on this device and the console has let go: no frame, no pad.
    pub(crate) fn playing_here(&self) -> bool {
        self.connect.playing_here().is_some_and(|p| !p.card)
    }

    /// Focus left or came back. Only while a title plays here does it matter: back after
    /// leaving puts the card up, and leaving again takes it down.
    pub(crate) fn focus(&mut self, gained: bool) {
        if let Some(p) = self.connect.playing_here_mut() {
            p.card = gained && (p.left || p.card);
            p.left = !gained;
        }
    }

    /// The person's interface size, `1.0` for automatic.
    pub(crate) fn person_ui(&self) -> f32 {
        punktfunk_core::hud::ui_scale(self.settings.ui_scale_pct)
    }

    /// The console's size over the host's own scale: the system's, then the person's.
    pub(crate) fn ui_size(&self) -> f64 {
        self.device.system_ui * f64::from(self.person_ui())
    }

    /// No input for [`crate::console::IDLE_AFTER`].
    pub(crate) fn idle(&self) -> bool {
        self.last_input.elapsed() >= crate::console::IDLE_AFTER
    }

    pub(crate) fn take_action(&mut self) -> Option<OverlayAction> {
        self.actions.pop_front()
    }

    pub(crate) fn device_name(&self) -> &str {
        &self.device.name
    }

    /// The OS's answer when the host read one, else the console's own row.
    pub(crate) fn reduce_motion(&self) -> bool {
        crate::os_theme::os_reduce_motion().unwrap_or(self.settings.reduce_motion)
    }

    fn show_toast(&mut self, text: String) {
        self.show_toast_kind(text, ToastKind::Info);
    }

    /// A toast that says a result plays it too.
    fn show_toast_kind(&mut self, text: String, kind: ToastKind) {
        match kind {
            ToastKind::Info => {}
            ToastKind::Success => self.cue(MenuPulse::Success),
            ToastKind::Error => self.cue(MenuPulse::Fail),
        }
        self.toast = Some(Toast {
            text,
            at: self.t(),
            kind,
            tag: None,
            seat: Spring::rest(0.0),
        });
    }

    /// A notice about a controller, led by its player number's tag where it has one.
    fn show_pad_toast(&mut self, text: String, number: Option<u8>) {
        self.show_toast(text);
        if let Some(toast) = &mut self.toast {
            toast.tag = number;
        }
    }

    /// What the service reported since the last frame, taken into the shell. A host that
    /// draws no frame (a title playing here) calls it on its own.
    pub(crate) fn sync(&mut self) {
        self.backdrop.sync(&self.settings);
        self.sync_hosts();
        match self.console.take_answered() {
            Some(true) => self.cue(MenuPulse::Success),
            Some(false) => self.cue(MenuPulse::Fail),
            None => {}
        }
        if let Some(text) = self.console.take_notice() {
            self.show_toast(text);
        }
        if let Some(code) = self.console.take_device_code() {
            self.device.code = Some(code);
        }
        if let Some(update) = self.console.take_update() {
            self.device.update = Some(update);
        }
        self.feed_top();
        self.apply_hides();
        self.sync_pair();
        self.open_first_paired_library();
        self.sync_wake();
        self.tick_asking();
        self.tick_seat_wait();
        self.collect_profiles();
        self.collect_pictures();
        self.home_shelf();
        self.games_follow_pick();
        self.hold_once_listed();
        self.tick_launch();
        self.tick_status();
        self.settle_focus();
    }

    /// While the shelf on top shows a live download, or for [`AFTER_STREAM`] once a stream
    /// ended, and no launch hold or watch polls already, re-read `/status` every
    /// [`STATUS_POLL`]. A download's percentage moves, and a game the host has closed since
    /// loses its Running badge.
    fn tick_status(&mut self) {
        let t = self.t();
        let polls = matches!(self.connect, Connect::Launching(_) | Connect::Watching(_));
        if polls || t - self.status_polled < STATUS_POLL {
            return;
        }
        if t >= self.status_until && !self.library.any_live_download() {
            return;
        }
        let Some(lib) = self.stack.last().and_then(Screen::shelf) else {
            return;
        };
        self.status_polled = t;
        self.bus.send(ConsoleCmd::RefreshRunning {
            addr: lib.host_addr().to_string(),
            mgmt: lib.host_mgmt_port(),
            fp_hex: lib.host_fp_hex().to_string(),
        });
    }

    /// The row's order is a setting too: re-arrange when either the list or it moves. The
    /// stored order is copied only when it moved.
    fn sync_hosts(&mut self) {
        let extra = &self.settings.extra;
        let order = (
            extra.get(crate::screens::home::HOST_SORT_KEY),
            extra.get(crate::screens::home::HOST_GROUPING_KEY),
        );
        let moved = order != (self.hosts_order.0.as_ref(), self.hosts_order.1.as_ref());
        if self.console.hosts_gen() != self.hosts_gen || moved {
            self.hosts_order = (order.0.cloned(), order.1.cloned());
            (self.hosts, self.hosts_gen) = self.console.hosts_snapshot();
            crate::screens::home::arrange(&mut self.hosts, &self.settings);
        }
    }

    /// The host searches for controllers while `scanning`: told every [`SCAN_BEAT`] seconds, and
    /// once when it stops.
    fn beat_scan(&mut self, scanning: bool) {
        let t = self.t();
        if !scanning {
            if self.scan_beat.take().is_some() {
                self.bus.send(PadAction::ScanStop.command(""));
            }
        } else if self.scan_beat.is_none_or(|last| t - last >= SCAN_BEAT) {
            self.scan_beat = Some(t);
            self.bus.send(PadAction::Scan.command(""));
        }
    }

    /// Change order acts on everyone, so a console that did not start it opens its screen when
    /// the pad list says an ask began. That console sends no start of its own; its leaving
    /// sends the Back, as the starter's does. A console over a stream shows nothing, and the
    /// ask a console started itself is not another's: its screen stays shut once left.
    fn follow_change_order(&mut self) {
        let asks = self.pads.iter().any(|p| p.waits_on.is_some());
        let began = asks && !self.order_asks;
        self.order_asks = asks;
        let own = began && (self.order_own.take()).is_some_and(|at| self.t() - at < OWN_ORDER);
        let shown = matches!(self.stack.last(), Some(Screen::ChangeOrder(_)));
        if began && !own && !shown && !self.in_stream {
            self.ordering = true;
            let order = crate::screens::change_order::ChangeOrderScreen::new();
            self.push_screen(Screen::ChangeOrder(order));
        }
    }

    /// Feeds the top screen what the service reported: pad test, other devices, Bluetooth,
    /// licences, profiles and hidden titles.
    /// The host's test mode follows the test screen or a recording shortcut, whatever took
    /// it off the top. Change order runs while its screen is on top: a screen that leaves
    /// without OK keeps the old order, and the worker's end closes the screen.
    fn feed_top(&mut self) {
        let (testing, pad) = match self.stack.last() {
            Some(Screen::InputTest(test)) => (true, test.pad.clone()),
            Some(Screen::ShortcutRow(r)) => (r.recording(), None),
            _ => (false, None),
        };
        let testing = testing && !self.in_stream;
        if testing != self.pad_testing {
            self.pad_testing = testing;
            let pad = pad.filter(|_| testing);
            self.bus.send(ConsoleCmd::PadTest { on: testing, pad });
        }
        let ordering = matches!(self.stack.last(), Some(Screen::ChangeOrder(_))) && !self.in_stream;
        if ordering != self.ordering {
            use crate::screens::players::PadAction;
            self.ordering = ordering;
            if ordering {
                self.order_own = Some(self.t());
            }
            let action = if ordering {
                PadAction::OrderStart
            } else {
                PadAction::OrderBack
            };
            self.bus.send(ConsoleCmd::PadAction {
                action: action.id().into(),
                pad_key: String::new(),
                pad: String::new(),
                to: None,
            });
        }
        if let Some(Screen::ChangeOrder(order)) = self.stack.last_mut() {
            if order.ended(&self.pads) {
                self.apply_nav(Nav::Pop);
            }
        }
        let t = self.t();
        if let Some(Screen::InputTest(test)) = self.stack.last_mut() {
            if let Some(state) = self.console.take_pad_test() {
                test.set_state(state, t);
            }
            test.tick(t);
            if test.done {
                self.apply_nav(Nav::Pop);
            }
        }
        let scanning = match self.stack.last() {
            Some(Screen::Players(p)) => p.scan_wanted() && !self.in_stream,
            _ => false,
        };
        self.beat_scan(scanning);
        if let Some(Screen::Players(p)) = self.stack.last_mut() {
            p.others = self.console.other_devices();
            p.bluetooth = self.console.bluetooth();
        }
        if let Some(Screen::Grants(g)) = self.stack.last_mut() {
            g.bluetooth_off = self.console.bluetooth_off();
        }
        if testing && matches!(self.stack.last(), Some(Screen::ShortcutRow(_))) {
            if let Some(state) = self.console.take_pad_test() {
                let mut fx = crate::screens::Outbox::default();
                if let (mut ctx, Screen::ShortcutRow(r)) = self.ctx_and_top() {
                    r.pad_test(&state, &mut ctx, &mut fx);
                }
                self.apply(fx);
            }
        }
        if let Some(Screen::Shortcuts(p)) = self.stack.last_mut() {
            let devices = self.console.other_devices();
            p.set_keyboard(devices.iter().any(|d| d.kind == "keyboard"));
        }
        if let Some(Screen::Licenses(l)) = self.stack.last_mut() {
            if l.waiting() {
                if let Some(sections) = self.console.licenses() {
                    l.set_host(sections.as_ref().clone());
                }
            }
        }
        if let Some(Screen::Profiles(p)) = self.stack.last_mut() {
            if p.waiting() {
                if let Some(answer) = self.console.take_profiles(p.fp_hex()) {
                    self.profiles.learn(p.fp_hex(), &answer);
                    p.set_answer(answer);
                }
            }
        }
        if let Some(Screen::Library(l)) = self.stack.last_mut() {
            let answer = (l.hidden_profile())
                .and_then(|p| self.console.take_hidden_list(l.host_fp_hex(), p));
            if let Some(answer) = answer {
                l.set_hidden_list(answer);
            }
        }
    }

    /// What the host made of each hide or show: its line as a toast, and where it took one,
    /// the title leaves that shelf or comes back to it, and leaves a hidden shelf it was on.
    fn apply_hides(&mut self) {
        for a in self.console.take_hide_answers() {
            let kind = match a.done {
                true => ToastKind::Success,
                false => ToastKind::Error,
            };
            self.show_toast_kind(a.notice.clone(), kind);
            let shelf = self.stack.iter_mut().rev().find_map(|s| match s {
                Screen::Library(l) if l.host_fp_hex() == a.fp_hex => {
                    (l.hidden_profile() == Some(a.profile.as_str())).then_some(l)
                }
                _ => None,
            });
            match (a.done, a.hidden, shelf) {
                (false, _, Some(l)) => l.keep_hidden(&a.app_id),
                (true, true, _) => drop(self.library.drop_title(&a.fp_hex, &a.app_id)),
                (true, false, Some(l)) => {
                    if let Some(game) = l.drop_hidden(&a.app_id) {
                        self.library.put_title(&a.fp_hex, game);
                    }
                }
                _ => {}
            }
        }
    }

    /// A pairing phase reaches the Pair screen on top only when that screen sent its request.
    /// A success toasts wherever the player is and closes only the screen that asked.
    fn sync_pair(&mut self) {
        let PairStatus { req, phase } = self.console.pair();
        let top_is_ours = matches!(self.stack.last(), Some(Screen::Pair(p)) if p.sent(&req));
        match &phase {
            PairPhase::Idle => {}
            PairPhase::Paired { key } => {
                let toast = self.hosts.iter().find(|h| &h.key == key).map_or_else(
                    || pf_l10n::console::console_pair_paired_unnamed().into(),
                    |h| pf_l10n::client::pair_paired(&h.name),
                );
                self.show_toast_kind(toast, ToastKind::Success);
                self.console.settle_pair(&req);
                if top_is_ours {
                    self.apply_nav(Nav::Pop);
                }
                // The first pairing is where the default host comes into being, so show
                // the user where the next launch will land. A later pairing resolves to
                // no default and leaves the toast and the list exactly as they are.
                if self.pairing_made_the_default(key) {
                    self.first_pair = Some(key.clone());
                }
            }
            phase => {
                if let (true, Some(Screen::Pair(p))) = (top_is_ours, self.stack.last_mut()) {
                    p.apply_phase(phase);
                }
                if matches!(phase, PairPhase::Failed(_)) {
                    self.console.settle_pair(&req);
                    if top_is_ours {
                        self.cue(MenuPulse::Fail);
                    }
                }
            }
        }
    }

    /// Mirrors the wake and speed slots. A woken host with `then_connect` goes straight into
    /// its connect, once: the slot is cleared here, and a late status for that wake is dropped.
    /// The connect is the one that waited, else the host's own. A result plays once, as it
    /// lands.
    fn sync_wake(&mut self) {
        let before = self.card_result();
        self.wake = self.console.wake();
        self.speed = self.console.speed();
        if let Some(result) = self.card_result().filter(|r| Some(*r) != before) {
            self.cue(result);
        }
        let waiting = self.waking.take();
        if let Some(w) = &self.wake {
            if w.online {
                let intent = w.then_connect.then(|| {
                    waiting.or_else(|| {
                        self.hosts
                            .iter()
                            .find(|h| h.key == w.key)
                            .map(|h| ConnectIntent::to_host(h, None))
                    })
                });
                self.bus.send(ConsoleCmd::CancelWake);
                self.console.put_wake(None);
                self.wake = None;
                if let Some(Some(intent)) = intent {
                    self.start_connect(intent);
                }
            } else {
                self.waking = waiting;
            }
        }
    }

    /// The result the wake or the speed card shows: none while it still works.
    fn card_result(&self) -> Option<MenuPulse> {
        let speed = self.speed.as_ref().map(|s| &s.phase);
        match (&self.wake, speed) {
            (Some(w), _) if w.online => Some(MenuPulse::Success),
            (Some(w), _) if w.timed_out => Some(MenuPulse::Fail),
            (None, Some(SpeedPhase::Done { .. })) => Some(MenuPulse::Success),
            (None, Some(SpeedPhase::Failed(_))) => Some(MenuPulse::Fail),
            _ => None,
        }
    }

    /// A root with nothing to focus parks focus on the tab strip; once it has something
    /// again, a parked focus goes back.
    fn settle_focus(&mut self) {
        if self.stack.len() > 1 {
            return;
        }
        match self.root_targets {
            Some(0) if !self.strip_focus => (self.strip_focus, self.strip_parked) = (true, true),
            Some(n) if n > 0 && self.strip_parked => {
                (self.strip_focus, self.strip_parked) = (false, false);
            }
            _ => {}
        }
    }

    /// Fetch the games under the Hosts row once it rests on a host and no connect is up.
    /// Lives here: a screen cannot send while it draws.
    fn home_shelf(&mut self) {
        if self.dialing() {
            return;
        }
        let Some(Screen::Home(home)) = self.stack.last_mut() else {
            return;
        };
        let Some(host) = home.wants_shelf(&self.hosts, &self.library.req().host) else {
            return;
        };
        let host = host.clone();
        home.set_shelf(crate::screens::library::LibraryScreen::embedded(&host));
        self.send_cmd(ConsoleCmd::fetch_library(&host));
        self.ask_profiles(&host);
    }

    /// A Games root whose card now remembers another profile is that profile's shelf.
    fn games_follow_pick(&mut self) {
        if self.dialing() {
            return;
        }
        let [Screen::Library(l)] = self.stack.as_slice() else {
            return;
        };
        let Some(host) = self.hosts.iter().find(|h| h.key == l.host_key()) else {
            return;
        };
        if !l.shelf_of(host) {
            let host = host.clone();
            let root = self.shelf_root(&host);
            self.stack[0] = root;
        }
    }

    /// A connect or a stream is up: the shelf under it stays the one the hold flies from.
    fn dialing(&self) -> bool {
        self.in_stream || self.connect.takeover().is_some()
    }

    /// This pairing is what turned its host into the default one. False for a second or
    /// later pairing, which leaves several paired records and so no derived default, and
    /// false under `start_in = hosts`, where a launch stays on the list by choice.
    fn pairing_made_the_default(&self, key: &str) -> bool {
        if start::StartIn::parse(&self.settings.start_in) == start::StartIn::Hosts {
            return false;
        }
        let known = self.store.known_hosts();
        let paired = known.hosts.iter().position(|h| h.fp_hex == key);
        paired.is_some() && start::default_host(&self.settings, &known) == paired
    }

    /// Hand a completed first pairing to that host's shelf. Deferred by a frame or two:
    /// the carousel row keyed by the new fingerprint arrives after the pairing does.
    /// Dropped once the user navigates — this is a handoff, not a queued action.
    fn open_first_paired_library(&mut self) {
        let Some(key) = self.first_pair.take() else {
            return;
        };
        if !matches!(self.stack.as_slice(), [Screen::Home(_)]) {
            return;
        }
        let Some(row) = self.hosts.iter().find(|h| h.key == key).cloned() else {
            self.first_pair = Some(key);
            return;
        };
        let root = self.shelf_root(&row);
        self.mount(Tab::Games, root);
    }

    /// The strip's share of a menu event: L1/R1 from anywhere but a text field, every
    /// direction while the strip has focus. `None` leaves the event to the screen. Over a
    /// root with nothing to focus, Down stays on the strip and OK is the screen's.
    fn tab_menu(&mut self, ev: MenuEvent) -> Option<Option<MenuPulse>> {
        let editing = self.stack.last().is_some_and(|s| s.view().editing());
        match ev {
            MenuEvent::JumpBack if !editing => return Some(self.step_tab(-1)),
            MenuEvent::JumpForward if !editing => return Some(self.step_tab(1)),
            _ if !self.strip_focus || self.stack.len() > 1 => return None,
            _ => {}
        }
        self.strip_parked = false;
        let empty = self.root_targets == Some(0);
        match ev {
            MenuEvent::Move(MenuDir::Left) => Some(self.step_tab(-1)),
            MenuEvent::Move(MenuDir::Right) => Some(self.step_tab(1)),
            MenuEvent::Move(MenuDir::Down) if empty => Some(Some(MenuPulse::Boundary)),
            MenuEvent::Confirm if empty => None,
            MenuEvent::Move(MenuDir::Down) | MenuEvent::Confirm => {
                self.strip_focus = false;
                if let Some(s) = self.stack.last_mut() {
                    s.enter_from_top();
                }
                Some(Some(MenuPulse::Move))
            }
            MenuEvent::Move(MenuDir::Up) => Some(Some(MenuPulse::Boundary)),
            MenuEvent::Back => Some(self.ask_exit()),
            _ => Some(None),
        }
    }

    /// The next tab `delta` along the strip that has something to show.
    fn step_tab(&mut self, delta: i32) -> Option<MenuPulse> {
        let mut i = self.tab.index() as i32;
        loop {
            i += delta;
            let Some(&tab) = usize::try_from(i).ok().and_then(|i| TABS.get(i)) else {
                return Some(MenuPulse::Boundary);
            };
            if self.switch_tab(tab) {
                return Some(MenuPulse::Tab);
            }
        }
    }

    /// Make `to` the active tab. `false` when it has nothing to show.
    fn switch_tab(&mut self, to: Tab) -> bool {
        if to == self.tab {
            return false;
        }
        match self.tab_root(to) {
            Some(root) => {
                self.mount(to, root);
                true
            }
            None => false,
        }
    }

    /// `root` becomes the stack; the current root parks and a pushed screen is dropped.
    /// What it can focus is unknown until it paints.
    fn mount(&mut self, to: Tab, root: Screen) {
        self.stack.truncate(1);
        if let Some(Screen::Players(p)) = self.stack.first_mut() {
            p.close_add();
        }
        self.parked[self.tab.index()] = self.stack.pop();
        self.stack.push(root);
        self.root_targets = None;
        let from = std::mem::replace(&mut self.tab, to);
        self.motion = Motion::Tab {
            spring: Spring::rest(0.0),
            from,
        };
    }

    /// `tab`'s parked root, or a fresh one. Games needs a paired host and follows the one
    /// focused on Hosts.
    fn tab_root(&mut self, tab: Tab) -> Option<Screen> {
        let parked = self.parked[tab.index()].take();
        match tab {
            Tab::Hosts => Some(parked.unwrap_or_else(|| Screen::Home(HomeScreen::new()))),
            Tab::Players => {
                Some(parked.unwrap_or_else(|| {
                    Screen::Players(crate::screens::players::PlayersScreen::new())
                }))
            }
            Tab::Settings => Some(parked.unwrap_or_else(|| {
                Screen::Settings(crate::screens::settings::SettingsScreen::new(&*self.store))
            })),
            Tab::Games => {
                let Some(host) = self.games_host().cloned() else {
                    self.parked[tab.index()] = parked;
                    return None;
                };
                // The shared list is one host's: a root whose host is not the last fetched,
                // or whose card now remembers another profile, would show other games.
                let mine = self.library.req().host == host.fp_hex
                    && self.games_key.as_deref() == Some(host.key.as_str());
                match parked {
                    Some(root) if mine && root.shelf().is_none_or(|l| l.shelf_of(&host)) => {
                        Some(root)
                    }
                    _ => Some(self.shelf_root(&host)),
                }
            }
        }
    }

    /// Tour the tabs once into `canvas`, off the glass, so the GPU programs they use compile
    /// now, behind the host's splash, instead of on the first visit to each. It switches tabs
    /// the way a player does, from a Hosts home through Games, Players and Settings, on a
    /// stand-in library with covers and a bus nobody reads, then puts every part of the shell
    /// back: nothing reaches the host, and the first real visits build and fetch as before.
    /// `frame_done` runs after every frame of the tour — see [`crate::Console::warm_up`].
    pub(crate) fn warm_up(
        &mut self,
        canvas: &Canvas,
        viewport: &crate::console::Viewport,
        fonts: &crate::theme::Fonts,
        frame_done: &mut dyn FnMut(&Canvas),
    ) {
        let tab = std::mem::replace(&mut self.tab, Tab::Hosts);
        let stack = std::mem::replace(&mut self.stack, vec![Screen::Home(HomeScreen::new())]);
        let parked = std::mem::take(&mut self.parked);
        let motion = std::mem::replace(&mut self.motion, Motion::None);
        let strip_focus = std::mem::replace(&mut self.strip_focus, false);
        let games_key = self.games_key.take();
        let bus = std::mem::take(&mut self.bus);
        let library = std::mem::take(&mut self.library);
        let profiles = std::mem::take(&mut self.profiles);
        // A host embedding this shell ticks its model after the warm-up, so no host is known
        // yet: without a stand-in, Games and its shelf would never draw here.
        let hosts = (
            std::mem::replace(&mut self.hosts, vec![stand_in_host()]),
            self.hosts_gen,
        );
        self.hosts_gen = self.console.hosts_gen();
        self.library
            .set_games(&self.library.req(), stand_in_games());
        let poster = stand_in_poster();
        let mut draw = |s: &mut Shell, frames: usize| {
            for _ in 0..frames {
                s.render_in(canvas, viewport, fonts, None, None, &[]);
                if let Some(p) = &poster {
                    s.warm_shelves(p);
                }
                frame_done(canvas);
            }
        };
        draw(self, 3);
        for t in [Tab::Games, Tab::Players, Tab::Settings, Tab::Hosts] {
            if self.switch_tab(t) {
                draw(self, 12);
            }
        }
        (self.tab, self.stack, self.parked, self.motion) = (tab, stack, parked, motion);
        (self.strip_focus, self.bus, self.library) = (strip_focus, bus, library);
        self.profiles = profiles;
        self.games_key = games_key;
        // The saved generation, so a list published meanwhile is still taken on the next sync.
        (self.hosts, self.hosts_gen) = hosts;
        self.ui.el.forget_handoff();
    }

    /// Warm-up only: every shelf drawn or parked shows the stand-in cover, entrance over.
    fn warm_shelves(&mut self, poster: &Image) {
        for screen in self
            .stack
            .iter_mut()
            .chain(self.parked.iter_mut().flatten())
        {
            match screen {
                Screen::Library(l) => l.warm(poster),
                Screen::Home(h) => h.shelf_mut().into_iter().for_each(|l| l.warm(poster)),
                _ => {}
            }
        }
    }

    /// The host Games shows: the one focused on Hosts when it lists its games, else the first
    /// one that does.
    fn games_host(&self) -> Option<&HostRow> {
        let home = self
            .stack
            .first()
            .into_iter()
            .chain(self.parked[Tab::Hosts.index()].as_ref())
            .find_map(|s| match s {
                Screen::Home(h) => Some(h),
                _ => None,
            });
        let usable = |h: &&HostRow| h.answers() && h.saved;
        home.and_then(HomeScreen::focused_key)
            .and_then(|k| self.hosts.iter().find(|h| h.key == k))
            .filter(usable)
            .or_else(|| self.hosts.iter().find(usable))
    }

    /// A fresh shelf for `host`, its fetch sent.
    fn shelf_root(&mut self, host: &HostRow) -> Screen {
        self.send_cmd(ConsoleCmd::fetch_library(host));
        self.ask_profiles(host);
        self.games_key = Some(host.key.clone());
        Screen::Library(crate::screens::library::LibraryScreen::new(host))
    }

    /// The Games tab shows `host`'s games, focus on its host pill. Another tab's Games
    /// root is left to [`Self::tab_root`], which follows the Hosts row.
    fn show_shelf(&mut self, host: &HostRow) {
        if self.tab != Tab::Games {
            return;
        }
        if matches!(self.stack.first(), Some(Screen::Library(l)) if l.shelf_of(host)) {
            return;
        }
        let mut root = self.shelf_root(host);
        if let Screen::Library(l) = &mut root {
            l.focus_pill();
        }
        self.stack[0] = root;
    }

    /// OK from a remote, both edges. A press acts on release; held [`HOLD_S`] it opens the
    /// focused card's menu, as Y does on a pad. In a text field the press types at once and
    /// never holds: the keyboard has no menu, and its Secondary closes the field.
    pub(crate) fn ok(&mut self, down: bool) -> Option<MenuPulse> {
        self.last_input = Instant::now();
        if self.editing() {
            self.ok_down = None;
            return down.then(|| self.handle_menu(MenuEvent::Confirm)).flatten();
        }
        let t = self.t();
        if down {
            // A fresh press restarts the hold, so a lost release cannot strand it.
            self.ok_down = Some((t, false));
            self.dip();
            return None;
        }
        match self.ok_down.take() {
            Some((_, false)) => {
                let pulse = self.menu_event(MenuEvent::Confirm);
                self.felt(pulse)
            }
            _ => None,
        }
    }

    /// The pulse a pad may play: none while Controller rumble is off.
    pub(crate) fn felt(&self, pulse: Option<MenuPulse>) -> Option<MenuPulse> {
        pulse.filter(|_| self.settings.pad_rumble)
    }

    /// `pulse` as the hands that acted feel it: none when what acted last has no actuator in
    /// a hand. `ev` is the event that raised it: a move left or right plays in that hand. A
    /// step [`REPEAT_S`] behind the last is a held direction's repeat and plays softer.
    pub(crate) fn feel(&mut self, pulse: MenuPulse, ev: Option<MenuEvent>) -> Option<Feel> {
        let hands = self.hands?;
        let pan = match ev {
            Some(MenuEvent::Move(MenuDir::Left)) => -1.0,
            Some(MenuEvent::Move(MenuDir::Right)) => 1.0,
            _ => 0.0,
        };
        let mut gain = 1.0;
        if pulse == MenuPulse::Move {
            let t = self.t();
            if t - self.stepped < REPEAT_S {
                gain = REPEAT_GAIN;
            }
            self.stepped = t;
        }
        Some(Feel {
            cue: pulse,
            hands,
            pan,
            gain,
        })
    }

    /// A pad's menu event, and the cue it raised for that pad.
    #[cfg(all(any(target_os = "linux", windows), feature = "vulkan-overlay"))]
    pub(crate) fn pad_menu(&mut self, ev: MenuEvent) -> Option<Feel> {
        self.note_input_source(crate::console::InputSource::Pad);
        let pulse = self.handle_menu(ev)?;
        self.feel(pulse, Some(ev))
    }

    /// Queues a cue no input call returns: a finger's press, a result that arrives later. A
    /// host that never drains keeps the newest [`FEELS_KEPT`].
    pub(crate) fn cue(&mut self, pulse: MenuPulse) {
        let Some(feel) = self.felt(Some(pulse)).and_then(|p| self.feel(p, None)) else {
            return;
        };
        if self.feels.len() == FEELS_KEPT {
            self.feels.pop_front();
        }
        self.feels.push_back(feel);
    }

    pub(crate) fn take_feel(&mut self) -> Option<Feel> {
        self.feels.pop_front()
    }

    /// OK went down on what has focus: its plate and the element dip. Under a takeover
    /// nothing dips: its card has the input, and the screen beneath is hidden.
    fn dip(&mut self) {
        if self.takeover().is_some() {
            return;
        }
        if self.strip_focus && self.stack.len() == 1 {
            self.strip.press();
        } else if let Some(s) = self.stack.last_mut() {
            s.view_mut().press();
        }
    }

    /// Once a frame: an OK held long enough becomes the hold.
    fn tick_ok(&mut self) {
        if let Some((t0, false)) = self.ok_down {
            if self.t() - t0 >= HOLD_S {
                self.ok_down = Some((t0, true));
                self.hold();
            }
        }
    }

    /// A hold is the pad's Secondary. What it does plays as a hold; a refusal stays one.
    fn hold(&mut self) {
        if let Some(pulse) = self.handle_menu(MenuEvent::Secondary) {
            self.cue(match pulse {
                MenuPulse::Boundary => pulse,
                _ => MenuPulse::Hold,
            });
        }
    }

    /// A press on what stands for a button: the button's event, and its cue for a finger.
    fn tap(&mut self, ev: MenuEvent) {
        if let Some(pulse) = self.handle_menu(ev) {
            self.cue(pulse);
        }
    }

    /// The end of what a finger pulls plays once per pull, however long it leans on it.
    fn cue_end(&mut self) {
        if std::mem::take(&mut self.pull) {
            self.cue(MenuPulse::Boundary);
        }
    }

    /// A menu event from a pad, the keys, or a clicked hint.
    pub(crate) fn handle_menu(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        // A pad's A dips what it acts on; a remote's OK dipped on its way down.
        if ev == MenuEvent::Confirm {
            self.dip();
        }
        let pulse = self.menu_event(ev);
        self.felt(pulse)
    }

    /// [`Self::handle_menu`] without the Confirm dip.
    fn menu_event(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        self.last_input = Instant::now();
        self.sync();
        if let Some(map) = &mut self.map {
            let action = map.menu(ev);
            let moved = matches!(ev, MenuEvent::Move(_)).then_some(MenuPulse::Move);
            return self.map_did(action).or(moved);
        }
        if let Some(t) = self.takeover() {
            return self.takeover_menu(t, ev);
        }
        // Back is always heard by the transition (`nav_back`). Other events
        // wait until the spring is past `NAV_INPUT_OPENS` so a double-tapped
        // A cannot push two screens. Threshold is position, not elapsed time.
        if !matches!(self.motion, Motion::None) {
            if ev == MenuEvent::Back {
                if self.nav_back() {
                    return Some(MenuPulse::Back);
                }
            } else if self.nav_pos() < NAV_INPUT_OPENS {
                return None;
            }
        }
        if let Some(pulse) = self.tab_menu(ev) {
            return pulse;
        }

        let mut fx = Outbox::default();
        let was_editing = self.editing();
        let pulse = {
            let (mut ctx, top) = self.ctx_and_top();
            top.view_mut().menu(ev, &mut ctx, &mut fx)
        };
        // Up that a root screen bumps or leaves unanswered lands on its tab.
        let to_strip = self.stack.len() == 1
            && ev == MenuEvent::Move(MenuDir::Up)
            && matches!(pulse, Some(MenuPulse::Boundary) | None)
            && fx.nav.is_none()
            && !self.stack[0].view().editing();
        fx.cue = pulse;
        let pulse = self.apply_felt(fx, was_editing, ev == MenuEvent::Back);
        if to_strip {
            self.strip_focus = true;
            return Some(MenuPulse::Move);
        }
        pulse
    }

    /// Applies what a screen asked and names the cue. What the press led to outranks the
    /// screen's own cue: a connect, a screen, a takeover or a keyboard that opened, another
    /// tab, a screen that closed. A refused entry stays one though its field opens again, and
    /// an act that closes its screen keeps the act's cue.
    fn apply_felt(&mut self, fx: Outbox, was_editing: bool, back: bool) -> Option<MenuPulse> {
        let (cue, tab) = (fx.cue, self.tab);
        let launches = fx.connect.is_some();
        let opens = matches!(fx.nav, Some(Nav::Push(_) | Nav::Replace(_)));
        let closes = matches!(fx.nav, Some(Nav::Pop)) && (back || cue.is_none());
        self.apply(fx);
        if launches {
            Some(MenuPulse::Launch)
        } else if cue == Some(MenuPulse::Fail) {
            cue
        } else if opens || self.takeover().is_some() || (self.editing() && !was_editing) {
            Some(MenuPulse::Open)
        } else if self.tab != tab {
            Some(MenuPulse::Tab)
        } else if closes {
            Some(MenuPulse::Back)
        } else {
            cue
        }
    }

    /// A menu event while takeover `t` owns the input. B drops every card; the launch
    /// hold before its dial lands and the connect card also cancel the dial. A dropped
    /// connect takes its re-ask along, so the next connect may ask again. After the dial
    /// lands, A or B on the launch hold shows the stream. A hold on this device dialed
    /// nothing and cancels nothing: B takes its screen down and the launch is still watched;
    /// once it gave up, A or B leaves it. The card over a title playing here has one action,
    /// End game.
    fn takeover_menu(&mut self, t: Takeover, ev: MenuEvent) -> Option<MenuPulse> {
        // A hold on this device: whether it gave up.
        let here = (self.connect.launching())
            .filter(|l| l.local)
            .map(|l| l.failed.is_some());
        match (t, ev) {
            (Takeover::Launching, MenuEvent::Back) if here == Some(false) => {
                if let Connect::Launching(l) = std::mem::take(&mut self.connect) {
                    self.connect = Connect::Watching(l);
                }
            }
            (Takeover::Launching, MenuEvent::Confirm | MenuEvent::Back) if here == Some(true) => {
                self.connect = Connect::Idle;
            }
            (Takeover::Launching, _) if here.is_some() => return None,
            (Takeover::PlayingHere, MenuEvent::Confirm) => {
                let p = self.connect.playing_here().filter(|p| p.card)?;
                let end = ConsoleCmd::EndGame {
                    addr: p.hold.host.addr.clone(),
                    mgmt: p.hold.host.mgmt,
                    fp_hex: p.hold.host.fp_hex.clone(),
                    app_id: p.hold.host.id.clone(),
                    title: p.hold.title.clone(),
                    profile: None,
                };
                self.bus.send(end);
            }
            (Takeover::Launching, MenuEvent::Confirm | MenuEvent::Back)
                if self.connect.launching().is_some_and(|l| l.connected) =>
            {
                self.reveal_stream();
            }
            // Dropped here, not on the next `session_phase`: a dial blocked on the host
            // never sends one. Hosts handle a dial that lands after the cancel.
            (Takeover::Launching | Takeover::Connecting, MenuEvent::Back) => {
                self.connect = Connect::Idle;
                (self.dialed, self.retry) = (None, false);
                self.actions.push_back(OverlayAction::CancelConnect);
            }
            // Nothing has dialed yet: no cancel to send.
            (Takeover::Asking | Takeover::SeatWait, MenuEvent::Back) => {
                self.connect = Connect::Idle;
                (self.dialed, self.retry) = (None, false);
            }
            (Takeover::Wake, MenuEvent::Back) => {
                self.bus.send(ConsoleCmd::CancelWake);
                self.console.put_wake(None);
                self.wake = None;
            }
            (Takeover::Wake, MenuEvent::Confirm) => {
                let w = self.wake.as_ref().filter(|w| w.timed_out)?;
                let again = ConsoleCmd::wake(&w.key, w.then_connect);
                self.send_cmd(again);
            }
            // Dismissing mid-burst abandons the measurement, not the burst: the host
            // finishes it either way, and `advance_speed` drops the late report.
            (Takeover::Speed, MenuEvent::Back) => self.close_speed(),
            (Takeover::Speed, MenuEvent::Confirm) => {
                let kbps = self.speed_recommendation()?;
                let text = self.apply_speed_bitrate(kbps);
                self.close_speed();
                self.show_toast(text);
            }
            _ => return None,
        }
        Some(match ev {
            MenuEvent::Back => MenuPulse::Back,
            _ => MenuPulse::Confirm,
        })
    }

    /// Mouse and touch, device pixels. `true` = consumed.
    ///
    /// Same modal/motion precedence as [`Self::handle_menu`]. The hint bar, a screen's or a
    /// takeover card's, sits above the screens: a pointer has no face buttons. What a finger
    /// does plays through [`Self::cue`]; a mouse has no hands to play it in.
    pub(crate) fn pointer(&mut self, p: Pointer) -> bool {
        self.sync();
        // Surface pixels → last frame's safe-area space.
        let p = Pointer {
            x: p.x - f64::from(self.last_insets.0),
            y: p.y - f64::from(self.last_insets.1),
            kind: p.kind,
        };
        if let Some(map) = &mut self.map {
            let action = map.pointer(p);
            if let Some(pulse) = self.map_did(action) {
                self.cue(pulse);
            }
            return true;
        }
        // A takeover swallows every pointer event: clicking through a connect card onto
        // the library would start a second session. The right button is its B; a press sends
        // the legend entry under it, else what the card takes anywhere.
        if self.takeover().is_some() {
            if p.kind == PointerKind::Back {
                self.tap(MenuEvent::Back);
            } else if p.press() {
                let entry = self.hint_rects.iter().find(|(_, r)| p.hits(*r));
                let ev = entry.and_then(|(key, _)| hint_event(*key));
                if let Some(ev) = ev.or_else(|| self.card().and_then(|(_, c)| c.tap)) {
                    self.tap(ev);
                }
            }
            return true;
        }
        // Right button is B, but not on a root: a right-click there is too easy to fire
        // by accident.
        if p.kind == PointerKind::Back {
            if self.stack.len() > 1 {
                self.tap(MenuEvent::Back);
            }
            return true;
        }
        if !matches!(self.motion, Motion::None) {
            return true;
        }
        match p.kind {
            // The pad's Secondary on whatever the finger rests on: hover it, then press.
            PointerKind::LongPress => {
                self.screen_pointer(Pointer {
                    kind: PointerKind::Move,
                    ..p
                });
                self.hold();
                return true;
            }
            // A drag on a screen's menu list pans it; anywhere else it scrolls by ticks.
            PointerKind::PanStart { .. } | PointerKind::Pan { .. } | PointerKind::Fling { .. } => {
                self.pull |= matches!(p.kind, PointerKind::PanStart { .. });
                return self.stack.last_mut().is_some_and(|s| s.pan(p));
            }
            _ => {}
        }
        if p.press() {
            if let Some(&(key, _)) = self.hint_rects.iter().find(|(_, r)| p.hits(*r)) {
                if let Some(ev) = hint_event(key) {
                    self.tap(ev);
                }
                self.map_asked |= key == crate::glyphs::HintKey::Menu;
                return true;
            }
            let on_chip = self.chip_rect.is_some_and(|r| p.hits(r));
            if on_chip && self.split.is_some() {
                self.map_asked = true;
                return true;
            }
        }
        if let Some(tab) = self.pill_at(p) {
            if p.press() {
                self.strip_focus = false;
                if self.switch_tab(tab) {
                    self.cue(MenuPulse::Tab);
                }
            }
            return true;
        }
        if !p.press() {
            return self.screen_pointer(p);
        }
        self.strip_focus = false;
        let depth = self.stack.len();
        let used = self.screen_pointer(p);
        // A tap dips what it landed on, unless it opened a screen over it.
        if self.stack.len() == depth && matches!(self.motion, Motion::None) {
            self.dip();
        }
        used
    }

    /// The strip pill under `p`, when the strip is up.
    fn pill_at(&self, p: Pointer) -> Option<Tab> {
        let id = self.strip.hit(p.x as f32, p.y as f32)?;
        (self.stack.len() == 1).then_some(())?;
        TABS.into_iter().find(|t| render::pill_id(*t) == id)
    }

    /// The top screen's turn at a pointer already in safe-area space. A tap plays its cue; a
    /// scroll tick only its end; a hover nothing.
    fn screen_pointer(&mut self, p: Pointer) -> bool {
        let mut fx = Outbox::default();
        let was_editing = self.editing();
        let consumed = {
            let (mut ctx, top) = self.ctx_and_top();
            top.view_mut().pointer(p, &mut ctx, &mut fx)
        };
        let cue = self.apply_felt(fx, was_editing, false);
        match (p.kind, cue) {
            (PointerKind::Press | PointerKind::Release, Some(cue)) => self.cue(cue),
            (PointerKind::Scroll { .. }, Some(MenuPulse::Boundary)) => self.cue_end(),
            _ => {}
        }
        consumed
    }

    /// Record what is producing menu events. The hint legend follows it.
    pub(crate) fn note_input_source(&mut self, source: crate::console::InputSource) {
        self.input_source = Some(source);
        self.hands = (source == crate::console::InputSource::Pad).then_some(Hands::Pad);
    }

    /// Keyboard fallback. Arrows and Enter/Esc are menu events; Space confirms and Y/X
    /// mirror Secondary/Tertiary (suppressed while editing — those keys are text).
    /// `shift` only affects Tab. While an input method composes, every key is its own: a
    /// backend that still delivers Backspace or Return then is not editing the field.
    pub(crate) fn key(&mut self, key: crate::input::Key, shift: bool, repeat: bool) -> bool {
        use crate::input::Key as S;
        self.last_input = Instant::now();
        self.input_source = Some(crate::console::InputSource::Keys);
        self.hands = None;
        let editing = self.editing() && self.map.is_none();
        if editing && !self.preedit.is_empty() {
            return true;
        }
        if editing {
            let (mut ctx, top) = self.ctx_and_top();
            if top.view_mut().edit_key(key, &mut ctx) {
                return true;
            }
            // Editing consumed nothing: arrows still drive the OSK grid.
        }
        let editing = self.stack.last().is_some_and(|s| s.view().editing());
        let ev = match key {
            S::Left => MenuEvent::Move(MenuDir::Left),
            S::Right => MenuEvent::Move(MenuDir::Right),
            S::Up => MenuEvent::Move(MenuDir::Up),
            S::Down => MenuEvent::Move(MenuDir::Down),
            S::Return if !repeat => MenuEvent::Confirm,
            S::Space if !repeat && !editing => MenuEvent::Confirm,
            S::Escape | S::Backspace if !repeat => MenuEvent::Back,
            S::PageUp if !repeat => MenuEvent::JumpBack,
            S::PageDown if !repeat => MenuEvent::JumpForward,
            // Tab = JumpForward even with a pad attached (legend otherwise
            // only spells PgUp/PgDn when no pad). Shift+Tab = JumpBack.
            S::Tab if !repeat && shift => MenuEvent::JumpBack,
            S::Tab if !repeat => MenuEvent::JumpForward,
            S::Y if !repeat && !editing => MenuEvent::Secondary,
            S::X if !repeat && !editing => MenuEvent::Tertiary,
            _ => return false,
        };
        self.handle_menu(ev); // no pad to pulse
        true
    }

    /// The sides changed, or the host splits the screen: the hint tray offers the map, the
    /// board groups by side, and an open map follows. `this` is the side this console draws,
    /// `plays` what each side streams. Each controller a closed side put on this side gets a
    /// notice here, one after another.
    pub(crate) fn set_sides(
        &mut self,
        sides: &pf_client_core::sides::Sides,
        this: pf_client_core::sides::SideId,
        plays: impl Fn(pf_client_core::sides::SideId) -> Option<crate::screens::map::Plays>,
    ) {
        let split = crate::screens::map::Split::of(sides, this, plays);
        if let Some(map) = &mut self.map {
            map.update(sides, &split);
        }
        if let Some(old) = self.split.as_ref().filter(|_| !self.in_stream) {
            for n in crate::screens::map::landed(old, &split, &self.pads) {
                let text = pf_l10n::console::console_side_moved_here(n);
                self.pad_toasts.push_back((text, n));
            }
        }
        self.split = Some(split);
        if self.toast.is_none() {
            self.next_pad_toast();
        }
    }

    /// The next waiting notice about a controller, if any, takes the toast.
    fn next_pad_toast(&mut self) {
        if let Some((text, n)) = self.pad_toasts.pop_front() {
            self.show_pad_toast(text, Some(n));
        }
    }

    /// Opens the map over this console for `who`, on the likeliest move. Until it closes it
    /// takes every menu event, key and pointer this console hears: the run loop sends it only
    /// the events of `who`. Nothing opens before [`Self::set_sides`]. A controller that asked
    /// feels it open; so does a finger on the chip.
    pub(crate) fn open_map(
        &mut self,
        sides: &pf_client_core::sides::Sides,
        who: pf_client_core::sides::Who,
    ) {
        if let Some(split) = &self.split {
            self.map = Some(crate::screens::map::Map::open(sides, split, who));
            self.map_opened(who);
        }
    }

    fn map_opened(&mut self, who: pf_client_core::sides::Who) {
        self.hands = match who {
            pf_client_core::sides::Who::Pad(_) => Some(Hands::Pad),
            pf_client_core::sides::Who::Keyboard => self.hands.filter(|h| *h == Hands::Body),
        };
        self.cue(MenuPulse::Open);
    }

    /// Who the open map is for; `None` while it is closed.
    pub(crate) fn map_open(&self) -> Option<pf_client_core::sides::Who> {
        self.map.as_ref().map(crate::screens::map::Map::who)
    }

    /// Closes the map without an answer, as when its controller disconnects.
    pub(crate) fn close_map(&mut self) {
        self.map = None;
    }

    /// The next thing the map asked of the run loop.
    pub(crate) fn take_map_action(&mut self) -> Option<crate::screens::map::MapAction> {
        self.map_actions.pop_front()
    }

    /// A click or a touch on the chip, or on the hint tray's ☰, asked for the map: the run
    /// loop opens it for the keyboard.
    pub(crate) fn map_asked(&mut self) -> bool {
        std::mem::take(&mut self.map_asked)
    }

    /// The map answered a press: any action but a stack closes it. The action waits for the
    /// run loop where a host set sides; the one-stream map answers nobody. Its cue is an act's,
    /// or Back's where the map only closes.
    fn map_did(&mut self, action: Option<crate::screens::map::MapAction>) -> Option<MenuPulse> {
        use crate::screens::map::MapAction;
        let action = action?;
        if action != MapAction::Stack {
            self.map = None;
        }
        if self.split.is_some() {
            self.map_actions.push_back(action);
        }
        Some(match action {
            MapAction::Cancel => MenuPulse::Back,
            _ => MenuPulse::Confirm,
        })
    }

    /// ☰ on a device that plays one stream, whose host sets no sides: the map that says so, for
    /// the controller that acted last when a pad pressed, else the keys. Over a stream, a
    /// takeover or an open map it opens nothing.
    pub(crate) fn one_stream_map(&mut self, pad: bool) {
        use pf_client_core::sides::{Sides, Who};
        let one = self.device.platform.sides(usize::MAX) == 1;
        let busy = self.in_stream || self.takeover().is_some() || self.map.is_some();
        if !one || busy || self.split.is_some() {
            return;
        }
        let mut sides = Sides::new(1);
        let mut who = Who::Keyboard;
        for p in self
            .pads
            .iter()
            .filter(|p| p.number.is_some() && p.held.is_none())
        {
            let Ok(id) = p.id.parse() else { continue };
            sides.came_into_use(id);
            if pad && p.acting {
                who = Who::Pad(id);
            }
        }
        let split = crate::screens::map::Split::of(&sides, sides.keyboard(), |_| None);
        self.map = Some(crate::screens::map::Map::open(&sides, &split, who));
        self.map_opened(who);
    }

    /// Committed text for the open field. It replaces any text in progress, and goes nowhere
    /// while no field is [`Self::editing`].
    pub(crate) fn text_input(&mut self, text: &str) {
        self.last_input = Instant::now();
        self.preedit.clear();
        if !self.editing() {
            return;
        }
        if let Some(top) = self.stack.last_mut() {
            top.view_mut().text_input(text);
        }
    }

    /// An input method's text in progress, replacing the last: drawn in the open field and
    /// kept out of its value. Empty ends the composition. A password field never shows one.
    pub(crate) fn preedit(&mut self, text: &str) {
        self.last_input = Instant::now();
        self.preedit.clear();
        if self.edit_field().is_some_and(|f| !f.secure) {
            self.preedit.push_str(text);
        }
    }

    /// Send `cmd`, first opening the slot its answer lands in: an answer can come back before
    /// the next line runs. A `FetchLibrary`, `Wake` or `SpeedTest` must come through here. A
    /// call for a host's seat names this side's profile there while the screen is split.
    pub(crate) fn send_cmd(&mut self, mut cmd: ConsoleCmd) {
        if let ConsoleCmd::EndGame {
            fp_hex, profile, ..
        }
        | ConsoleCmd::SetScreen {
            fp_hex, profile, ..
        } = &mut cmd
        {
            *profile = self.seat_profile(fp_hex);
        }
        match &cmd {
            ConsoleCmd::FetchLibrary { req, .. } => self.library.begin(req),
            // The card is up in the same press: the first status is ~100 ms–1 s away, and
            // the input it gates would otherwise run on.
            ConsoleCmd::Wake {
                key,
                then_connect,
                req,
            } => {
                let row = self.hosts.iter().find(|h| &h.key == key);
                self.console.put_wake(Some(WakeStatus {
                    req: req.clone(),
                    key: key.clone(),
                    name: row.map(|h| h.name.clone()).unwrap_or_default(),
                    seconds: 0,
                    timed_out: false,
                    online: false,
                    then_connect: *then_connect,
                }));
                self.wake = self.console.wake();
            }
            // The takeover must be up before the connect blocks, and seeding it on the side
            // that clears it is what makes a dismissed test's late report a no-op
            // (`ConsoleShared::advance_speed`).
            ConsoleCmd::SpeedTest { key, host_name, .. } => {
                let status = SpeedStatus::new(key.clone(), host_name.clone());
                self.console.set_speed(Some(status));
                self.speed = self.console.speed();
            }
            _ => {}
        }
        self.bus.send(cmd);
    }

    /// Drop the takeover on both sides. Clearing the shared slot is what makes a late
    /// phase from the still-running burst a no-op rather than a reopened dialog.
    fn close_speed(&mut self) {
        self.console.set_speed(None);
        self.speed = None;
    }

    /// The bitrate Confirm would write, or `None` when there is nothing to write: no answer
    /// yet, or a bound preset that pins bitrate — see [`Self::speed_pinned_by`].
    fn speed_recommendation(&self) -> Option<u32> {
        let sp = self.speed.as_ref()?;
        let SpeedPhase::Done {
            recommended_kbps, ..
        } = sp.phase
        else {
            return None;
        };
        self.speed_pinned_by(&sp.key)
            .is_none()
            .then_some(recommended_kbps)
    }

    /// Name of the preset this host resolves bitrate from, when that preset PINS one.
    ///
    /// The console writes the global default and has no preset editor, so a pinned
    /// bitrate makes the measurement read-only here: applying the default would leave the
    /// tested host streaming at the preset's number and quietly retune every other host.
    /// A preset that inherits bitrate is not pinned, and the default is the right layer.
    fn speed_pinned_by(&self, key: &str) -> Option<&str> {
        self.hosts
            .iter()
            .find(|h| h.key == key)
            .and_then(|h| h.bound_preset.as_ref())
            .filter(|p| p.bitrate_kbps.is_some())
            .map(|p| p.name.as_str())
    }

    /// Write a measured bitrate to the global default. Rebase-then-save like the settings
    /// screen's typed field, and clamped to the same platform ceiling — a 2.5 Gbps LAN
    /// measures well above what a webOS TV will keep.
    fn apply_speed_bitrate(&mut self, kbps: u32) -> String {
        self.settings = self.store.load();
        let ceiling = crate::screens::settings::rows::bitrate_ceiling_kbps(self.device.platform);
        self.settings.bitrate_kbps = kbps.min(ceiling);
        self.store.save(&self.settings);
        let rate = pf_l10n::common::common_mbits(self.settings.bitrate_kbps / 1_000);
        pf_l10n::client::speedtest_applied_default(rate)
    }

    /// A screen's connect. A sleeping host that OK wakes ([`HostRow::wakes_on_ok`]) is woken
    /// first, and `intent` waits for it. A picked profile's host has just listed it, so it is
    /// awake whatever its row still says.
    fn connect_awake(&mut self, intent: ConnectIntent) {
        let asleep = (self.hosts.iter())
            .find(|h| !h.fp_hex.is_empty() && h.fp_hex == intent.fp_hex)
            .filter(|h| h.wakes_on_ok() && !intent.local && intent.seat.is_none())
            .map(|h| h.key.clone());
        let Some(key) = asleep else {
            return self.start_connect(intent);
        };
        self.send_cmd(ConsoleCmd::wake(&key, true));
        self.waking = Some(intent);
    }

    fn apply(&mut self, fx: Outbox) {
        for cmd in fx.cmds {
            if let ConsoleCmd::FetchProfiles { fp_hex, .. } = &cmd {
                self.console.take_profiles(fp_hex);
                self.profiles.ask(fp_hex);
            }
            self.send_cmd(cmd);
        }
        if let Some(text) = fx.toast {
            self.show_toast(text);
        }
        if let Some(text) = fx.copy {
            self.actions.push_back(OverlayAction::CopyText(text));
        }
        if let Some(action) = fx.action {
            self.actions.push_back(action);
        }
        let depth = self.stack.len();
        if let Some(intent) = fx.connect {
            match fx.unlock {
                Some(unlock) => self.dial(intent, Some(unlock)),
                None => self.connect_awake(intent),
            }
        }
        if let Some(tab) = fx.tab {
            self.switch_tab(tab);
        }
        match fx.nav {
            // The connect raised its password prompt over the screen that asked to leave.
            Some(Nav::Pop) if self.stack.len() > depth => {
                let prompt = self.stack.pop().expect("deeper than before");
                self.apply_nav(Nav::Replace(Box::new(prompt)));
            }
            Some(nav) => self.apply_nav(nav),
            None => {}
        }
        if fx.quit {
            self.actions.push_back(OverlayAction::Quit);
        }
        if fx.browse {
            let hosts = &self.hosts;
            let below = match self.stack.first_mut() {
                Some(Screen::Home(home)) => home.browse(hosts),
                _ => false,
            };
            if !below {
                self.switch_tab(Tab::Games);
            }
        }
        if let Some(host) = fx.shelf {
            self.show_shelf(&host);
        }
        if let Some(side) = fx.join {
            self.join_and_close(side);
        }
    }

    /// Spring for the next push/pop. Sampled at nav time so a mid-flight
    /// settings change cannot retune the in-progress transition.
    /// Reduced motion stays a spring (`REDUCED_NAV`); `render.rs` flattens
    /// geometry into the crossfade the setting promises.
    fn nav_spec(&self) -> crate::anim::SpringSpec {
        if self.reduce_motion() {
            REDUCED_NAV
        } else {
            springs::NAV
        }
    }

    fn begin_nav(&mut self, kind: NavKind, leaving: Option<Box<Screen>>) {
        self.motion = Motion::Nav {
            spring: Spring::rest(0.0),
            target: 1.0,
            kind,
            leaving,
        };
    }

    fn apply_nav(&mut self, nav: Nav) {
        match nav {
            Nav::Push(screen) => {
                self.stack.push(*screen);
                self.begin_nav(NavKind::Push, None);
            }
            Nav::Replace(screen) => {
                // Same push recipe, but the outgoing screen is dropped from
                // the stack. Carry it as `leaving`: a push paints `n - 2` as
                // the receding layer, and after pop that would be the parent
                // (host list flashing under an Edit push).
                let leaving = self.stack.pop().map(Box::new);
                self.stack.push(*screen);
                self.begin_nav(NavKind::Push, leaving);
            }
            Nav::Pop => {
                if self.stack.len() > 1 {
                    let leaving = self.stack.pop().expect("len > 1");
                    self.begin_nav(NavKind::Pop, Some(Box::new(leaving)));
                } else if !self.strip_focus {
                    // A root screen's Back lifts focus to its tab; the tab's Back asks.
                    self.strip_focus = true;
                } else {
                    self.ask_exit();
                }
            }
        }
    }

    /// Back on the tab strip. The same button backs out of every screen, so exit is a
    /// question, not a press. Where the device cannot quit the press does nothing, and a TV
    /// remote's Menu is the system's (`at_root`).
    fn ask_exit(&mut self) -> Option<MenuPulse> {
        if !self.device.can_quit() {
            return Some(MenuPulse::Boundary);
        }
        let exit = crate::screens::prompt::PromptScreen::exit();
        self.apply_nav(Nav::Push(Box::new(Screen::Prompt(exit))));
        Some(MenuPulse::Open)
    }

    /// In-flight spring position. `1.0` when there is no transition, so
    /// callers that compare against `NAV_INPUT_OPENS` treat idle as seated.
    fn nav_pos(&self) -> f64 {
        match &self.motion {
            Motion::None => 1.0,
            Motion::Nav { spring, .. } | Motion::Tab { spring, .. } => spring.pos,
        }
    }

    /// Back during a transition. `true` = the transition consumed it;
    /// the event must not reach the screens.
    fn nav_back(&mut self) -> bool {
        let Motion::Nav {
            spring,
            target,
            kind,
            ..
        } = &mut self.motion
        else {
            return false;
        };
        match *kind {
            // Retarget the same spring. Velocity carries; `finish_nav` pops
            // the entering screen at 0. Refused at the root: B there goes to the tab.
            NavKind::Push if *target == 1.0 && self.stack.len() > 1 => {
                *target = 0.0;
                true
            }
            // Already reversing. Letting this through would pop the parent
            // from under a screen still leaving.
            NavKind::Push if *target == 0.0 => true,
            NavKind::Push => false,
            // Held B: finish this pop's bookkeeping (stack is already
            // correct) and start the next one.
            NavKind::Pop => {
                let _ = spring;
                self.motion = Motion::None;
                self.apply_nav(Nav::Pop);
                true
            }
        }
    }

    /// Step the in-flight transition. `None` once settled; [`Self::finish_nav`]
    /// has then already run. Separate from `render` so tests can pass a `dt`
    /// wall-clock render would measure in microseconds.
    fn advance_nav(&mut self, dt: f64) -> Option<f64> {
        let spec = self.nav_spec();
        let p = match &mut self.motion {
            Motion::None => None,
            Motion::Nav { spring, target, .. } => {
                spring.step_spec(*target, spec, dt);
                spring.settle(*target, 0.001, 0.01);
                // `settle` snaps to rest, so inequality is exact — and the
                // only way out of Nav.
                (spring.pos != *target || spring.vel != 0.0).then_some(spring.pos)
            }
            Motion::Tab { spring, .. } => {
                spring.step_spec(1.0, spec, dt);
                spring.settle(1.0, 0.001, 0.01);
                (spring.pos != 1.0 || spring.vel != 0.0).then_some(spring.pos)
            }
        };
        if p.is_none() {
            self.finish_nav();
        }
        p
    }

    fn finish_nav(&mut self) {
        if let Motion::Nav {
            kind,
            target,
            leaving,
            ..
        } = &mut self.motion
        {
            // Reversed push never happened: pop its screen. Length-guarded
            // because the root must stay; `nav_back` already refuses there.
            if *kind == NavKind::Push && *target == 0.0 && self.stack.len() > 1 {
                self.stack.pop();
                // Reversed REPLACE restores what it swapped out. Undo means
                // the menu that was on glass, not the parent one level out.
                if let Some(back) = leaving.take() {
                    self.stack.push(*back);
                }
            }
        }
        // Dropping Nav drops a completed pop's `leaving` screen.
        self.motion = Motion::None;
    }

    /// Backdrop shader clock. Reduced motion freezes the phase; the colour
    /// is the picked palette and a still gradient is what an OLED can hold.
    /// Calm mix is not frozen — that tracks which screen is up.
    fn field_clock(&self, t: f64) -> f64 {
        if self.reduce_motion() {
            0.0
        } else {
            t
        }
    }

    fn draw_aurora(&self, canvas: &Canvas, w: f64, h: f64, t: f64, calm: f64) {
        let (t, detail) = (self.field_clock(t), self.field_detail());
        self.backdrop.draw(canvas, w, h, t, calm, detail);
    }

    fn field_detail(&self) -> backdrop::Detail {
        if self.device.platform.facts().cpu_drawn {
            backdrop::Detail::Still
        } else if self.ui.reduced_ui {
            backdrop::Detail::Reduced
        } else {
            backdrop::Detail::Full
        }
    }
}

/// What a press on a legend entry sends: the entries that name an action. Shoulders and
/// Adjust name a direction already under the pointer.
fn hint_event(key: crate::glyphs::HintKey) -> Option<MenuEvent> {
    use crate::glyphs::HintKey;
    match key {
        HintKey::Confirm => Some(MenuEvent::Confirm),
        HintKey::Back => Some(MenuEvent::Back),
        HintKey::Secondary => Some(MenuEvent::Secondary),
        HintKey::Tertiary => Some(MenuEvent::Tertiary),
        _ => None,
    }
}

/// Every glyph a title commonly has, split across the stand-in titles: the warm-up puts each
/// into the glyph atlas at the sizes and weights a shelf draws it, not on the first real visit.
const STAND_IN_GLYPHS: &str = "ABCDEFGHIJKLM NOPQRSTUVWXYZ abcdefghijklm nopqrstuvwxyz \
     0123456789 :'-.,!?&()/+ ®™©éèêëáàâäóòôöúùûüíìîïçñß ÉÀÖÜ–—’“”…";

/// The warm-up's library: a title of each shape a shelf draws, store badges, a running one and
/// launchers, so the programs and glyphs a loaded shelf needs are all asked for.
fn stand_in_games() -> Vec<crate::library::LibraryGame> {
    let glyphs: Vec<char> = STAND_IN_GLYPHS.chars().collect();
    let chunk = glyphs.len().div_ceil(12);
    let title = |i: usize| -> String {
        glyphs
            .chunks(chunk)
            .nth(i)
            .map_or_else(|| format!("Title {i}"), |c| c.iter().collect())
    };
    let game = |i: usize, store: &str, launcher: bool, icon: &str| crate::library::LibraryGame {
        id: format!("warm:{i}"),
        title: title(i),
        store: store.into(),
        launcher,
        icon: icon.into(),
        platform: Some("PC".into()),
        developer: None,
        year: None,
        genres: Vec::new(),
        stats: None,
        running: i == 1,
        endable: false,
        resumable: false,
        install: None,
        overrides: None,
    };
    let stores = ["steam", "lutris", "gog", "epic", "custom", "heroic"];
    let mut out: Vec<_> = (0..12)
        .map(|i| game(i, stores[i % stores.len()], false, ""))
        .collect();
    out.push(game(12, "steam", true, "steam"));
    out.push(game(13, "desktop", true, "desktop"));
    out
}

/// The paired, online host the warm-up tours with.
fn stand_in_host() -> HostRow {
    HostRow {
        key: "warm".into(),
        name: "Stand-in".into(),
        addr: "127.0.0.1".into(),
        port: 9777,
        fp_hex: "00".into(),
        paired: true,
        saved: true,
        online: true,
        mgmt_port: 9778,
        os: "linux".into(),
        ..Default::default()
    }
}

/// A cover the warm-up draws: a raster with mips, as a decoded poster is.
fn stand_in_poster() -> Option<Image> {
    let mut surface = skia_safe::surfaces::raster_n32_premul((300, 450))?;
    surface.canvas().clear(Color4f::new(0.4, 0.3, 0.6, 1.0));
    let image = surface.image_snapshot();
    image.with_default_mipmaps().or(Some(image))
}

#[cfg(test)]
mod tests;
