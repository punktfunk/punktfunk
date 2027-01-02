//! Console shell: the screen stack, shared chrome, and modal overlays.
//!
//! Screens draw content. This module owns push/pop, the pinned title, controller
//! chip, hint bar, toasts, and the connect and wake takeovers.
//!
//! A transition is one sprung 0→1 scalar; both layers composite through
//! `save_layer_alpha` so a screen fades as a unit. The backdrop crossfades when
//! the layers disagree (aurora ↔ form). Paint recipes live in `render.rs`.

use crate::anim::{springs, Spring};
use crate::core::connect::Connect;
use crate::core::games::{self, Games};
use crate::core::hold::{self, Launching};
use crate::core::order::{self, Order};
use crate::core::pair::{self, Pair};
use crate::core::status::{self, Status};
use crate::core::wake::{self, Wake};
use crate::core::{seat, Effect, Event, Events, Now, Stage, Timer};
pub(crate) use crate::core::{Takeover, ToastKind};
use crate::glyphs::GlyphStyle;
use crate::library::LibraryShared;
use crate::model::{
    BtAdapter, ConsoleBus, ConsoleCmd, ConsoleShared, HideAnswer, HostRow, PadSessionPhase,
    PadSessionStatus, PadTestState, PairPhase, PairStatus, ProfilesAnswer, SpeedPhase, SpeedStatus,
    WakeStatus,
};
use crate::platform::Platform;
#[cfg(test)]
use crate::pointer::DRAG_TICK_DP;
use crate::pointer::{Pointer, PointerKind, Touch};
use crate::render::ScopeKey;
use crate::screens::home::{self, HomeScreen};
use crate::screens::players::PadAction;
use crate::screens::{self, Bg, ConnectIntent, Ctx, Device, Nav, Outbox, Raw, Screen};
use crate::store::SettingsStore;
use crate::view::shell::{Hit, Picture, TrayBlur};
use anyhow::Result;
use pf_client_core::console::OverlayAction;
use pf_client_core::haptics::{Feel, Hands};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse, PadInfo};
use pf_client_core::menu_sound::{Font, Sink, Sound, Takes};
use pf_client_core::sides::Who;
use pf_client_core::start;
use pf_client_core::trust;
use skia_safe::{Canvas, Color4f, Image};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

pub(crate) mod backdrop;
pub(crate) mod connect;
mod overlays;
mod render;
mod sheets;
mod wait;

use backdrop::Backdrop;

/// Push/pop slide, design units. Named so a test can pin it; a paint-site
/// literal cannot.
const NAV_SLIDE_DP: f64 = 36.0;
/// Incoming start scale on a push. Just under 1 so the arrival is felt.
const NAV_ENTER_SCALE: f64 = 0.985;
/// Outgoing/revealed scale. Deeper than enter: the screen being left reads further away.
const NAV_EXIT_SCALE: f64 = 0.96;
/// Start scale of a title's page, which its picture fills. Over 1, so the picture never shows an edge.
const TITLE_ENTER_SCALE: f64 = 1.03;
/// Revealed-screen alpha at the start of a pop. Not 0: it was already behind the leaving screen.
const NAV_REVEAL_ALPHA: f64 = 0.4;
/// A page that leaves is as strong as what is left of its way to this power, so that little of it still
/// shows through the one that comes. Under Reduce Motion the two cross evenly.
const NAV_LEAVES_BY: f64 = 2.0;
/// Spring position at which non-Back input is accepted. Position, not elapsed time:
/// the question is whether the screen under the cursor is the one being aimed at.
const NAV_INPUT_OPENS: f64 = 0.85;
/// Chrome bands, design units: the bar above, the legend below.
pub(crate) const TOP_BAND: f64 = crate::theme::size::BAR_BAND;
pub(crate) const BOTTOM_BAND: f64 = crate::theme::size::LEGEND_BAND;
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

/// The parts of the bar beside its tabs that take focus, from the left ([`crate::view::kit::Bar`]).
const CHIPS: [&str; 3] = ["pads", "host", "person"];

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
    /// The id `console-vectors.json` pins.
    #[cfg(test)]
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
            Tab::Hosts => pf_l10n::console::console_tab_home(),
            Tab::Games => pf_l10n::console::console_tab_games(),
            // Labelled Controllers: the tab lists the connected pads.
            Tab::Players => pf_l10n::console::console_tab_controllers(),
            Tab::Settings => pf_l10n::client::hosts_tab_settings(),
        }
    }

    /// What a screen reader speaks for the focused tab.
    fn announcement(self) -> &'static str {
        match self {
            Tab::Hosts => pf_l10n::console::console_tab_home_a11y(),
            Tab::Games => pf_l10n::console::console_tab_games_a11y(),
            Tab::Players => pf_l10n::console::console_tab_controllers_a11y(),
            Tab::Settings => pf_l10n::console::console_tab_settings_a11y(),
        }
    }

    pub(crate) fn index(self) -> usize {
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
}

/// Seconds between the renewals of the controller search. The adapter ends a search 5 s after
/// its last renewal, so a console that stops renewing stops the search.
const SCAN_BEAT: f64 = 2.0;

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

pub(crate) struct Shell {
    /// `stack[0]` is [`Self::tab`]'s root.
    stack: Vec<Screen>,
    tab: Tab,
    /// The other tabs' roots, kept while another tab is up. Indexed by [`Tab::index`].
    parked: [Option<Screen>; TABS.len()],
    games: Games,
    /// Focus is in the bar over a root, not on the screen.
    strip_focus: bool,
    /// The pushed screen that focus went up from, into the bar over it.
    left_for_bar: Option<ScopeKey>,
    /// The sheet that a chip opened. It takes all input while it is up.
    sheet: Option<sheets::Open>,
    /// The shell moved focus to the strip because the root had nothing to focus. It goes
    /// back once the root has something, unless the strip is used meanwhile.
    strip_parked: bool,
    /// Focus targets the root placed when last painted; `None` until it paints.
    root_targets: Option<usize>,
    /// OK is down on a remote: whether the hold already fired.
    ok_down: Option<bool>,
    motion: Motion,
    console: ConsoleShared,
    library: LibraryShared,
    /// The shelf's reads of the host's status.
    status: Status,
    bus: ConsoleBus,
    actions: VecDeque<OverlayAction>,
    /// What is new in the slots the service and the host write.
    events: Events,
    settings: trust::Settings,
    store: Arc<dyn SettingsStore>,
    /// This device. The overlay corrects `av1_ok` and `native_mode` in place.
    pub(crate) device: crate::screens::Device,
    hosts: Vec<HostRow>,
    order: Order,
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
    /// The title that the takeover in front waits for.
    wait: Option<wait::Wait>,
    /// How far a takeover's field was up in the last frame drawn, 0 with none. The next
    /// phase of a connect starts from it.
    field_up: f64,
    /// The card of the takeover that was up last, without its keys, for as long as it fades out.
    parting_card: Option<overlays::Card>,
    /// The wake under way, with its card and the connect it is for ([`Self::connect_awake`]).
    wake: Wake,
    /// The pad session's takeover. [`Self::send_cmd`] seeds the shared slot with it. Dropping it ends
    /// the session.
    pad_session: Option<PadSessionStatus>,
    toast: Option<Toast>,
    /// Notices about controllers that wait for the toast in front to go: text and number.
    pad_toasts: VecDeque<(String, u8)>,
    pair: Pair,
    /// The field behind every screen and takeover.
    backdrop: Rc<RefCell<Backdrop>>,
    /// The console's tree, how far the trays reach in it past the shell's bands, px, and how they
    /// blur.
    picture: Picture,
    reach: Rc<Cell<(f32, f32)>>,
    blur: Rc<Cell<TrayBlur>>,
    /// The screens that nothing leads back to, until they have left the picture.
    parting: Vec<Screen>,
    glyphs: GlyphStyle,
    /// The family of the pad in hand, as the host last named it.
    pub(crate) pad_kind: Option<punktfunk_core::config::GamepadPref>,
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
    /// Takes the menu's sounds. `None` on a host that plays none.
    sounds: Option<Sink>,
    takes: Takes,
    /// The sound font of the input at hand, where a screen lets it be heard before it is picked.
    trying: Option<Font>,
    chip: Option<String>,
    /// The sides, once the host splits the screen ([`Self::set_sides`]): the hint tray offers
    /// the map and the board groups by side. `None` is a host with no sides.
    split: Option<crate::screens::map::Split>,
    /// The map, open over this console for the person who asked.
    map: Option<crate::screens::map::Map>,
    /// What the map asked for, oldest first, for the run loop ([`Self::take_map_action`]).
    map_actions: VecDeque<crate::screens::map::MapAction>,
    /// Who asked for the map, for the run loop ([`Self::map_asked`]).
    map_asked: Option<Who>,
    pads: Vec<PadInfo>,
    /// The notices the controller list gives.
    pad_watch: crate::screens::players::Watch,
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
            games: Games::default(),
            strip_focus: false,
            left_for_bar: None,
            sheet: None,
            strip_parked: false,
            root_targets: None,
            ok_down: None,
            motion: Motion::None,
            console,
            library,
            status: Status::default(),
            bus,
            actions: VecDeque::new(),
            events: Events::new(settings_seen),
            settings,
            store,
            device: opts.device,
            hosts: Vec::new(),
            order: Order::default(),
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
            wait: None,
            field_up: 0.0,
            parting_card: None,
            wake: Wake::default(),
            pad_session: None,
            toast: None,
            pad_toasts: VecDeque::new(),
            pair: Pair::default(),
            backdrop: Rc::new(RefCell::new(backdrop)),
            picture: Picture::default(),
            reach: Rc::default(),
            blur: Rc::default(),
            parting: Vec::new(),
            glyphs: GlyphStyle::Keyboard,
            pad_kind: None,
            input_source: None,
            hands: None,
            stepped: f64::NEG_INFINITY,
            feels: VecDeque::new(),
            sounds: None,
            takes: Takes::default(),
            trying: None,
            chip: None,
            split: None,
            map: None,
            map_actions: VecDeque::new(),
            map_asked: None,
            pads: Vec::new(),
            pad_watch: Default::default(),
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

    /// Drop GPU-backed offscreen backdrop caches before the presenter's `DirectContext` is
    /// destroyed during an in-place rebuild.
    #[cfg(all(any(target_os = "linux", windows), feature = "vulkan-overlay"))]
    pub(crate) fn release_gpu(&mut self) {
        self.backdrop.borrow_mut().release_gpu();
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
        self.events.restage();
        self.motion = Motion::None;
        self.backdrop.borrow_mut().bg_mix = match self.stack.last().expect("non-empty").background()
        {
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
            | SessionPhase::AwaitingApproval(_)
            | SessionPhase::LaunchRefused(_) => {}
        }
        match phase {
            SessionPhase::Connecting => {}
            SessionPhase::AwaitingApproval(code) => {
                if !code.is_empty() {
                    self.device.code = Some(code.to_string());
                }
                self.session_awaiting_approval()
            }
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

    /// The time of day, ms since 1970, from the system each time: [`Self::t`] can stand still while the
    /// device sleeps. Under test it is as far past [`crate::screens::NOW_MS`] as `t` is.
    fn now_ms(&self) -> u64 {
        #[cfg(test)]
        return *crate::screens::NOW_MS + (self.t() * 1000.0) as u64;
        #[cfg(not(test))]
        system_ms()
    }

    /// Nothing to back out of: one screen, focus on its tab, no modal, no takeover, no map. A
    /// host whose Back belongs to the system when the console does not want it (tvOS's Menu)
    /// asks before it binds.
    pub(crate) fn at_root(&self) -> bool {
        self.stack.len() == 1
            && self.strip_focus
            && self.sheet.is_none()
            && self.takeover().is_none()
            && self.map.is_none()
    }

    /// The takeover that owns input. A service thread can raise the wake card under a connect, so that
    /// comes after it, and the pad session last.
    pub(crate) fn takeover(&self) -> Option<Takeover> {
        self.connect
            .takeover()
            .or(self.wake.card().map(|_| Takeover::Wake))
            .or(self.pad_session.as_ref().map(|_| Takeover::Controller))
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
        if self.on_bar() {
            return match self.on_chip() || self.sheet.is_some() {
                true => self.picture.spoken(),
                false => Some(self.tab.announcement().into()),
            };
        }
        let (ctx, screen) = self.ctx_and_top();
        screen.view().announcement(&ctx)
    }

    /// The top screen and a [`Ctx`] over the rest of the shell, borrowed apart.
    fn ctx_and_top(&mut self) -> (Ctx<'_>, &mut Screen) {
        let (t, now_ms) = (self.t(), self.now_ms());
        // Joined to the console's tree before its first input.
        let top = self.stack.last_mut().expect("non-empty stack");
        top.view_mut().join(self.picture.tree());
        let ctx = Ctx {
            hosts: &self.hosts,
            library: &self.library,
            console: &self.console,
            settings: &mut self.settings,
            store: &*self.store,
            pads: &self.pads,
            streaming: self.console.streaming(),
            bluetooth_off: self.console.bluetooth_off(),
            keyboard: self.console.keyboard(),
            device: &self.device,
            t,
            now_ms,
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
        self.hold_step(hold::Event::Focus(gained));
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

    /// Takes the place of the toast in front, and is up for its whole time. One that says a result
    /// plays it too.
    fn show_toast_kind(&mut self, text: String, kind: ToastKind) {
        match kind {
            ToastKind::Info => {}
            ToastKind::Success => self.cue(MenuPulse::Success),
            ToastKind::Error => self.cue(MenuPulse::Fail),
        }
        let at = self.t();
        self.events
            .arm(Timer::Toast, at + crate::theme::fade::NOTICE_LIFE);
        self.toast = Some(Toast {
            text,
            at,
            kind,
            tag: None,
        });
    }

    /// A notice about a controller, led by its player number's tag where it has one.
    fn show_pad_toast(&mut self, text: String, number: Option<u8>) {
        self.show_toast(text);
        if let Some(toast) = &mut self.toast {
            toast.tag = number;
        }
    }

    /// Acts on what is new: what the service and the host left since the last call, and the
    /// deadlines that have come. Every frame and every input begins with it, and a host that draws
    /// no frame (a title playing here) calls it on its own. An event is handled the same whoever
    /// called.
    pub(crate) fn sync(&mut self) {
        let mut events = std::mem::take(&mut self.events);
        let scans = |adapter| self.scans(adapter);
        let asked = self.profiles.asked();
        let wanted = |fp: &str| self.waits_on_profiles(fp) || asked.iter().any(|f| f == fp);
        events.sync(&self.now(), scans, wanted);
        self.events = events;
        // The order is the queue's, and it matters: hosts before what names one, a failed wake
        // before the list its seat waits for, a slot before a deadline, so an answer beats its limit,
        // and the stage last, so that the frame after this call shows what the events led to.
        while let Some(event) = self.events.next(self.t(), self.stage()) {
            self.on(event);
        }
    }

    /// The shell as [`Events::sync`] reads the slots for it. The raw test follows the test
    /// screen or a shortcut being recorded, whatever took it off the top.
    fn now(&self) -> Now<'_> {
        let top = self.stack.last();
        let testing = match top {
            Some(Screen::InputTest(test)) => Some(Some(test.pad.as_str())),
            Some(Screen::ShortcutRow(row)) if row.recording() => Some(None),
            _ => None,
        };
        let hidden = match top {
            Some(Screen::Library(l)) => l.hidden_profile().map(|p| (l.host_fp_hex(), p)),
            _ => None,
        };
        Now {
            console: &self.console,
            library: &self.library,
            store: &*self.store,
            settings: &self.settings,
            testing: testing.filter(|_| !self.in_stream),
            ordering: matches!(top, Some(Screen::ChangeOrder(_))) && !self.in_stream,
            readings: testing.is_some(),
            licenses: matches!(top, Some(Screen::Licenses(l)) if l.waiting()),
            shelf: top.is_some_and(|s| s.shelf().is_some()) && !self.launch_asks(),
            unlisted: match &self.connect {
                Connect::Connecting(c) => c.unlisted.as_ref().map(|host| host.id.as_str()),
                _ => None,
            },
            title: (self.connect.asks_after()).map(|l| (l.host.id.as_str(), l.local)),
            hidden,
        }
    }

    fn stage(&self) -> Stage {
        Stage {
            home: matches!(self.stack.as_slice(), [Screen::Home(_)]),
            games: matches!(self.stack.as_slice(), [Screen::Library(_)]),
            dialing: self.dialing(),
            unsettled: self.wants_home_games()
                || self.wants_games().is_some()
                || self.focus_goes().is_some()
                || self.pad_toast_due(),
        }
    }

    fn on(&mut self, event: Event) {
        match event {
            Event::Settings(settings) => self.settings = *settings,
            Event::Look => self.backdrop.borrow_mut().sync(&self.settings),
            Event::Hosts(hosts) => {
                let left = self.shelf_among(&self.hosts) && !self.shelf_among(&hosts);
                self.hosts = hosts;
                self.keep_picks();
                home::arrange(&mut self.hosts, &self.settings);
                // Games needs a host.
                if left && self.host_in_use().is_none() && !self.dialing() {
                    self.switch_tab(Tab::Hosts);
                }
                self.catch_up();
                self.ask_who_plays();
                self.ask_pictures();
            }
            Event::Notice { text, done } => {
                match done {
                    Some(true) => self.cue(MenuPulse::Success),
                    Some(false) => self.cue(MenuPulse::Fail),
                    None => {}
                }
                self.show_toast(text);
            }
            Event::DeviceCode(code) => self.device.code = Some(code).filter(|c| !c.is_empty()),
            Event::Update(update) => self.device.update = Some(*update),
            Event::Testing { on, pad } => {
                self.events.clear(Timer::TestLeave);
                self.bus.send(ConsoleCmd::PadTest { on, pad });
            }
            Event::Ordering(on) => self.order_step(order::Event::Shown(on)),
            Event::Scan(true) => self.beat_scan(),
            Event::Scan(false) => {
                self.events.clear(Timer::ScanBeat);
                self.bus.send(PadAction::ScanStop.command(""));
            }
            Event::PadTest(read) => self.feed_pad(read),
            Event::Licenses(notices) => {
                let mut fx = Outbox::default();
                if let (mut ctx, Screen::Licenses(l)) = self.ctx_and_top() {
                    l.tell(crate::screens::licenses::Loaded(notices), &mut ctx, &mut fx);
                }
                self.apply(fx);
            }
            Event::HiddenList(answer) => {
                if let Some(Screen::Library(l)) = self.stack.last_mut() {
                    l.set_hidden_list(answer);
                }
            }
            Event::Hide(answer) => self.apply_hide(answer),
            Event::Avatar { url, bytes } => crate::widgets::avatar::offer_picture(url, bytes),
            Event::Pair(answer) => self.paired(answer),
            Event::Wake(card) => self.wake_step(wake::Event::Slot(card)),
            // The page reads the slot itself.
            Event::Speed(speed) => {
                let shows = matches!(self.stack.last(), Some(Screen::SpeedTest(_)));
                if let Some(cue) = speed_cue(&speed).filter(|_| shows) {
                    self.cue(cue);
                }
            }
            Event::PadSession(pad) => self.pad_session = pad,
            Event::Woken { fp, id, answer } => {
                self.seat_step(seat::Event::Woken { fp, id, answer });
            }
            Event::Profiles { fp, answer } => self.learn_profiles(&fp, answer),
            Event::Stage => {
                self.pair_moved();
                self.home_games();
                self.games_moved();
                self.settle_focus();
                if self.pad_toast_due() {
                    self.next_pad_toast();
                }
            }
            Event::TitleListed(game) => self.hold_listed(&game),
            Event::LaunchRefused(why) => self.hold_step(hold::Event::Refused(why)),
            Event::FirstPicture => self.first_picture(),
            Event::LocalLaunch(answer) => self.hold_step(hold::Event::Local(answer)),
            Event::TitleStatus(read) => self.hold_step(hold::Event::Status(read)),
            Event::Shelf => self.status_step(status::Event::Shelf),
            Event::Downloads(some) => self.status_step(status::Event::Downloads(some)),
            Event::Due(timer) => self.due(timer),
        }
    }

    fn due(&mut self, timer: Timer) {
        match timer {
            Timer::ScanBeat => self.beat_scan(),
            Timer::OkHold => {
                self.ok_down = Some(true);
                self.hold();
            }
            Timer::TestLeave => self.tell_test(None),
            Timer::OwnOrder => self.order_step(order::Event::OwnOver),
            Timer::AskCard => self.connect_step(connect::Event::CardDue),
            Timer::AskLimit => self.connect_step(connect::Event::Listed(None)),
            Timer::LaunchPoll
            | Timer::LaunchStall
            | Timer::LaunchNoLease
            | Timer::LaunchLimit
            | Timer::LauncherShown
            | Timer::LaunchGone => self.hold_step(hold::Event::Due(timer)),
            Timer::SeatPoll => self.seat_step(seat::Event::PollDue),
            Timer::StatusPoll => self.status_step(status::Event::RestOver),
            Timer::StatusEnd => self.status_step(status::Event::EndOver),
            Timer::Toast => self.toast = None,
        }
    }

    /// Does what a step decided, in the order it said it.
    fn carry_out(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            let order = matches!(self.stack.last(), Some(Screen::ChangeOrder(_)));
            match effect {
                Effect::Send(cmd) => self.send_cmd(cmd),
                Effect::After(timer, secs) => self.events.arm(timer, self.t() + secs),
                Effect::Toast(kind, text) => self.show_toast_kind(text, kind),
                Effect::ClosePair => self.apply_nav(Nav::Pop),
                Effect::Cue(pulse) => self.cue(pulse),
                Effect::PairFailed(why) => {
                    self.cue(MenuPulse::Fail);
                    if let (mut ctx, Screen::Pair(p)) = self.ctx_and_top() {
                        let failed = screens::pair::Msg::Failed(why);
                        p.tell(failed, &mut ctx, &mut Outbox::default());
                    }
                }
                Effect::OpenShelf(host) => {
                    let root = self.shelf_root(&host);
                    self.mount(Tab::Games, root);
                }
                Effect::RenewShelf(host) => self.renew_shelf(&host),
                Effect::PutWake(card) => self.console.put_wake(card),
                Effect::Connect(intent) => self.start_connect(*intent),
                Effect::Join(side) => self.join_side(side),
                Effect::Pick(pick) => self.open_picker(*pick),
                Effect::Seat(intent) => self.dial_when_seated(*intent),
                Effect::LastTry => self.retry = true,
                Effect::CancelDial => self.actions.push_back(OverlayAction::CancelConnect),
                Effect::ShowStream => self.show_stream(),
                Effect::ReadsFromNow => self.events.reads_from_now(&self.library),
                Effect::Dial(intent) => self.dial(*intent, None),
                Effect::Prompt(intent, error) => self.prompt_unlock(*intent, error),
                Effect::AskTakeOver(intent, body) => {
                    let ask = crate::screens::prompt::Question::take_over(*intent, &body);
                    let ask = crate::view::Hosted::of(ask);
                    self.apply_nav(Nav::Push(Box::new(Screen::Prompt(ask))));
                }
                Effect::DropSeatWake => self.events.drop_seat_wake(&self.console),
                Effect::DropProfiles(fp) => self.events.drop_profiles(&self.console, &fp),
                Effect::ShowOrder if !order => {
                    let order = crate::screens::change_order::ChangeOrderScreen;
                    self.push_screen(Screen::ChangeOrder(crate::view::Hosted::of(order)));
                }
                Effect::CloseOrder if order => self.apply_nav(Nav::Pop),
                // An input of this frame has done it already.
                Effect::ShowOrder | Effect::CloseOrder => {}
            }
        }
    }

    fn order_step(&mut self, event: order::Event) {
        let effects = order::step(&mut self.order, event);
        self.carry_out(effects);
    }

    /// The board's Add card is on screen and its search is worth renewing, with the adapter in
    /// this state.
    fn scans(&self, adapter: BtAdapter) -> bool {
        let board = self.stack.last().filter(|_| !self.in_stream);
        matches!(board, Some(Screen::Players(p)) if p.scan_wanted(adapter, self.t()))
    }

    fn status_step(&mut self, event: status::Event) {
        let read = self.shelf_read();
        let effects = status::step(&mut self.status, event, read);
        self.carry_out(effects);
    }

    /// A launch held or watched asks the host after its title already.
    fn launch_asks(&self) -> bool {
        matches!(self.connect, Connect::Launching(_) | Connect::Watching(_))
    }

    /// Asks after what the host of the shelf on top has up.
    fn shelf_read(&self) -> Option<ConsoleCmd> {
        let lib = self.stack.last().and_then(Screen::shelf);
        let (addr, mgmt, fp_hex) = lib.filter(|_| !self.launch_asks())?.host()?;
        Some(ConsoleCmd::RefreshRunning {
            addr: addr.to_string(),
            mgmt,
            fp_hex: fp_hex.to_string(),
        })
    }

    /// Has the top screen find again what it goes by among the hosts, before anything asks it. A
    /// screen under it does so once it is drawn.
    fn catch_up(&mut self) {
        let mut fx = Outbox::default();
        let (mut ctx, top) = self.ctx_and_top();
        top.view_mut().catch_up(&mut ctx, &mut fx);
        self.apply(fx);
    }

    /// Has the host go on searching for controllers, and again every [`SCAN_BEAT`] seconds.
    fn beat_scan(&mut self) {
        self.bus.send(PadAction::Scan.command(""));
        self.events.arm(Timer::ScanBeat, self.t() + SCAN_BEAT);
    }

    /// What the pad list of this frame says of Change order.
    fn follow_change_order(&mut self) {
        let on = self.pads.iter().any(|p| p.waits_on.is_some());
        let streams = self.in_stream;
        self.order_step(order::Event::Runs { on, streams });
    }

    /// A reading for the screen on top: the input test's, or a shortcut's that is recorded. The
    /// test leaves on a B held long enough, and a pad held still sends no other reading, so the
    /// end of that hold is a deadline of its own.
    fn feed_pad(&mut self, read: PadTestState) {
        if let (mut ctx, Screen::ShortcutRow(row)) = self.ctx_and_top() {
            let mut fx = Outbox::default();
            row.pad_test(&read, &mut ctx, &mut fx);
            return self.apply(fx);
        }
        let b = read.leave || read.held.iter().any(|b| b == "B");
        if !b {
            self.events.clear(Timer::TestLeave);
        } else if !self.events.armed(Timer::TestLeave) {
            // A millisecond over: the test compares the times itself, and has to find it past.
            let at = self.t() + crate::screens::input_test::HOLD_TO_LEAVE + 0.001;
            self.events.arm(Timer::TestLeave, at);
        }
        self.tell_test(Some(read));
    }

    /// Tells the input test on top the time, with the reading that came, if one did.
    fn tell_test(&mut self, read: Option<PadTestState>) {
        let mut fx = Outbox::default();
        if let (mut ctx, Screen::InputTest(test)) = self.ctx_and_top() {
            let frame = crate::screens::input_test::Frame(read);
            test.tell(frame, &mut ctx, &mut fx);
        }
        self.apply(fx);
    }

    /// A host's list of profiles goes into the book, and to whoever waits for it: the screen on
    /// top first, then a connect. The list may show pictures nobody has asked for yet.
    fn learn_profiles(&mut self, fp: &str, answer: ProfilesAnswer) {
        self.profiles.learn(fp, &answer);
        self.ask_pictures();
        match self.stack.last() {
            Some(Screen::Profiles(p)) if p.waiting() && p.fp_hex() == fp => {
                let mut fx = Outbox::default();
                if let (mut ctx, Screen::Profiles(p)) = self.ctx_and_top() {
                    let answer = crate::screens::profiles::Msg::Answer(answer);
                    p.tell(answer, &mut ctx, &mut fx);
                }
                self.apply(fx);
            }
            _ if !self.waits_on_profiles(fp) => {}
            _ if self.connect.asking().is_some() => {
                self.connect_step(connect::Event::Listed(Some(answer)));
            }
            _ => self.seat_step(seat::Event::Listed(answer)),
        }
    }

    /// What the host made of one hide or show: its line as a toast, and where it took it,
    /// the title leaves that shelf or comes back to it, and leaves a hidden shelf it was on.
    fn apply_hide(&mut self, a: HideAnswer) {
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

    /// A pairing ended. Its answer reaches the Pair screen on top only when that screen sent the
    /// request. A list that waited for this host's pairing is asked for again.
    fn paired(&mut self, answer: PairStatus) {
        let req = &answer.req;
        let asked = matches!(self.stack.last(), Some(Screen::Pair(p)) if p.sent(req));
        let waiting = Events::wants_pairing(&self.library);
        let refetch = (self.hosts.iter()).find(|h| {
            let paired = matches!(&answer.phase, PairPhase::Paired { key } if *key == h.key);
            paired && waiting.as_ref() == Some(&h.fp_hex)
        });
        let refetch = refetch.map(ConsoleCmd::fetch_library);
        self.pair_step(match answer.phase {
            PairPhase::Idle | PairPhase::Busy => return,
            PairPhase::Failed(why) => pair::Event::Failed { why, asked },
            PairPhase::Paired { key } => pair::Event::Paired {
                name: (self.hosts.iter())
                    .find(|h| h.key == key)
                    .map(|h| h.name.clone()),
                default: self.pairing_made_the_default(&key),
                key,
                asked,
            },
        });
        self.pair_moved();
        if let Some(fetch) = refetch {
            self.send_cmd(fetch);
        }
    }

    fn pair_moved(&mut self) {
        let row = (self.pair.opening()).and_then(|key| self.hosts.iter().find(|h| h.key == key));
        let row = row.cloned().map(Box::new);
        let home = matches!(self.stack.as_slice(), [Screen::Home(_)]);
        self.pair_step(pair::Event::Moved { home, row });
    }

    fn pair_step(&mut self, event: pair::Event) {
        let effects = pair::step(&mut self.pair, event);
        self.carry_out(effects);
    }

    fn wake_step(&mut self, event: wake::Event) {
        let effects = wake::step(&mut self.wake, event, &self.hosts);
        self.carry_out(effects);
    }

    /// Where focus goes on its own: to the tab strip (`true`) over a root with nothing to focus, and
    /// back once that has something, unless the strip was used meanwhile.
    fn focus_goes(&self) -> Option<bool> {
        match self.root_targets.filter(|_| self.stack.len() == 1)? {
            0 => (!self.strip_focus).then_some(true),
            _ => self.strip_parked.then_some(false),
        }
    }

    fn settle_focus(&mut self) {
        if let Some(strip) = self.focus_goes() {
            if strip {
                self.enter_bar();
            }
            (self.strip_focus, self.strip_parked) = (strip, strip);
        }
    }

    /// Home is up without the titles of the host in use, and no connect is.
    fn wants_home_games(&self) -> bool {
        let Some(Screen::Home(home)) = self.stack.last() else {
            return false;
        };
        !self.dialing()
            && home
                .wants(
                    &self.hosts,
                    &self.settings,
                    self.split.as_ref(),
                    &self.library,
                )
                .is_some()
    }

    /// Fetches those titles, and asks who plays there.
    fn home_games(&mut self) {
        if self.dialing() {
            return;
        }
        let (mut ctx, Screen::Home(home)) = self.ctx_and_top() else {
            return;
        };
        let mut fx = Outbox::default();
        home.tell(home::Msg::Fetch, &mut ctx, &mut fx);
        let host = home::in_use(ctx.hosts, ctx.settings, ctx.split);
        let asked = host.filter(|_| !fx.cmds.is_empty());
        let Some(host) = asked.cloned() else {
            return;
        };
        self.apply(fx);
        self.ask_profiles(&host);
    }

    /// The host whose shelf the Games root is stands among `hosts`. So it does without such a root.
    fn shelf_among(&self, hosts: &[HostRow]) -> bool {
        match self.stack.first() {
            Some(Screen::Library(l)) => hosts.iter().any(|h| h.fp_hex == l.host_fp_hex()),
            _ => true,
        }
    }

    fn games_moved(&mut self) {
        let titles = |s: &Screen| matches!(s, Screen::Library(_));
        let other = match self.stack.as_slice() {
            [Screen::Library(l), over @ ..] if over.iter().all(titles) => {
                match self.hosts.iter().find(|h| h.key == l.host_key()) {
                    Some(row) => Some(row).filter(|h| !l.shelf_of(h)),
                    // Its host was removed.
                    None if !self.shelf_among(&self.hosts) => self.host_in_use(),
                    None => None,
                }
            }
            _ => None,
        };
        let other = other.cloned().map(Box::new);
        let dialing = self.dialing();
        self.games_step(games::Event::Moved { other, dialing });
        if let Some(host) = self.wants_games().cloned() {
            self.fetch_games(&host);
            if let Some(Screen::Library(l)) = self.stack.first_mut() {
                l.asked(&host);
            }
        }
    }

    /// The host of the Games root on top, where its titles are to be fetched: it slept when the root was
    /// built, or nobody had asked it yet. No connect is up.
    fn wants_games(&self) -> Option<&HostRow> {
        let [Screen::Library(l)] = self.stack.as_slice() else {
            return None;
        };
        let host = self.hosts.iter().find(|h| h.key == l.host_key())?;
        (!self.dialing() && l.wants(host, &self.library)).then_some(host)
    }

    fn games_step(&mut self, event: games::Event) {
        let effects = games::step(&mut self.games, event);
        self.carry_out(effects);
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

    /// Focus is in the bar.
    fn on_bar(&self) -> bool {
        let top = self.stack.last().map(|s| s.view().scope());
        match self.stack.len() {
            1 => self.strip_focus,
            _ => self.left_for_bar.is_some() && self.left_for_bar == top,
        }
    }

    /// Focus in the bar is on one of its chips and not on the tab.
    fn on_chip(&self) -> bool {
        let on = self.picture.on();
        on.is_some_and(|on| CHIPS.contains(&on.as_str()))
    }

    /// The page on top holds the bar ([`Screen::keeps_bar`]), or is a sheet over it.
    fn bar_held(&self) -> bool {
        (self.stack.last()).is_some_and(|s| s.keeps_bar() || s.is_sheet())
    }

    /// Focus goes up into the bar: to the tab over a root, else to a chip. `false` where the bar has
    /// nothing for it, or the page holds it.
    fn enter_bar(&mut self) -> bool {
        if self.bar_held() {
            return false;
        }
        if self.stack.len() == 1 {
            self.picture.go_to(&format!("tab {}", self.tab.index()));
            self.strip_focus = true;
            return true;
        }
        let there = (CHIPS.iter()).any(|chip| self.picture.go_to(chip));
        if there {
            self.left_for_bar = self.stack.last().map(|s| s.view().scope());
        }
        there
    }

    /// Focus goes down from the bar into the screen.
    fn leave_bar(&mut self) {
        (self.strip_focus, self.left_for_bar) = (false, None);
        if let Some(s) = self.stack.last_mut() {
            s.enter_from_top();
        }
    }

    /// The bar's share of a menu event: L1/R1 from anywhere but a text field and a sheet of the page, and
    /// all of them while it has focus. `None` leaves the event to the screen. Over a root with nothing to
    /// focus, Down stays in the bar and OK on the tab is the screen's. Back over a pushed screen is that
    /// screen's. While the page holds the bar, L1/R1 do nothing.
    fn bar_menu(&mut self, ev: MenuEvent) -> Option<Option<MenuPulse>> {
        let kept = (self.stack.last()).is_some_and(|s| s.view().editing() || s.view().has_sheet());
        match ev {
            MenuEvent::JumpBack | MenuEvent::JumpForward if self.bar_held() => return Some(None),
            MenuEvent::JumpBack if !kept => return Some(self.step_tab(-1)),
            MenuEvent::JumpForward if !kept => return Some(self.step_tab(1)),
            _ if !self.on_bar() => return None,
            _ => {}
        }
        self.strip_parked = false;
        let root = self.stack.len() == 1;
        let empty = root && self.root_targets == Some(0);
        if !self.on_chip() {
            match ev {
                MenuEvent::Move(MenuDir::Left) => return Some(self.step_tab(-1)),
                // Past the last tab are the chips.
                MenuEvent::Move(MenuDir::Right) => {
                    let last = self.tab.index() + 1 == TABS.len();
                    let chip = last && CHIPS.iter().any(|chip| self.picture.go_to(chip));
                    return Some(match chip {
                        true => Some(MenuPulse::Move),
                        false => self.step_tab(1),
                    });
                }
                MenuEvent::Confirm if empty => return None,
                MenuEvent::Confirm => {
                    self.leave_bar();
                    return Some(Some(MenuPulse::Move));
                }
                _ => {}
            }
        }
        match ev {
            MenuEvent::Back if root => return Some(self.ask_exit()),
            MenuEvent::Back => return None,
            MenuEvent::Move(_) | MenuEvent::Confirm => {}
            _ => return Some(None),
        }
        let (pulse, hit) = self.picture.menu(ev);
        if let Some(hit) = hit {
            return Some(self.bar_hit(hit, self.presses()));
        }
        if matches!(pulse, Some(MenuPulse::Move)) {
            return Some(pulse);
        }
        match ev {
            MenuEvent::Move(MenuDir::Down) if !empty => self.leave_bar(),
            // Before the first chip are the tabs.
            MenuEvent::Move(MenuDir::Left) if root && self.on_chip() => _ = self.enter_bar(),
            _ => return Some(pulse),
        }
        Some(Some(MenuPulse::Move))
    }

    /// OK of `who` on one of the bar's chips, or a click or a touch, which are the keyboard's. A held
    /// bar answers none of them.
    fn bar_hit(&mut self, hit: Hit, who: Who) -> Option<MenuPulse> {
        match hit {
            Hit::Pads if self.bar_held() => None,
            Hit::Pads => {
                self.map_asked = Some(who);
                Some(MenuPulse::Confirm)
            }
            Hit::Host => self.open_sheet(sheets::Open::Hosts(None)),
            Hit::Person => self.open_sheet(sheets::Open::People),
            Hit::Tab(_) | Hit::Key(_) | Hit::Sheet(_) => None,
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

    /// `root` becomes the stack; the current root parks and a pushed screen leaves for good.
    /// What it can focus is unknown until it paints.
    fn mount(&mut self, to: Tab, root: Screen) {
        self.parting.extend(self.stack.drain(1..));
        if let Some(Screen::Players(p)) = self.stack.first_mut() {
            p.state_mut().close_add();
        }
        self.parked[self.tab.index()] = self.stack.pop();
        self.stack.push(root);
        self.root_targets = None;
        let from = std::mem::replace(&mut self.tab, to);
        self.set_motion(Motion::Tab {
            spring: Spring::rest(0.0),
            from,
        });
    }

    /// `tab`'s parked root, or a fresh one. Games shows the host in use, and needs one.
    fn tab_root(&mut self, tab: Tab) -> Option<Screen> {
        let parked = self.parked[tab.index()].take();
        match tab {
            Tab::Hosts => Some(parked.unwrap_or_else(|| Screen::Home(HomeScreen::new()))),
            Tab::Players => Some(parked.unwrap_or_else(|| {
                let board = crate::screens::players::PlayersScreen::default();
                Screen::Players(crate::view::Hosted::of(board))
            })),
            Tab::Settings => Some(parked.unwrap_or_else(|| {
                let settings = crate::screens::settings::SettingsScreen::new(&*self.store);
                Screen::Settings(crate::view::Hosted::of(settings))
            })),
            Tab::Games => {
                let Some(host) = self.host_in_use().cloned() else {
                    self.parked[tab.index()] = parked;
                    return None;
                };
                let fetched = Events::fetched_host(&self.library);
                let shelf = |root: &Screen| match root {
                    Screen::Library(l) => l.shelf_of(&host),
                    _ => true,
                };
                match parked {
                    Some(root) if self.games.keeps(&host, shelf(&root), &fetched) => Some(root),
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
        let picture = std::mem::take(&mut self.picture);
        let strip_focus = std::mem::replace(&mut self.strip_focus, false);
        let games = std::mem::take(&mut self.games);
        let bus = std::mem::take(&mut self.bus);
        let library = std::mem::take(&mut self.library);
        let profiles = std::mem::take(&mut self.profiles);
        // A host embedding this shell ticks its model after the warm-up, so no host is known
        // yet: without a stand-in, Games and its shelf would never draw here.
        let hosts = std::mem::replace(&mut self.hosts, vec![stand_in_host()]);
        let seen = self.events.skip_hosts(&self.console);
        self.library
            .set_games(&Default::default(), stand_in_games());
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
        self.parting.clear();
        self.picture = picture;
        (self.strip_focus, self.bus, self.library) = (strip_focus, bus, library);
        self.profiles = profiles;
        self.games = games;
        // A list published meanwhile is still taken on the next sync.
        self.hosts = hosts;
        self.events.resume_hosts(seen);
    }

    /// Warm-up only: every shelf drawn or parked shows the stand-in cover, entrance over.
    fn warm_shelves(&mut self, poster: &Image) {
        for screen in self
            .stack
            .iter_mut()
            .chain(self.parked.iter_mut().flatten())
        {
            if let Some(games) = screen.games_mut() {
                games.warm(poster);
            }
        }
    }

    /// The host that the console is on ([`home::in_use`]).
    fn host_in_use(&self) -> Option<&HostRow> {
        home::in_use(&self.hosts, &self.settings, self.split.as_ref())
    }

    /// A fresh Games root for `host`, its fetch sent. A sleeping host is left alone: a fetch wakes it.
    fn shelf_root(&mut self, host: &HostRow) -> Screen {
        if !host.away() {
            self.fetch_games(host);
        }
        self.games_step(games::Event::Built(host.key.clone()));
        Screen::Library(crate::screens::library::LibraryScreen::new(host))
    }

    fn fetch_games(&mut self, host: &HostRow) {
        self.send_cmd(ConsoleCmd::fetch_library(host));
        self.ask_profiles(host);
    }

    /// The Games tab shows `host`'s games. Another tab's Games root is left to [`Self::tab_root`].
    fn show_shelf(&mut self, host: &HostRow) {
        if self.tab != Tab::Games {
            return;
        }
        if matches!(self.stack.first(), Some(Screen::Library(l)) if l.shelf_of(host)) {
            return;
        }
        self.renew_shelf(host);
    }

    /// The Games root is about `host` from here on. What stood over the old one was of its titles, and
    /// goes with them.
    fn renew_shelf(&mut self, host: &HostRow) {
        self.parting.extend(self.stack.drain(1..));
        self.stack[0] = self.shelf_root(host);
    }

    /// OK from a remote, both edges. A press acts on release; held [`HOLD_S`] it opens the
    /// focused card's menu, as Y does on a pad. In a text field the press types at once and
    /// never holds: the keyboard has no menu, and its Secondary closes the field.
    pub(crate) fn ok(&mut self, down: bool) -> Option<MenuPulse> {
        self.last_input = Instant::now();
        if self.editing() {
            self.let_ok_go();
            return down.then(|| self.handle_menu(MenuEvent::Confirm)).flatten();
        }
        if down {
            // A fresh press restarts the hold, so a lost release cannot strand it.
            self.ok_down = Some(false);
            self.events.arm(Timer::OkHold, self.t() + HOLD_S);
            self.dip();
            return None;
        }
        match self.let_ok_go() {
            Some(false) => self.menu_event(MenuEvent::Confirm),
            _ => None,
        }
    }

    /// The pulse a hand may feel: none while Controller rumble is off.
    pub(crate) fn felt(&self, pulse: Option<MenuPulse>) -> Option<MenuPulse> {
        pulse.filter(|_| self.settings.pad_rumble)
    }

    /// Takes the menu's sounds from here on. The Customize screen then offers the fonts.
    pub(crate) fn play_sounds_on(&mut self, sink: Sink) {
        self.sounds = Some(sink);
        self.device.menu_sounds = true;
    }

    /// Plays `cue` in the font in force, or in the one being tried, and says which. A stream
    /// has the output to itself.
    fn sound(&mut self, cue: MenuPulse, gain: f32) -> Font {
        let Some(sink) = &self.sounds else {
            return Font::Original;
        };
        let stored = || Font::of(&self.settings.menu_sounds);
        let font = self.trying.unwrap_or_else(stored);
        let screen = self.tab.index() + self.stack.len() - 1;
        let clip = self.takes.clip(cue, screen);
        match font {
            _ if self.in_stream => {}
            // The controller's own speaker plays it, from the cue's feel.
            Font::Original => {}
            Font::Click => sink(Sound::Tick { cue, gain }),
            _ => sink(Sound::Play { font, clip, gain }),
        }
        font
    }

    /// The stream shows from here on, and what still rings of the menu fades.
    fn enter_stream(&mut self) {
        self.in_stream = true;
        self.wait = None;
        self.parting_card = None;
        self.picture.end_wait();
        if let Some(sink) = &self.sounds {
            sink(Sound::Hush);
        }
    }

    /// Every cue comes through here once: it is heard, and what comes back is `pulse` as the
    /// hands that acted feel it. `None` when what acted last has no actuator in a hand. `ev` is
    /// the event that raised it: a move left or right plays in that hand. A step [`REPEAT_S`]
    /// behind the last is a held direction's repeat and plays softer.
    pub(crate) fn feel(&mut self, pulse: MenuPulse, ev: Option<MenuEvent>) -> Option<Feel> {
        let dir = match ev {
            Some(MenuEvent::Move(dir)) => Some(dir),
            _ => None,
        };
        let pan = match dir {
            Some(MenuDir::Left) => -1.0,
            Some(MenuDir::Right) => 1.0,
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
        let font = self.sound(pulse, gain);
        Some(Feel {
            cue: self.felt(Some(pulse))?,
            hands: self.hands?,
            pan,
            gain,
            ticks: font == Font::Original,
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
        let Some(feel) = self.feel(pulse, None) else {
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
        if self.on_bar() {
            self.picture.press();
        } else if let Some(s) = self.stack.last_mut() {
            s.view_mut().press();
        }
    }

    /// OK is up again, and no hold can come of it: whether one already had.
    fn let_ok_go(&mut self) -> Option<bool> {
        self.events.clear(Timer::OkHold);
        self.ok_down.take()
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
        let depth = self.stack.len();
        let pulse = self.menu_event(ev);
        // X on a cover opens its title's page, and dips that cover as OK does.
        if ev == MenuEvent::Tertiary && self.stack.len() > depth {
            self.stack[depth - 1].view_mut().press();
        }
        pulse
    }

    /// [`Self::handle_menu`] without the dip.
    fn menu_event(&mut self, ev: MenuEvent) -> Option<MenuPulse> {
        self.last_input = Instant::now();
        self.trying = None;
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
        if self.sheet.is_some() {
            return self.sheet_menu(ev);
        }
        if let Some(pulse) = self.bar_menu(ev) {
            return pulse;
        }

        let mut fx = Outbox::default();
        let was_editing = self.editing();
        let pulse = {
            let (mut ctx, top) = self.ctx_and_top();
            top.view_mut().menu(ev, &mut ctx, &mut fx)
        };
        // Up that a screen bumps or leaves unanswered lands in the bar over it, but not from a sheet.
        let up = ev == MenuEvent::Move(MenuDir::Up)
            && matches!(pulse, Some(MenuPulse::Boundary) | None)
            && fx.nav.is_none()
            && !(self.stack.last()).is_some_and(|s| s.view().editing() || s.view().has_sheet());
        fx.cue = pulse;
        let pulse = self.apply_felt(fx, was_editing, ev == MenuEvent::Back);
        if up && self.enter_bar() {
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
    /// End game. A on the controller card turns the host's sound on or off, where that is
    /// offered; no controller sends it, because its buttons go to the host.
    fn takeover_menu(&mut self, t: Takeover, ev: MenuEvent) -> Option<MenuPulse> {
        match (t, ev) {
            (Takeover::Launching, MenuEvent::Confirm | MenuEvent::Back)
                if (self.connect.launching()).is_some_and(|l| l.leaves(ev == MenuEvent::Back)) =>
            {
                self.hold_step(hold::Event::Leave);
            }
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
            (
                Takeover::Launching | Takeover::Connecting | Takeover::Asking | Takeover::SeatWait,
                MenuEvent::Back,
            ) => {
                (self.dialed, self.retry) = (None, false);
                self.connect_step(connect::Event::Back);
            }
            (Takeover::Wake, MenuEvent::Back) => self.wake_step(wake::Event::Back),
            (Takeover::Wake, MenuEvent::Confirm) => {
                let w = self.wake.card().filter(|w| w.timed_out)?;
                let again = ConsoleCmd::wake(&w.key, w.then_connect);
                self.send_cmd(again);
            }
            (Takeover::Controller, MenuEvent::Back) => self.close_pad_session(),
            (Takeover::Controller, MenuEvent::Confirm) => {
                let on = self.console.flip_pad_session_sound()?;
                self.pad_session.as_mut()?.sound = Some(on);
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
        self.trying = None;
        self.sync();
        // Surface pixels → last frame's safe-area space.
        let p = Pointer {
            x: p.x - f64::from(self.last_insets.0),
            y: p.y - f64::from(self.last_insets.1),
            kind: p.kind,
        };
        if let Some(map) = &mut self.map {
            let action = map.point(p);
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
                let ev = match self.picture.pointer(p).1 {
                    Some(Hit::Key(key)) => hint_event(key),
                    _ => None,
                };
                if let Some(ev) = ev.or_else(|| self.card().and_then(|(_, c)| c.tap)) {
                    self.tap(ev);
                }
            }
            return true;
        }
        if self.sheet.is_some() {
            self.sheet_pointer(p);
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
            // The screen's, or else the pad's Secondary on whatever the finger rests on: hover
            // it, then press.
            PointerKind::LongPress => {
                if self.raw(Raw::Finger(p)) {
                    return true;
                }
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
                return self.raw(Raw::Finger(p));
            }
            _ => {}
        }
        let (taken, hit) = self.picture.pointer(p);
        // What a sheet lies over takes no press: that is for the sheet, as one beside its card.
        let over = self.stack.last().is_some_and(Screen::is_sheet);
        let (taken, hit) = match hit {
            hit @ Some(Hit::Key(_)) => (taken, hit),
            _ if over => (false, None),
            hit => (taken, hit),
        };
        match hit {
            // Under a toast the bar has left.
            Some(Hit::Key(_)) if self.toast_on_bar(self.t()) > 0.999 => {}
            Some(Hit::Key(key)) => {
                if let Some(ev) = hint_event(key) {
                    self.tap(ev);
                }
                if key == crate::glyphs::HintKey::Menu {
                    self.map_asked = Some(Who::Keyboard);
                }
                return true;
            }
            Some(hit @ (Hit::Pads | Hit::Host | Hit::Person)) => {
                if let Some(pulse) = self.bar_hit(hit, Who::Keyboard) {
                    self.cue(pulse);
                }
                return true;
            }
            Some(Hit::Sheet(_)) => return true,
            Some(Hit::Tab(tab)) => {
                self.strip_focus = false;
                if self.switch_tab(tab) {
                    self.cue(MenuPulse::Tab);
                }
                return true;
            }
            None if taken => return true,
            None => {}
        }
        if !p.press() {
            return self.screen_pointer(p);
        }
        // A press takes focus out of the bar, but not from under a sheet: that is for the sheet.
        if !over {
            (self.strip_focus, self.left_for_bar) = (false, None);
        }
        let depth = self.stack.len();
        let used = self.screen_pointer(p);
        // A tap dips what it landed on, unless it opened a screen over it.
        if self.stack.len() == depth && matches!(self.motion, Motion::None) {
            self.dip();
        }
        used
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

    /// The top screen's turn at any other input.
    fn raw(&mut self, input: Raw) -> bool {
        let mut fx = Outbox::default();
        let taken = {
            let (mut ctx, top) = self.ctx_and_top();
            top.raw(input, &mut ctx, &mut fx)
        };
        self.apply(fx);
        taken
    }

    /// A pad's event as the pad's letters mean it. A pad whose A is east sends Back for its A
    /// and Tertiary for its X, so each pair trades places.
    pub(crate) fn by_letters(&self, ev: MenuEvent) -> MenuEvent {
        let kind = self.pad_kind;
        let east = kind.is_some_and(|kind| GlyphStyle::from_pref(Some(kind)).a_is_east());
        match ev {
            MenuEvent::Confirm if east => MenuEvent::Back,
            MenuEvent::Back if east => MenuEvent::Confirm,
            MenuEvent::Secondary if east => MenuEvent::Tertiary,
            MenuEvent::Tertiary if east => MenuEvent::Secondary,
            ev => ev,
        }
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
        // What the field leaves goes on: arrows still drive the OSK grid.
        if editing && self.raw(Raw::Key(key)) {
            return true;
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
        if let Some(pulse) = self.handle_menu(ev) {
            self.feel(pulse, Some(ev)); // heard; no hands to feel it
        }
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
        let mut split = crate::screens::map::Split::of(sides, this, plays);
        if let Some(map) = &mut self.map {
            map.update(sides, &split);
        }
        if let Some(old) = self.split.as_ref().filter(|_| !self.in_stream) {
            for n in crate::screens::map::landed(old, &split, &self.pads) {
                let text = pf_l10n::console::console_side_moved_here(n);
                self.pad_toasts.push_back((text, n));
            }
        }
        split.picks = self.split.as_mut().and_then(|old| old.picks.take());
        if !split.stores() {
            split.picks.get_or_insert_default();
        }
        self.split = Some(split);
        self.keep_picks();
        if self.toast.is_none() {
            self.next_pad_toast();
        }
    }

    /// A notice about a controller waits, and no toast is in front. While this console draws no
    /// frame it goes on waiting: nobody would see it.
    fn pad_toast_due(&self) -> bool {
        let drawn = !self.in_stream && !self.playing_here();
        drawn && self.toast.is_none() && !self.pad_toasts.is_empty()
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

    /// Who asked for the map since the last call, by OK on the chip, or by a click or a touch
    /// there or on the hint tray's ☰: the run loop opens it for them.
    pub(crate) fn map_asked(&mut self) -> Option<Who> {
        self.map_asked.take()
    }

    /// Whose menu events these are: the controller's that acted last, else any that is in use,
    /// while a controller sends them.
    fn presses(&self) -> Who {
        let pad = self.input_source == Some(crate::console::InputSource::Pad);
        let in_use = |p: &&PadInfo| pad && p.number.is_some() && p.held.is_none();
        let used = self.pads.iter().filter(in_use);
        let acts = used.max_by_key(|p| p.acting);
        acts.and_then(|p| p.id.parse().ok())
            .map_or(Who::Keyboard, Who::Pad)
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
        if self.editing() {
            self.raw(Raw::Text(text));
        }
    }

    /// An input method's text in progress, replacing the last: drawn in the open field and
    /// kept out of its value. Empty ends the composition. A password field never shows one.
    pub(crate) fn preedit(&mut self, text: &str) {
        self.last_input = Instant::now();
        self.preedit.clear();
        if self.edit_field().is_some_and(|f| !f.secure) {
            self.preedit.push_str(text);
            self.raw(Raw::Preedit(text));
        }
    }

    /// Send `cmd`, first opening the slot its answer lands in: an answer can come back before
    /// the next line runs. A `FetchLibrary`, `Wake`, `SpeedTest` or `PadSession` must come
    /// through here. A call for a host's seat names this side's profile there while the screen
    /// is split, and a pick of who plays that this side keeps for itself is not sent.
    pub(crate) fn send_cmd(&mut self, mut cmd: ConsoleCmd) {
        if let ConsoleCmd::SetProfile { key, profile } = &cmd {
            if self.keep_person(key, profile) {
                return;
            }
        }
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
            ConsoleCmd::Wake {
                key,
                then_connect,
                req,
            } => {
                let row = self.hosts.iter().find(|h| &h.key == key);
                self.wake_step(wake::Event::Raise(WakeStatus {
                    req: req.clone(),
                    key: key.clone(),
                    name: row.map(|h| h.name.clone()).unwrap_or_default(),
                    seconds: 0,
                    timed_out: false,
                    online: false,
                    then_connect: *then_connect,
                }));
            }
            // The page that asks also empties the slot as it goes, so a report that comes after that
            // is dropped (`ConsoleShared::advance_speed`).
            ConsoleCmd::SpeedTest { key, host_name, .. } => {
                let status = SpeedStatus::new(key.clone(), host_name.clone());
                self.console.set_speed(Some(status));
            }
            // The service holds the pad session only while this slot names its request.
            ConsoleCmd::PadSession { req, host_name, .. } => {
                self.device.code = None;
                let status = PadSessionStatus {
                    req: req.clone(),
                    name: host_name.clone(),
                    phase: PadSessionPhase::Connecting,
                    sound: None,
                };
                self.console.put_pad_session(Some(status.clone()));
                self.pad_session = Some(status);
            }
            ConsoleCmd::RequestAccess { .. } => self.device.code = None,
            _ => {}
        }
        self.bus.send(cmd);
    }

    /// Leave the pad session, or cancel its dial: the takeover goes on both sides, and the
    /// service ends the session on the command, or when it sees the slot empty.
    pub(crate) fn close_pad_session(&mut self) {
        self.console.put_pad_session(None);
        if let Some(left) = self.pad_session.take() {
            self.bus.send(ConsoleCmd::LeavePadSession { req: left.req });
        }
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
        self.wake_step(wake::Event::Waits(Box::new(intent)));
    }

    fn apply(&mut self, fx: Outbox) {
        self.trying = fx.font.or(self.trying);
        for cmd in fx.cmds {
            if let ConsoleCmd::FetchProfiles { fp_hex, .. } = &cmd {
                self.events.drop_profiles(&self.console, fp_hex);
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
            self.switch_tab(Tab::Games);
        }
        if let Some(host) = fx.shelf {
            self.use_host(&host);
        }
        if let Some(side) = fx.join {
            self.join_and_close(side);
        }
    }

    /// Spring for the next push/pop. Sampled at nav time so a mid-flight
    /// settings change cannot retune the in-progress transition.
    /// Reduced motion stays a spring ([`springs::NAV_REDUCED`](crate::anim::springs::NAV_REDUCED)); `render.rs` flattens
    /// geometry into the crossfade the setting promises.
    fn nav_spec(&self) -> crate::anim::SpringSpec {
        if self.reduce_motion() {
            crate::anim::springs::NAV_REDUCED
        } else {
            springs::NAV
        }
    }

    fn begin_nav(&mut self, kind: NavKind, leaving: Option<Box<Screen>>) {
        self.set_motion(Motion::Nav {
            spring: Spring::rest(0.0),
            target: 1.0,
            kind,
            leaving,
        });
    }

    /// Another transition begins, or none is under way any more. The screen that the last one saw out
    /// goes on leaving beside it.
    fn set_motion(&mut self, motion: Motion) {
        if let Motion::Nav {
            leaving: Some(left),
            ..
        } = std::mem::replace(&mut self.motion, motion)
        {
            self.parting.push(*left);
        }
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
                    self.enter_bar();
                } else {
                    self.ask_exit();
                }
            }
        }
    }

    /// Back on the tab strip. The same button backs out of every screen, so exit is a
    /// question, not a press; where the device offers its power, exit is a row of that menu.
    /// Where the device cannot quit the press does nothing, and a TV remote's Menu is the
    /// system's (`at_root`).
    fn ask_exit(&mut self) -> Option<MenuPulse> {
        use crate::screens::{power::PowerMenu, prompt::Question};
        use crate::view::Hosted;
        if !self.device.can_quit() {
            return Some(MenuPulse::Boundary);
        }
        let actions = self.console.device_actions();
        let screen = if actions.is_empty() {
            Screen::Prompt(Hosted::of(Question::exit()))
        } else {
            let menu = PowerMenu::new(actions, &self.hosts, &self.settings, self.split.as_ref());
            Screen::Power(Hosted::of(menu))
        };
        self.apply_nav(Nav::Push(Box::new(screen)));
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
                self.set_motion(Motion::None);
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
                self.parting.extend(self.stack.pop());
                // Reversed REPLACE restores what it swapped out. Undo means
                // the menu that was on glass, not the parent one level out.
                if let Some(back) = leaving.take() {
                    self.stack.push(*back);
                }
            }
        }
        self.set_motion(Motion::None);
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

/// The system's time of day, ms since 1970.
pub(crate) fn system_ms() -> u64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as u64)
}

/// The result of a speed test. None while it still runs.
fn speed_cue(speed: &Option<SpeedStatus>) -> Option<MenuPulse> {
    match speed.as_ref()?.phase {
        SpeedPhase::Done { .. } => Some(MenuPulse::Success),
        SpeedPhase::Failed(_) => Some(MenuPulse::Fail),
        _ => None,
    }
}

/// What a press on a legend entry sends: the entries that name an action. Shoulders, Triggers
/// and Adjust name two directions, and the pointer has its own way to both.
fn hint_event(key: crate::glyphs::HintKey) -> Option<MenuEvent> {
    use crate::glyphs::HintKey;
    match key {
        HintKey::Confirm => Some(MenuEvent::Confirm),
        HintKey::Back => Some(MenuEvent::Back),
        HintKey::Secondary => Some(MenuEvent::Secondary),
        HintKey::Tertiary => Some(MenuEvent::Tertiary),
        HintKey::View => Some(MenuEvent::View),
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
        description: None,
        players: None,
        art: Default::default(),
        age_ratings: Vec::new(),
        stats: None,
        running: i == 1,
        endable: false,
        resumable: false,
        install: None,
        overrides: None,
        first_seen_unix_ms: None,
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
