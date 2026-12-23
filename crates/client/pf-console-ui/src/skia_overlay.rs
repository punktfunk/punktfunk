//! Skia overlay on the presenter's device: `DirectContext` over the shared
//! Vulkan handles, a two-slot offscreen ring (one frame in flight; the
//! presenter may still sample the previous image), and damage-driven redraws.
//!
//! Two personas on one `Overlay`: the console shell (home, library, settings,
//! pairing — redrawn every frame, at 30 Hz once idle) and stream chrome (stats OSD,
//! capture hint, auto-fading start banner).

use crate::console::{Console, ConsoleEntry, ConsoleHandles, FrameCost};
use crate::shell::{ConsoleOptions, Shell};
use crate::stream_chrome::{draw_hint_pill, draw_hud, draw_resize_scrim, Hud};
use crate::theme::Fonts;
use anyhow::{anyhow, Context as _, Result};
use ash::vk as avk;
use ash::vk::Handle as _;
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use pf_client_core::sides::{MapAction, Rect, SideId, Sides, Who};
use pf_client_core::trust::HudCorner;
use pf_presenter::overlay::{
    FrameCtx, HudLine, Overlay, OverlayAction, OverlayFrame, PointerInput, RingCommand, RingInput,
    SessionPhase, SharedDevice,
};
use skia_safe::gpu::vk as skvk;
use skia_safe::gpu::{self, DirectContext, SurfaceOrigin};
use skia_safe::Surface;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// An idle console redraws at most this often. 30 Hz keeps the aurora moving.
const IDLE_FRAME: Duration = Duration::from_nanos(1_000_000_000 / 30);

/// Long enough to read the exit hint; the last `BANNER_FADE_S` fade out.
const BANNER_S: f64 = 6.0;
const BANNER_FADE_S: f64 = 0.6;

/// Offscreen target. Skia owns the image (freed with the surface); we own the view.
struct Slot {
    surface: Surface,
    image: avk::Image,
    view: avk::ImageView,
    format: avk::Format,
    width: u32,
    height: u32,
    ten_bit: bool,
    /// What the last render drew, as [`OverlayFrame::rects`]: `None` until a HUD-only render.
    rects: Option<Arc<[avk::Rect2D]>>,
}

impl Slot {
    fn frame(&self) -> OverlayFrame {
        OverlayFrame {
            image: self.image,
            view: self.view,
            format: self.format,
            width: self.width,
            height: self.height,
            rects: self.rects.clone(),
        }
    }
}

/// Damage key for the current ring slot, without its texts ([`Drawn`]).
#[derive(PartialEq, Clone, Copy, Default)]
struct DrawnKey {
    width: u32,
    height: u32,
    /// The stats panel's corner (`HudCorner::ALL` index) and size in percent.
    stats_corner: u8,
    stats_pct: u16,
    /// The microphone's notice: muted, live, or none showing.
    mic_notice: Option<bool>,
    /// UI scale in percent. Text is identical across monitors, so scale must live in the key.
    scale_pct: u16,
    /// Banner alpha, quantized: a fade step redraws, a steady alpha does not.
    banner_step: u8,
    /// Resize spinner phase, quantized. Nonzero while in flight (forces per-frame redraw); `0` idle.
    resize_step: u16,
    /// Ring draw state (`0` = closed). Opening animates every frame; settled is free.
    ring: u64,
    /// The players' tags shown, one bit per number, and bit 0 while the side lost its last
    /// controller.
    players: u32,
    /// The tags' alpha, quantized as the banner's.
    tags_step: u8,
    /// The side's map is over the chrome. An open map redraws every frame, and the frame after
    /// it closes has to redraw too.
    map: bool,
}

impl DrawnKey {
    /// The chrome `c` of `ctx` over a part of `width`×`height` pixels.
    fn of(ctx: &FrameCtx, c: &Chrome, width: u32, height: u32) -> DrawnKey {
        // 1 %: fine enough that no real display scale rounds into another, coarse
        // enough that float noise on the same monitor cannot churn the damage gate.
        let scale = chrome_scale(ctx, c, height);
        DrawnKey {
            width,
            height,
            stats_corner: HudCorner::ALL
                .iter()
                .position(|c| *c == ctx.stats_corner)
                .unwrap_or(0) as u8,
            stats_pct: (ctx.stats_scale * 100.0).round() as u16,
            mic_notice: ctx.mic_notice,
            scale_pct: (scale * 100.0).round() as u16,
            banner_step: c.banner_step,
            resize_step: c.resize_step,
            ring: c.ring_key,
            players: c
                .tags
                .iter()
                .fold(u32::from(c.lost), |m, &n| m | 1 << n.min(31)),
            tags_step: (c.tags_alpha * 32.0).round() as u8,
            map: c.map,
        }
    }
}

/// What the current ring slot shows — re-render only when this changes. The texts are
/// compared with the next frame's before any of them is copied.
#[derive(Default)]
struct Drawn {
    key: DrawnKey,
    stats: Option<Vec<HudLine>>,
    hint: Option<String>,
    /// Chip text. Countdown ticks once a minute, so a still chip is free per frame.
    access: Option<String>,
    /// Access toast; occupies the hint pill's slot while up.
    notice: Option<String>,
    /// The speakers' mute badge: the sentence, or empty while none shows.
    audio_mute: String,
    /// The exit hint's words, which change when a pad comes or goes.
    banner: Option<String>,
    /// The held places and their seconds left.
    held: Vec<(u8, u32)>,
}

impl Drawn {
    /// The slot already shows `key` with `ctx`'s texts and the exit hint's `banner`.
    fn shows(&self, key: DrawnKey, ctx: &FrameCtx, banner: Option<&str>) -> bool {
        self.key == key
            && self.stats.as_deref() == ctx.stats
            && self.hint.as_deref() == ctx.hint
            && self.access.as_deref() == ctx.access
            && self.notice.as_deref() == ctx.notice
            && self.audio_mute == ctx.audio_mute.unwrap_or_default()
            && self.banner.as_deref() == banner
            && self.held == ctx.held
    }

    fn of(key: DrawnKey, ctx: &FrameCtx, banner: Option<&str>) -> Drawn {
        Drawn {
            key,
            stats: ctx.stats.map(<[HudLine]>::to_vec),
            hint: ctx.hint.map(str::to_owned),
            access: ctx.access.map(str::to_owned),
            notice: ctx.notice.map(str::to_owned),
            audio_mute: ctx.audio_mute.unwrap_or_default().to_owned(),
            banner: banner.map(str::to_owned),
            held: ctx.held.to_vec(),
        }
    }
}

/// One side's console and stream chrome.
struct Side {
    side: SideId,
    /// `--browse` shell. `None` for a plain `--connect` session.
    shell: Option<Shell>,
    /// Stream start; drives the start banner.
    streaming_since: Option<Instant>,
    banner_text: Option<String>,
    /// Resize-scrim start; spinner phase. `None` = `FrameCtx::resizing` was false last frame.
    resizing_since: Option<Instant>,
    /// In-stream quick-action ring (`design/touch-client-overlay.md`).
    ring: crate::ring::Ring,
    ring_drawn_at: Option<Instant>,
    /// The ring's finger, read the same way as the shell's.
    ring_touch: crate::pointer::Touch,
    /// Scale the ring last drew at; its touch slop and drag ticks grow with it.
    ring_k: f64,
    /// The players on this side, as its stream's chrome shows them while the window is split.
    roster: crate::roster::Roster,
    /// What this side's part of the split slot on glass shows, and where. `None` while that
    /// slot holds no part of this side.
    split_drawn: Option<(Rect, PartDrawn)>,
}

/// What one side's part of a split slot shows.
enum PartDrawn {
    /// The console, rendered at this instant.
    Console(Instant),
    /// The stream chrome, with its key and texts.
    Chrome(Drawn),
}

/// What one side's part asks to show this frame.
enum PartWants<'a> {
    /// The console; `idle` when no input moved it lately.
    Console { idle: bool },
    /// The stream chrome under `key`, with `ctx`'s texts and the exit hint's `banner`.
    Chrome {
        key: DrawnKey,
        ctx: &'a FrameCtx<'a>,
        banner: Option<&'a str>,
    },
}

/// A part at `part` that drew `drawn` already shows what it `wants` at `now`: the same
/// chrome, or an idle console drawn less than [`IDLE_FRAME`] ago.
fn part_shows(
    drawn: Option<&(Rect, PartDrawn)>,
    part: Rect,
    wants: &PartWants<'_>,
    now: Instant,
) -> bool {
    match (drawn, wants) {
        (Some((at, PartDrawn::Console(drew))), PartWants::Console { idle }) => {
            *at == part && *idle && now.duration_since(*drew) < IDLE_FRAME
        }
        (Some((at, PartDrawn::Chrome(d))), PartWants::Chrome { key, ctx, banner }) => {
            *at == part && d.shows(*key, ctx, *banner)
        }
        _ => false,
    }
}

pub struct SkiaOverlay {
    /// Set in `init`. After a failed init the run loop drops us, so mid-session this is `Some`.
    gpu: Option<Gpu>,
    slots: [Option<Slot>; 2],
    /// Slot of the last returned frame; the next render takes the other.
    current: usize,
    drawn: Drawn,
    /// The consoles' faces, which the stream chrome draws in too.
    fonts: Option<Fonts>,
    /// Every side's console and chrome; the window's first side comes first.
    sides: Vec<Side>,
    /// Builds the console of a side opened later. `None` for a plain `--connect` session.
    more: Option<MoreConsoles>,
    /// Last console render, for the idle rate. `None` once stream chrome took the slots.
    console_at: Option<Instant>,
    console_cost: FrameCost,
    /// The compact map across the window, and the controller it is open for.
    compact: Option<(u32, crate::Map)>,
    /// When the compact map last drew: its clock, as the ring keeps its own.
    compact_drawn_at: Option<Instant>,
}

/// What builds the console of a side opened later: the first console's handles, which give
/// each later console its own ([`ConsoleHandles::another`]), the options it starts with, and
/// the binary's hook that hears of a side's console coming (`Some`) or going (`None`).
struct MoreConsoles {
    handles: ConsoleHandles,
    options: Box<dyn Fn() -> ConsoleOptions>,
    register: Box<dyn FnMut(SideId, Option<ConsoleHandles>)>,
}

struct Gpu {
    device: ash::Device,
    queue_family_index: u32,
    context: DirectContext,
    /// Shared queue lock (`SharedDevice::queue_lock`). Skia submits on the presenter's
    /// graphics queue, which FFmpeg's decode prep also uses from the pump thread —
    /// every `flush*`/`submit` below holds this.
    queue_lock: std::sync::Arc<pf_client_core::video::QueueLock>,
    /// The device decodes AV1; a console built later shows it as one built at `init` does.
    av1_decode: bool,
    // Loader + instance dispatch must outlive DirectContext (fn pointers live in libvulkan).
    _entry: ash::Entry,
    _instance: ash::Instance,
}

impl SkiaOverlay {
    /// The window's first side, with stream chrome only.
    #[allow(clippy::new_without_default)]
    pub fn new() -> SkiaOverlay {
        SkiaOverlay {
            gpu: None,
            slots: [None, None],
            current: 0,
            drawn: Drawn::default(),
            fonts: None,
            sides: vec![Side::new(SideId::FIRST, None)],
            more: None,
            console_at: None,
            console_cost: FrameCost::default(),
            compact: None,
            compact_drawn_at: None,
        }
    }

    /// `--browse` overlay: full shell between streams, stream chrome during them.
    /// Returns the binary's handles (models + command bus).
    pub fn console(
        opts: ConsoleOptions,
        entry: ConsoleEntry,
    ) -> Result<(SkiaOverlay, ConsoleHandles)> {
        let handles = ConsoleHandles::new();
        let console = Console::new(opts, entry, &handles)?;
        let mut o = SkiaOverlay::new();
        let (mut shell, fonts) = console.into_parts();
        shell.pictures = true;
        o.sides[0].shell = Some(shell);
        o.fonts = Some(fonts);
        Ok((o, handles))
    }

    /// Give each side opened later a console of its own: handles from `first`, the first
    /// console's, options from `options`. `register` hears of each side's console as it
    /// comes, and with `None` as it goes.
    pub fn more_consoles(
        &mut self,
        first: &ConsoleHandles,
        options: impl Fn() -> ConsoleOptions + 'static,
        register: impl FnMut(SideId, Option<ConsoleHandles>) + 'static,
    ) {
        self.more = Some(MoreConsoles {
            handles: first.clone(),
            options: Box::new(options),
            register: Box::new(register),
        });
    }

    fn side(&self, side: SideId) -> Option<&Side> {
        self.sides.iter().find(|s| s.side == side)
    }

    fn side_mut(&mut self, side: SideId) -> Option<&mut Side> {
        self.sides.iter_mut().find(|s| s.side == side)
    }

    /// `side`'s console, when it has one.
    fn shell_mut(&mut self, side: SideId) -> Option<&mut Shell> {
        self.side_mut(side)?.shell.as_mut()
    }

    /// What each side streams, as its console dialed it.
    fn plays(&self) -> Vec<(SideId, Option<crate::Plays>)> {
        (self.sides.iter())
            .map(|s| (s.side, s.shell.as_ref().and_then(Shell::plays)))
            .collect()
    }
}

/// What side `side` streams, out of [`SkiaOverlay::plays`].
fn plays_of(plays: &[(SideId, Option<crate::Plays>)], side: SideId) -> Option<crate::Plays> {
    (plays.iter().find(|(s, _)| *s == side)).and_then(|(_, p)| p.clone())
}

impl MoreConsoles {
    /// A console for `side`, at home, on handles of its own. The binary hears of it first.
    fn console(&mut self, side: SideId, av1_decode: Option<bool>) -> Option<Shell> {
        let handles = self.handles.another();
        let home = vec![crate::screens::Screen::Home(
            crate::screens::home::HomeScreen::new(),
        )];
        let built = Shell::new(
            handles.console.clone(),
            handles.library.clone(),
            handles.bus.clone(),
            (self.options)(),
            home,
        );
        let mut shell = match built {
            Ok(shell) => shell,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "side console not built");
                return None;
            }
        };
        shell.pictures = true;
        if let Some(av1) = av1_decode {
            shell.device.av1_ok = av1;
        }
        (self.register)(side, Some(handles));
        Some(shell)
    }
}

/// What a side's stream chrome shows this frame, read before the damage gate.
struct Chrome {
    /// The console's map is open over the stream: the part redraws every frame.
    map: bool,
    banner_alpha: f64,
    banner_step: u8,
    resize_phase: Option<f64>,
    resize_step: u16,
    ring_key: u64,
    /// The players' tags at their alpha, and the loss of the last one: shown only while the
    /// window is split.
    tags: Vec<u8>,
    tags_alpha: f32,
    lost: bool,
    /// The person's interface size: the console's live setting, else the stream's.
    ui: f32,
}

/// The chrome's scale over a part `height` px tall: the frame's, the console's size for that
/// height under Game Mode, and the person's interface size.
fn chrome_scale(ctx: &FrameCtx, c: &Chrome, height: u32) -> f32 {
    let couch = ctx.game_mode.map_or(1.0, |steam| {
        crate::theme::scale_for(f64::from(height)) as f32 * steam
    });
    (ctx.scale * couch * c.ui).clamp(0.5, 4.0)
}

/// What the HUD of the chrome `c` shows of `ctx`.
fn hud_of<'a>(ctx: &FrameCtx<'a>, c: &'a Chrome) -> Hud<'a> {
    Hud {
        stats: ctx.stats,
        stats_corner: ctx.stats_corner,
        stats_scale: ctx.stats_scale,
        mic_notice: ctx.mic_notice,
        audio_mute: ctx.audio_mute.unwrap_or_default(),
        access: ctx.access,
        // Access toast outranks the capture hint for its few seconds.
        pill: ctx.notice.or(ctx.hint),
        held: ctx.held,
        tags: &c.tags,
        tags_alpha: c.tags_alpha,
        pad: ctx.pad_pref.unwrap_or_default(),
        lost: c.lost,
    }
}

impl Side {
    fn new(side: SideId, shell: Option<Shell>) -> Side {
        Side {
            side,
            shell,
            streaming_since: None,
            banner_text: None,
            resizing_since: None,
            ring: crate::ring::Ring::new(),
            ring_drawn_at: None,
            ring_touch: crate::pointer::Touch::default(),
            ring_k: 1.0,
            roster: Default::default(),
            split_drawn: None,
        }
    }

    fn console_visible(&self) -> bool {
        self.shell.as_ref().is_some_and(|s| !s.in_stream)
    }

    /// Console keys and text only while visible. Chord-modified keys stay the run loop's.
    /// During a stream, only the open map, else the open ring, consumes keys.
    fn handle_event(&mut self, event: &sdl3::event::Event) -> bool {
        if !self.console_visible() {
            if let sdl3::event::Event::KeyDown {
                scancode: Some(sc),
                keymod,
                repeat,
                ..
            } = event
            {
                use sdl3::keyboard::Mod;
                let chord =
                    keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD | Mod::LALTMOD | Mod::RALTMOD);
                let map = self.shell.as_mut().filter(|s| s.map_open().is_some());
                if let (Some(shell), Some(key), false) = (map, key_of(*sc), chord) {
                    let shift = keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD);
                    return shell.key(key, shift, *repeat);
                }
                if self.ring.open() && !chord {
                    if let Some(key) = key_of(*sc) {
                        return self.ring.key(key, *repeat);
                    }
                }
            }
            return false;
        }
        let Some(shell) = &mut self.shell else {
            return false;
        };
        match event {
            sdl3::event::Event::KeyDown {
                scancode: Some(sc),
                keymod,
                repeat,
                ..
            } => {
                use sdl3::keyboard::Mod;
                if keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD | Mod::LALTMOD | Mod::RALTMOD) {
                    return false;
                }
                let shift = keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD);
                let Some(key) = key_of(*sc) else {
                    return false;
                };
                shell.key(key, shift, *repeat)
            }
            sdl3::event::Event::TextInput { text, .. } => {
                shell.text_input(text);
                true
            }
            sdl3::event::Event::TextEditing { text, .. } => {
                shell.preedit(text);
                true
            }
            _ => false,
        }
    }

    /// An open map takes the event first, over the console or the stream; then the open ring
    /// over a stream, else the visible console.
    fn handle_menu(&mut self, event: MenuEvent) -> Option<MenuPulse> {
        // ☰ moves nothing, not even the glyph legend or the ring's idle clock.
        if event == MenuEvent::Menu {
            return None;
        }
        if let Some(shell) = (self.shell.as_mut()).filter(|s| s.map_open().is_some()) {
            return shell.handle_menu(event);
        }
        if !self.console_visible() && self.ring.open() {
            let pulse = self.ring.menu(event);
            return match &self.shell {
                Some(s) => s.felt(pulse),
                None => pulse,
            };
        }
        if self.console_visible() {
            self.shell.as_mut().and_then(|s| {
                // menu_rx is pad-only (keyboard goes through `key`); this is the pad source.
                s.note_input_source(crate::console::InputSource::Pad);
                s.handle_menu(event)
            })
        } else {
            None
        }
    }

    /// The console takes the pointer while visible or while its map is open over the stream,
    /// the open ring otherwise. The one that skips an event drops its finger, so no gesture
    /// outlives a switch.
    fn handle_pointer(&mut self, input: PointerInput) -> bool {
        if self.console_visible() {
            self.ring_touch.reset();
            return self.shell.as_mut().is_some_and(|s| s.pointer_input(input));
        }
        if let Some(shell) = (self.shell.as_mut()).filter(|s| s.map_open().is_some()) {
            self.ring_touch.reset();
            return shell.pointer_input(input);
        }
        if let Some(shell) = &mut self.shell {
            shell.touch.reset();
        }
        if !self.ring.open() {
            self.ring_touch.reset();
            return false;
        }
        let ring = &mut self.ring;
        // The ring takes no pans or long presses, so its finger needs no clock.
        self.ring_touch
            .feed(input, self.ring_k, 0.0, |p| ring.pointer(p))
    }

    fn text_input_active(&self) -> bool {
        self.console_visible() && self.shell.as_ref().is_some_and(Shell::editing)
    }

    fn session_phase(&mut self, phase: SessionPhase) {
        // The exit hint's clock is the overlay's, in a plain `--connect` session too; the
        // phase itself is the console shell's.
        match &phase {
            SessionPhase::Streaming => self.streaming_since = Some(Instant::now()),
            SessionPhase::Ended(_) | SessionPhase::Reconnecting(_) => self.streaming_since = None,
            SessionPhase::Connecting
            | SessionPhase::AwaitingApproval
            | SessionPhase::LaunchRefused(_) => {}
        }
        // An open ring is the ended stream's. Left up, it masks the next stream's pad. The
        // players' tags and the loss card are that stream's too.
        if matches!(phase, SessionPhase::Ended(_)) {
            self.ring.input(RingInput::Cancel);
            self.roster.shows = crate::roster::Shows::Nothing;
        }
        if let Some(shell) = &mut self.shell {
            shell.session_phase(phase);
        }
    }

    /// This frame's chrome: the banner's fade, the scrim's spinner and the ring's step. The
    /// ring's host actions ride the console command bus, as the power rows do.
    fn chrome(&mut self, ctx: &FrameCtx) -> Chrome {
        let banner_alpha = self.banner_alpha(ctx);
        let resize_phase = self.resize_phase(ctx);
        if let Some(facts) = ctx.ring {
            self.ring.set_facts(facts);
        }
        self.ring.tick();
        for cmd in self.ring.take_cmds() {
            if let Some(shell) = &mut self.shell {
                shell.send_cmd(cmd);
            }
        }
        Chrome {
            map: self.shell.as_ref().is_some_and(|s| s.map_open().is_some()),
            banner_alpha,
            banner_step: (banner_alpha * 32.0).round() as u8,
            resize_phase,
            // 120 steps/s: a ~16 ms frame hits a new step, so the spinner passes
            // the damage gate. `+ 1` keeps phase 0 nonzero so the first frame draws.
            resize_step: resize_phase.map_or(0, |p| (p * 120.0) as u16 + 1),
            ring_key: self.ring.damage(),
            tags: Vec::new(),
            tags_alpha: 0.0,
            lost: false,
            ui: self.shell.as_ref().map_or(ctx.ui_scale, Shell::person_ui),
        }
    }

    /// The chrome on `canvas` over `size` pixels: the scrim under the HUD, which holds the
    /// players' chip and the loss card of a split window, the exit hint where no other pill
    /// stands, the ring on top. Answers the HUD's rects, and whether the HUD alone drew; the
    /// scrim, the banner and the ring blend over the whole part.
    fn draw_chrome(
        &mut self,
        canvas: &skia_safe::Canvas,
        fonts: &Fonts,
        ctx: &FrameCtx,
        size: (u32, u32),
        scale: f32,
        c: &Chrome,
    ) -> (Vec<skia_safe::IRect>, bool) {
        // The stream's chrome draws in the look the console last drew; a plain connect in
        // the default one.
        let fallback = crate::theme::Frame::default();
        let ui = self.shell.as_ref().map_or(&fallback, |s| &s.ui);
        if let Some(phase) = c.resize_phase {
            draw_resize_scrim(canvas, fonts, size.0, size.1, phase, scale);
        }
        let hud = hud_of(ctx, c);
        let hud_rects = draw_hud(canvas, ui, fonts, &hud, size, scale);
        let banner = hud.pill.is_none() && c.banner_step > 0;
        if let Some(text) = self.banner_text.as_ref().filter(|_| banner) {
            let faded = ui.dim(c.banner_alpha as f32);
            draw_hint_pill(canvas, &faded, fonts, text, size, scale);
        }
        if c.ring_key != 0 {
            let dt = ring_dt(&mut self.ring_drawn_at);
            self.ring
                .render(canvas, ui, size.0, size.1, scale, fonts, dt);
            self.ring_k = f64::from(scale);
        }
        let map = (self.shell.as_mut())
            .is_some_and(|s| s.draw_own_map(canvas, size, ctx.height, fonts, ctx.pads));
        let hud_only = c.resize_phase.is_none() && !banner && c.ring_key == 0 && !map;
        (hud_rects, hud_only)
    }
}

impl Drop for SkiaOverlay {
    /// The run loop quiesces the queue before drop. Views + Skia surfaces (which
    /// free their VkImages) can then go. The loop takes the slots here, so their surfaces
    /// drop before `gpu` (declared first) drops the DirectContext.
    fn drop(&mut self) {
        if let Some(gpu) = &mut self.gpu {
            for slot in self.slots.iter_mut().flat_map(Option::take) {
                // SAFETY: the view belongs to this slot and the overlay is being dropped, so no
                // further recording can reference it; the flush/submit + queue guard below is what
                // retires any work that still could.
                unsafe { gpu.device.destroy_image_view(slot.view, None) };
                drop(slot.surface);
            }
            let _q = gpu.queue_lock.guard(); // queue external sync vs FFmpeg's pump
            let _ = gpu.context.flush_and_submit();
        }
    }
}

impl Overlay for SkiaOverlay {
    fn init(&mut self, shared: &SharedDevice) -> Result<()> {
        // Skia resolves Vulkan entry points through us (same ash dispatch). The
        // DirectContext bakes the table in `make_vulkan`; this closure dies with `init`.
        let entry = shared.entry.clone();
        let instance = shared.instance.clone();
        let get_proc = move |of: skvk::GetProcOf| -> *const std::ffi::c_void {
            // SAFETY: Skia calls this loader with raw instance/device handles it received from the
            // `BackendContext` below — i.e. the very ones owned by `shared`, still live for the
            // overlay's lifetime — and `from_raw` only rewraps them for the ash entry points. Each
            // name is a NUL-terminated C string from Skia, borrowed for the call.
            unsafe {
                match of {
                    skvk::GetProcOf::Instance(raw_instance, name) => entry
                        .get_instance_proc_addr(avk::Instance::from_raw(raw_instance as _), name)
                        .map_or(std::ptr::null(), |f| f as *const std::ffi::c_void),
                    skvk::GetProcOf::Device(raw_device, name) => {
                        (instance.fp_v1_0().get_device_proc_addr)(
                            avk::Device::from_raw(raw_device as _),
                            name,
                        )
                        .map_or(std::ptr::null(), |f| f as *const std::ffi::c_void)
                    }
                }
            }
        };
        let backend_builder = skvk::BackendContext::new_builder(
            shared.instance.handle().as_raw() as _,
            shared.physical_device.as_raw() as _,
            shared.device.handle().as_raw() as _,
            (
                shared.queue.as_raw() as _,
                shared.queue_family_index as usize,
            ),
            &get_proc,
            // Must be the presenter's declared version, never `None`.
            // `None` leaves Skia's `fMaxAPIVersion` at 0, so Skia takes
            // `vkEnumerateInstanceVersion()` (the loader's ceiling, not ours)
            // and validates a newer table against a 1.3 instance.
            Some(skvk::Version::from(shared.api_version)),
        );
        // SAFETY: the instance/physical-device/device handles come from `shared`, which owns them
        // and outlives this backend context, and `get_proc` above resolves through those same
        // handles. Skia stores them but does not take ownership — teardown stays ours.
        let backend = unsafe { backend_builder.build() };
        let mut context = gpu::direct_contexts::make_vulkan(&backend, None)
            .ok_or_else(|| anyhow!("Skia DirectContext over the shared device"))?;
        context.set_resource_cache_limit(self.base_cache_bytes());
        // A console is built before the presenter, so its codec row starts optimistic.
        // This is the first moment the real device can answer, and it runs before any frame.
        for shell in self.sides.iter_mut().filter_map(|s| s.shell.as_mut()) {
            shell.device.av1_ok = shared.av1_decode;
        }

        if self.fonts.is_none() {
            self.fonts = Some(crate::theme::build_fonts()?);
        }

        self.gpu = Some(Gpu {
            device: shared.device.clone(),
            queue_family_index: shared.queue_family_index,
            context,
            queue_lock: shared.queue_lock.clone(),
            av1_decode: shared.av1_decode,
            _entry: shared.entry.clone(),
            _instance: shared.instance.clone(),
        });
        tracing::info!("Skia console UI on the presenter's device");
        Ok(())
    }

    fn open_side(&mut self, side: SideId) {
        if self.side(side).is_some() {
            return;
        }
        let av1 = self.gpu.as_ref().map(|g| g.av1_decode);
        let shell = self.more.as_mut().and_then(|m| m.console(side, av1));
        self.sides.push(Side::new(side, shell));
    }

    fn close_side(&mut self, side: SideId) {
        let Some(at) = self.sides.iter().position(|s| s.side == side) else {
            return;
        };
        let gone = self.sides.remove(at);
        if let (Some(_), Some(more)) = (gone.shell, self.more.as_mut()) {
            (more.register)(side, None);
        }
    }

    fn handle_event(&mut self, side: SideId, event: &sdl3::event::Event) -> bool {
        // Focus is every console's to read, never to consume: it brings a console back over a
        // title playing here.
        if let sdl3::event::Event::Window { win_event, .. } = event {
            use sdl3::event::WindowEvent;
            let gained = match win_event {
                WindowEvent::FocusGained => Some(true),
                WindowEvent::FocusLost => Some(false),
                _ => None,
            };
            if let Some(gained) = gained {
                for shell in self.sides.iter_mut().filter_map(|s| s.shell.as_mut()) {
                    shell.focus(gained);
                }
            }
        }
        self.side_mut(side).is_some_and(|s| s.handle_event(event))
    }

    fn handle_menu(&mut self, side: SideId, event: MenuEvent) -> Option<MenuPulse> {
        self.side_mut(side)?.handle_menu(event)
    }

    fn handle_pointer(&mut self, side: SideId, input: PointerInput) -> bool {
        self.side_mut(side).is_some_and(|s| s.handle_pointer(input))
    }

    fn take_action(&mut self, side: SideId) -> Option<OverlayAction> {
        self.side_mut(side)?.shell.as_mut()?.take_action()
    }

    fn side_players(&mut self, side: SideId, numbers: &[u8]) {
        if let Some(s) = self.side_mut(side) {
            s.roster.set(numbers, Instant::now());
        }
    }

    fn ring_input(&mut self, side: SideId, input: RingInput) {
        if let Some(s) = self.side_mut(side) {
            s.ring.input(input);
        }
    }

    fn ring_open(&self, side: SideId) -> bool {
        self.side(side).is_some_and(|s| s.ring.open())
    }

    fn ring_visible(&self, side: SideId) -> bool {
        self.side(side).is_some_and(|s| s.ring.visible())
    }

    fn console_visible(&self, side: SideId) -> bool {
        self.side(side).is_some_and(Side::console_visible)
    }

    fn holds_stream(&self, side: SideId) -> bool {
        (self.side(side).and_then(|s| s.shell.as_ref())).is_some_and(Shell::holds_stream)
    }

    fn playing_here(&self, side: SideId) -> bool {
        (self.side(side).and_then(|s| s.shell.as_ref())).is_some_and(Shell::playing_here)
    }

    fn tick(&mut self) {
        for shell in self.sides.iter_mut().filter_map(|s| s.shell.as_mut()) {
            shell.sync();
        }
    }

    fn take_ring_command(&mut self, side: SideId) -> Option<RingCommand> {
        self.side_mut(side)?.ring.take_command()
    }

    fn text_input_active(&self, side: SideId) -> bool {
        self.side(side).is_some_and(Side::text_input_active)
    }

    fn text_input_secure(&self, side: SideId) -> bool {
        self.text_input_active(side)
            && (self.side(side).and_then(|s| s.shell.as_ref()))
                .and_then(Shell::edit_field)
                .is_some_and(|f| f.secure)
    }

    fn text_input_area(&self, side: SideId) -> Option<(sdl3::rect::Rect, i32)> {
        if !self.text_input_active(side) {
            return None;
        }
        let (field, caret) = self.side(side)?.shell.as_ref()?.ui.caret.get()?;
        let (w, h) = (field.width().round(), field.height().round());
        let at = sdl3::rect::Rect::new(field.left as i32, field.top as i32, w as u32, h as u32);
        Some((at, caret.round() as i32))
    }

    fn session_phase(&mut self, side: SideId, phase: SessionPhase) {
        if let Some(s) = self.side_mut(side) {
            s.session_phase(phase);
        }
    }

    fn wifi_scan_stalled(&mut self, side: SideId) {
        if let Some(shell) = self.side_mut(side).and_then(|s| s.shell.as_mut()) {
            shell.scan_stalled = true;
        }
    }

    fn start_status(&mut self, side: SideId, status: punktfunk_core::quic::StartStatus) {
        if let Some(shell) = self.side_mut(side).and_then(|s| s.shell.as_mut()) {
            shell.start_status(status);
        }
    }

    fn first_picture(&mut self, side: SideId) {
        if let Some(shell) = self.side_mut(side).and_then(|s| s.shell.as_mut()) {
            shell.first_picture();
        }
    }

    fn sides(&self, playable: usize) -> usize {
        let console = self.sides.iter().find_map(|s| s.shell.as_ref());
        match (&self.more, console) {
            (Some(_), Some(shell)) => shell.device.platform.sides(playable),
            _ => 1,
        }
    }

    fn plays_name(&self, side: SideId) -> Option<String> {
        let plays = self.side(side)?.shell.as_ref()?.dialed_plays()?;
        Some(match plays.game {
            Some(game) => format!("{} · {game}", plays.host),
            None => plays.host,
        })
    }

    fn set_sides(&mut self, sides: &Sides) {
        let plays = self.plays();
        for s in &mut self.sides {
            s.ring.offer_split(s.shell.is_some());
            if let Some(shell) = &mut s.shell {
                shell.set_sides(sides, s.side, |side| plays_of(&plays, side));
            }
        }
        if let Some((_, map)) = &mut self.compact {
            map.refresh(sides, |side| plays_of(&plays, side));
        }
    }

    fn open_map(&mut self, side: SideId, sides: &Sides, who: Who) {
        if let Some(shell) = self.shell_mut(side) {
            shell.open_map(sides, who);
        }
    }

    fn map_open(&self, side: SideId) -> Option<Who> {
        self.side(side)?.shell.as_ref()?.map_open()
    }

    fn close_map(&mut self, side: SideId) {
        if let Some(shell) = self.shell_mut(side) {
            shell.close_map();
        }
    }

    fn take_map_action(&mut self, side: SideId) -> Option<MapAction> {
        self.shell_mut(side)?.take_map_action()
    }

    fn map_asked(&mut self, side: SideId) -> bool {
        self.shell_mut(side).is_some_and(Shell::map_asked)
    }

    fn ring_asked_map(&mut self, side: SideId) -> bool {
        self.side_mut(side).is_some_and(|s| s.ring.take_map())
    }

    fn open_compact(&mut self, sides: &Sides, pad: u32) {
        let plays = self.plays();
        let map = crate::Map::compact(sides, pad, |side| plays_of(&plays, side));
        self.compact = Some((pad, map));
        self.compact_drawn_at = None;
    }

    fn compact_for(&self) -> Option<u32> {
        self.compact.as_ref().map(|(pad, _)| *pad)
    }

    fn close_compact(&mut self) {
        self.compact = None;
    }

    fn compact_menu(&mut self, event: MenuEvent) -> Option<MapAction> {
        let action = self.compact.as_mut()?.1.menu(event);
        if action.is_some() {
            self.compact = None;
        }
        action
    }

    fn frame(&mut self, sides: &[FrameCtx]) -> Result<Option<OverlayFrame>> {
        match sides {
            [] => Ok(None),
            [ctx] => self.frame_whole(ctx),
            sides => self.frame_split(sides),
        }
    }
}

impl SkiaOverlay {
    /// The cache budget of the first console, else the default one.
    fn base_cache_bytes(&self) -> usize {
        (self.sides.iter().find_map(|s| s.shell.as_ref()))
            .map_or(crate::shell::DEFAULT_GPU_CACHE_BYTES, |s| s.gpu_cache_bytes)
    }

    /// One side, the whole window: its console, else its stream chrome, each behind its own
    /// damage gate.
    fn frame_whole(&mut self, ctx: &FrameCtx) -> Result<Option<OverlayFrame>> {
        let Some(at) = self.sides.iter().position(|s| s.side == ctx.side) else {
            return Ok(None);
        };
        // The slots stop holding the parts of a split frame.
        for side in &mut self.sides {
            side.split_drawn = None;
        }
        // The window may have moved to another display since the last frame.
        if let Some(shell) = &mut self.sides[at].shell {
            shell.device.native_mode = Some(ctx.native);
            shell.device.system_ui = ctx.game_mode.map_or(1.0, f64::from);
        }
        // Full-screen and opaque; the aurora animates every frame. Idle, the slot on glass
        // is handed back until `IDLE_FRAME` passes, and the presenter skips its present.
        if self.sides[at].console_visible() {
            let idle = self.sides[at].shell.as_ref().is_some_and(Shell::idle)
                && self.console_at.is_some_and(|t| t.elapsed() < IDLE_FRAME);
            if let Some(slot) = self.slots[self.current].as_ref().filter(|s| {
                idle && (s.width, s.height, s.ten_bit) == (ctx.width, ctx.height, ctx.ten_bit)
            }) {
                return Ok(Some(slot.frame()));
            }
            let drew = Instant::now();
            let next = 1 - self.current;
            self.ensure_slot(next, ctx.width, ctx.height, ctx.ten_bit)?;
            let Self {
                gpu,
                slots,
                sides,
                fonts,
                ..
            } = self;
            let gpu = gpu.as_mut().expect("init ran");
            let slot = slots[next].as_mut().expect("just ensured");
            let shell = sides[at].shell.as_mut().expect("console_visible");
            let fonts = fonts.as_ref().expect("init ran");
            // One clock tick per window frame, then each console into its part.
            fonts.begin_frame();
            let window = Rect {
                x: 0,
                y: 0,
                w: ctx.width,
                h: ctx.height,
            };
            shell.render_part(
                slot.surface.canvas(),
                window,
                fonts,
                ctx.pad,
                ctx.pad_pref,
                ctx.pads,
            );
            slot.rects = None; // opaque, window-wide
            let budget = crate::shell::gpu_cache_budget(shell.gpu_cache_bytes, [shell.last_k]);
            set_cache_limit(&mut gpu.context, budget);
            flush(gpu, slot);
            self.current = next;
            self.drawn = Drawn::default(); // stream chrome re-renders when it returns
            let now = Instant::now();
            self.console_at = Some(now);
            if let Some(r) = self.console_cost.add(now - drew, now) {
                tracing::debug!(
                    width = ctx.width,
                    height = ctx.height,
                    frames = r.frames,
                    mean_ms = %format_args!("{:.1}", r.mean_ms),
                    peak_ms = %format_args!("{:.1}", r.peak_ms),
                    "console frame cost"
                );
            }
            return Ok(Some(
                self.slots[next].as_ref().expect("just rendered").frame(),
            ));
        }
        // A cost window never spans a stream: it would report minutes for a few frames.
        self.console_at = None;
        self.console_cost = FrameCost::default();
        // The console's covers stay cached through a stream only up to the unscaled budget.
        let base = self.base_cache_bytes();
        set_cache_limit(&mut self.gpu.as_mut().expect("init ran").context, base);

        let c = self.sides[at].chrome(ctx);
        if ctx.stats.is_none()
            && ctx.hint.is_none()
            && ctx.access.is_none()
            && ctx.notice.is_none()
            && ctx.mic_notice.is_none()
            && ctx.audio_mute.is_none()
            && ctx.held.is_empty()
            && c.banner_step == 0
            && c.resize_step == 0
            && c.ring_key == 0
            && !c.map
        {
            self.drawn = Drawn::default(); // forget content so re-show re-renders
            return Ok(None);
        }
        let scale = chrome_scale(ctx, &c, ctx.height);
        let key = DrawnKey::of(ctx, &c, ctx.width, ctx.height);
        if !c.map && (self.drawn).shows(key, ctx, self.sides[at].banner_text.as_deref()) {
            return Ok(self.slots[self.current].as_ref().map(Slot::frame));
        }

        // Other slot: the presenter may still be sampling this one (one frame in flight).
        let next = 1 - self.current;
        self.ensure_slot(next, ctx.width, ctx.height, ctx.ten_bit)?;
        let gpu = self.gpu.as_mut().expect("init ran");
        let slot = self.slots[next].as_mut().expect("just ensured");

        let canvas = slot.surface.canvas();
        canvas.clear(skia_safe::Color::TRANSPARENT);
        // Size the face per drawer, don't scale the canvas: Skia hints at the
        // requested size. A magnified 14 px bitmap is mush.
        let fonts = self.fonts.as_ref().expect("init ran");
        let side = &mut self.sides[at];
        let size = (ctx.width, ctx.height);
        let (hud_rects, hud_only) = side.draw_chrome(canvas, fonts, ctx, size, scale, &c);
        slot.rects = hud_only.then(|| hud_rects.iter().map(vk_rect).collect());
        flush(gpu, slot);

        self.current = next;
        self.drawn = Drawn::of(key, ctx, self.sides[at].banner_text.as_deref());
        Ok(Some(
            self.slots[next].as_ref().expect("just rendered").frame(),
        ))
    }

    /// Several sides: each side draws into its part of one slot, its console or its stream
    /// chrome, moved and clipped there. The image blends over the whole window; a part with
    /// neither stays clear over its picture. While every part shows what it drew last
    /// ([`part_shows`]) the slot on glass is handed back; otherwise every part redraws into
    /// the other slot.
    fn frame_split(&mut self, ctxs: &[FrameCtx]) -> Result<Option<OverlayFrame>> {
        let (width, height, ten_bit) = (ctxs[0].width, ctxs[0].height, ctxs[0].ten_bit);
        let base = self.base_cache_bytes();
        // Each chrome reads its clocks once per frame, before the gate.
        let mut chromes = Vec::with_capacity(ctxs.len());
        for ctx in ctxs {
            let side = self.sides.iter_mut().find(|s| s.side == ctx.side);
            let chrome = side.and_then(|side| {
                if let Some(shell) = &mut side.shell {
                    shell.device.native_mode = Some(ctx.native);
                    shell.device.system_ui = ctx.game_mode.map_or(1.0, f64::from);
                }
                (!side.console_visible()).then(|| {
                    let mut c = side.chrome(ctx);
                    let (tags, alpha, lost) = side.roster.shown(Instant::now());
                    (c.tags, c.tags_alpha, c.lost) = (tags.to_vec(), alpha, lost);
                    c
                })
            });
            chromes.push(chrome);
        }
        let now = Instant::now();
        let on_glass = self.slots[self.current]
            .as_ref()
            .filter(|s| (s.width, s.height, s.ten_bit) == (width, height, ten_bit));
        // The slot that last drew the compact map is not handed back once the map is closed.
        let compact = self.compact.is_some() || self.compact_drawn_at.is_some();
        let maps = compact || chromes.iter().flatten().any(|c| c.map);
        let unchanged = on_glass.is_some()
            && !maps
            && ctxs.iter().zip(&chromes).all(|(ctx, chrome)| {
                let Some(side) = self.sides.iter().find(|s| s.side == ctx.side) else {
                    return true;
                };
                let wants = match chrome {
                    None => PartWants::Console {
                        idle: side.shell.as_ref().is_some_and(Shell::idle),
                    },
                    Some(c) => PartWants::Chrome {
                        key: DrawnKey::of(ctx, c, ctx.part.w, ctx.part.h),
                        ctx,
                        banner: side.banner_text.as_deref(),
                    },
                };
                part_shows(side.split_drawn.as_ref(), ctx.part, &wants, now)
            });
        if unchanged {
            return Ok(on_glass.map(Slot::frame));
        }
        let next = 1 - self.current;
        self.ensure_slot(next, width, height, ten_bit)?;
        let Self {
            gpu,
            slots,
            sides,
            fonts,
            compact,
            compact_drawn_at,
            ..
        } = self;
        let gpu = gpu.as_mut().expect("init ran");
        let slot = slots[next].as_mut().expect("just ensured");
        let fonts = fonts.as_ref().expect("init ran");
        let canvas = slot.surface.canvas();
        canvas.clear(skia_safe::Color::TRANSPARENT);
        // One clock tick per window frame, then each side into its part.
        fonts.begin_frame();
        let mut ks = Vec::new();
        for (ctx, chrome) in ctxs.iter().zip(&chromes) {
            let Some(side) = sides.iter_mut().find(|s| s.side == ctx.side) else {
                continue;
            };
            let Some(c) = chrome else {
                let shell = side.shell.as_mut().expect("console_visible");
                shell.render_part(canvas, ctx.part, fonts, ctx.pad, ctx.pad_pref, ctx.pads);
                ks.push(shell.last_k);
                side.split_drawn = Some((ctx.part, PartDrawn::Console(now)));
                continue;
            };
            let r = ctx.part;
            canvas.save();
            let clip = skia_safe::Rect::from_xywh(r.x as f32, r.y as f32, r.w as f32, r.h as f32);
            canvas.clip_rect(clip, None, false);
            canvas.translate((r.x as f32, r.y as f32));
            let scale = chrome_scale(ctx, c, r.h);
            side.draw_chrome(canvas, fonts, ctx, (r.w, r.h), scale, c);
            canvas.restore();
            let key = DrawnKey::of(ctx, c, r.w, r.h);
            let drawn = Drawn::of(key, ctx, side.banner_text.as_deref());
            side.split_drawn = Some((r, PartDrawn::Chrome(drawn)));
        }
        // The compact map across every side, drawn by any console in the window's look.
        let console = sides.iter_mut().find_map(|s| s.shell.as_mut());
        if let (Some((_, map)), Some(shell)) = (compact.as_mut(), console) {
            let pads = ctxs.iter().map(|c| c.pads).find(|p| !p.is_empty());
            let dt = ring_dt(compact_drawn_at);
            let pads = pads.unwrap_or_default();
            shell.draw_map(canvas, map, width, height, fonts, pads, dt);
        } else {
            *compact_drawn_at = None;
        }
        let budget = match ks.is_empty() {
            true => base,
            false => crate::shell::gpu_cache_budget(base, ks),
        };
        set_cache_limit(&mut gpu.context, budget);
        slot.rects = None;
        flush(gpu, slot);
        self.current = next;
        // The one-side gates start over: the slot no longer shows what they last drew.
        self.drawn = Drawn::default();
        self.console_at = None;
        Ok(Some(
            self.slots[next].as_ref().expect("just rendered").frame(),
        ))
    }
}

/// Flush `slot` on the shared queue, ending `SHADER_READ_ONLY` on our family (the layout the
/// composite samples). The queue lock keeps FFmpeg's pump-thread submits off the same queue.
fn flush(gpu: &mut Gpu, slot: &mut Slot) {
    let _q = gpu.queue_lock.guard();
    let _ = gpu.context.flush_surface_with_texture_state(
        &mut slot.surface,
        &gpu::FlushInfo::default(),
        Some(&skvk::mutable_texture_states::new_vulkan(
            skvk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            gpu.queue_family_index,
        )),
    );
    gpu.context.submit(None);
}

/// Seconds since the ring last drew (spring clock). Cap so a paused loop does not snap.
fn ring_dt(drawn_at: &mut Option<Instant>) -> f64 {
    let now = Instant::now();
    let dt = drawn_at
        .map_or(1.0 / 60.0, |t| now.duration_since(t).as_secs_f64())
        .min(0.1);
    *drawn_at = Some(now);
    dt
}

impl Side {
    /// Exit-hint alpha 1→0 across the fade tail; 0 when the player turned the hint off.
    /// The words refresh while visible so a pad hot-plug swaps them.
    fn banner_alpha(&mut self, ctx: &FrameCtx) -> f64 {
        let Some(since) = self.streaming_since.filter(|_| ctx.exit_hint) else {
            self.banner_text = None;
            return 0.0;
        };
        let age = since.elapsed().as_secs_f64();
        if age >= BANNER_S {
            self.streaming_since = None;
            self.banner_text = None;
            return 0.0;
        }
        self.banner_text = exit_hint(ctx.shortcuts, ctx.pad.is_some());
        ((BANNER_S - age) / BANNER_FADE_S).min(1.0)
    }

    /// Spinner phase (seconds since the scrim came up), or `None` if idle.
    /// Latch on the first `resizing` frame; clear when the flag drops so the
    /// next resize starts at zero.
    fn resize_phase(&mut self, ctx: &FrameCtx) -> Option<f64> {
        if !ctx.resizing {
            self.resizing_since = None;
            return None;
        }
        Some(
            self.resizing_since
                .get_or_insert_with(Instant::now)
                .elapsed()
                .as_secs_f64(),
        )
    }
}

impl SkiaOverlay {
    /// `ten_bit` follows the swapchain: a deep slot under an 8-bit blit gains nothing. F16,
    /// not 10/10/10/2: the overlay blends over video, and two bits of alpha step its fades.
    /// Unbudgeted: the slot lives as long as the surface, and in the budget it would only
    /// crowd out the covers (two 4K F16 slots are 133 MB).
    fn ensure_slot(&mut self, i: usize, width: u32, height: u32, ten_bit: bool) -> Result<()> {
        if self.slots[i]
            .as_ref()
            .is_some_and(|s| s.width == width && s.height == height && s.ten_bit == ten_bit)
        {
            return Ok(());
        }
        let gpu = self.gpu.as_mut().expect("init ran");
        if let Some(old) = self.slots[i].take() {
            // SAFETY: the view belongs to the slot being replaced, not the one last handed
            // out. Each present waits the previous submit's fence before it records, so the
            // GPU is done with this slot once a later present has submitted; a `Busy`
            // glass-gate frame submits nothing.
            unsafe { gpu.device.destroy_image_view(old.view, None) };
        }
        let info = skia_safe::ImageInfo::new(
            (width.max(1) as i32, height.max(1) as i32),
            if ten_bit {
                skia_safe::ColorType::RGBAF16
            } else {
                skia_safe::ColorType::N32
            },
            skia_safe::AlphaType::Premul,
            None,
        );
        let mut surface = gpu::surfaces::render_target(
            &mut gpu.context,
            gpu::Budgeted::No,
            &info,
            None,
            SurfaceOrigin::TopLeft,
            None,
            false,
            None,
        )
        .context("Skia render-target surface")?;
        let texture = gpu::surfaces::get_backend_texture(
            &mut surface,
            skia_safe::surface::BackendHandleAccess::FlushRead,
        )
        .context("surface backend texture")?;
        let image_info = texture
            .vulkan_image_info()
            .context("backend texture is not Vulkan")?;
        let image = avk::Image::from_raw(*image_info.image() as u64);
        // SAFETY: a create call on the live device `gpu` owns, over a builder that is a local
        // outliving the call; `image` is the VkImage Skia just reported for this backend texture,
        // which the surface keeps alive. The returned view is owned by the slot stored below.
        let view = unsafe {
            gpu.device.create_image_view(
                &avk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(avk::ImageViewType::TYPE_2D)
                    .format(avk::Format::from_raw(image_info.format as i32))
                    .subresource_range(
                        avk::ImageSubresourceRange::default()
                            .aspect_mask(avk::ImageAspectFlags::COLOR)
                            .level_count(1)
                            .layer_count(1),
                    ),
                None,
            )
        }
        .context("overlay image view")?;
        self.slots[i] = Some(Slot {
            surface,
            image,
            view,
            format: avk::Format::from_raw(image_info.format as i32),
            width,
            height,
            ten_bit,
            rects: None,
        });
        Ok(())
    }
}

/// Skia's cache ceiling to `bytes`; a lower one purges down to it at once.
fn set_cache_limit(context: &mut DirectContext, bytes: usize) {
    if context.resource_cache_limit() != bytes {
        context.set_resource_cache_limit(bytes);
    }
}

/// A drawn rect as [`OverlayFrame::rects`] holds it.
fn vk_rect(r: &skia_safe::IRect) -> avk::Rect2D {
    avk::Rect2D {
        offset: avk::Offset2D {
            x: r.left,
            y: r.top,
        },
        extent: avk::Extent2D {
            width: r.width().max(0) as u32,
            height: r.height().max(0) as u32,
        },
    }
}

/// SDL scancode → [`Key`](crate::input::Key). `None` = unused; the run loop keeps it.
fn key_of(sc: sdl3::keyboard::Scancode) -> Option<crate::input::Key> {
    use crate::input::Key as K;
    use sdl3::keyboard::Scancode as S;
    Some(match sc {
        S::Left => K::Left,
        S::Right => K::Right,
        S::Up => K::Up,
        S::Down => K::Down,
        S::Return | S::KpEnter => K::Return,
        S::Space => K::Space,
        S::Escape => K::Escape,
        S::Backspace => K::Backspace,
        S::PageUp => K::PageUp,
        S::PageDown => K::PageDown,
        S::Tab => K::Tab,
        S::Y => K::Y,
        S::X => K::X,
        _ => return None,
    })
}

/// How to leave a stream, in one line: the pad's End stream when a pad is forwarded, else the
/// keyboard's. `None` when neither ends it.
pub(crate) fn exit_hint(
    shortcuts: &pf_client_core::shortcuts::Shortcuts,
    pad: bool,
) -> Option<String> {
    use pf_client_core::shortcuts::Device;
    use pf_presenter::overlay::leave_line;
    pad.then(|| leave_line(shortcuts, Device::Pad))
        .flatten()
        .or_else(|| leave_line(shortcuts, Device::Keyboard))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame over `part` of a 1280×800 window with nothing to show but the exit hint.
    fn hint_only(shortcuts: &pf_client_core::shortcuts::Shortcuts, part: Rect) -> FrameCtx<'_> {
        FrameCtx {
            side: SideId::FIRST,
            part,
            width: 1280,
            height: 800,
            ten_bit: false,
            scale: 1.0,
            ui_scale: 1.0,
            game_mode: None,
            stats: None,
            stats_corner: HudCorner::TopLeft,
            stats_scale: 1.0,
            exit_hint: true,
            hint: None,
            access: None,
            notice: None,
            mic_notice: None,
            audio_mute: None,
            held: &[],
            resizing: false,
            pad: None,
            pad_pref: None,
            pads: &[],
            ring: None,
            shortcuts,
            native: Default::default(),
        }
    }

    /// Outside Game Mode the chrome keeps the frame's display scale; in Game Mode it takes the
    /// console's size for the height and Steam's own size on top. The interface size multiplies
    /// both, up to 4×.
    #[test]
    fn chrome_scale_follows_game_mode_and_the_interface_size() {
        let shortcuts = pf_client_core::shortcuts::Shortcuts::default();
        let mut ctx = hint_only(&shortcuts, WHOLE);
        let mut side = Side::new(SideId::FIRST, None);
        let c = side.chrome(&ctx);
        ctx.scale = 1.5;
        assert_eq!(chrome_scale(&ctx, &c, 2160), 1.5);
        ctx.scale = 1.0;
        ctx.game_mode = Some(1.0);
        assert_eq!(
            chrome_scale(&ctx, &c, 800),
            1.0,
            "the Deck's panel is unchanged"
        );
        assert_eq!(chrome_scale(&ctx, &c, 2160), 2.7);
        ctx.game_mode = Some(1.25);
        ctx.ui_scale = 1.25;
        let c = side.chrome(&ctx);
        assert_eq!(c.ui, 1.25, "no console: the stream's size");
        assert!((chrome_scale(&ctx, &c, 1080) - 1.35 * 1.25 * 1.25).abs() < 1e-5);
        assert_eq!(chrome_scale(&ctx, &c, 2160), 4.0);
    }

    const WHOLE: Rect = Rect {
        x: 0,
        y: 0,
        w: 1280,
        h: 800,
    };

    /// One side draws as it did before sides had players: whatever the run loop says of who is
    /// on it, its chrome shows no tags and no loss, and its damage key stays the same.
    #[test]
    fn one_side_shows_no_players() {
        let shortcuts = pf_client_core::shortcuts::Shortcuts::default();
        let ctx = hint_only(&shortcuts, WHOLE);
        let mut side = Side::new(SideId::FIRST, None);
        let before = side.chrome(&ctx);
        side.roster.set(&[1, 2], Instant::now());
        let tags = side.chrome(&ctx);
        side.roster.set(&[], Instant::now());
        let lost = side.chrome(&ctx);
        for c in [&tags, &lost] {
            assert!(c.tags.is_empty() && !c.lost);
            assert!(DrawnKey::of(&ctx, c, 1280, 800) == DrawnKey::of(&ctx, &before, 1280, 800));
        }
    }

    /// A map that closes leaves nothing else changed, and its last frame is not handed back.
    #[test]
    fn a_closed_map_redraws_the_slot() {
        let shortcuts = pf_client_core::shortcuts::Shortcuts::default();
        let ctx = hint_only(&shortcuts, WHOLE);
        let mut c = Side::new(SideId::FIRST, None).chrome(&ctx);
        let closed = DrawnKey::of(&ctx, &c, 1280, 800);
        c.map = true;
        let open = DrawnKey::of(&ctx, &c, 1280, 800);
        assert!(!Drawn::of(open, &ctx, None).shows(closed, &ctx, None));
    }

    /// The exit hint's words are part of what the slot shows: a pad plugged in while the hint
    /// is up swaps them, though nothing else moved.
    #[test]
    fn new_exit_hint_words_redraw_the_slot() {
        let shortcuts = pf_client_core::shortcuts::Shortcuts::default();
        let ctx = hint_only(&shortcuts, WHOLE);
        let key = DrawnKey::default();
        let drawn = Drawn::of(key, &ctx, Some("keyboard words"));
        assert!(drawn.shows(key, &ctx, Some("keyboard words")));
        assert!(!drawn.shows(key, &ctx, Some("pad words")));
    }

    /// A split slot is handed back while each part shows what it drew: an idle console
    /// within its frame interval, or chrome with the same key and texts. Anything else in
    /// any part redraws the slot.
    #[test]
    fn a_split_part_redraws_only_when_it_changed() {
        let shortcuts = pf_client_core::shortcuts::Shortcuts::default();
        let left = Rect { w: 640, ..WHOLE };
        let right = Rect { x: 640, ..left };
        let ctx = hint_only(&shortcuts, left);
        let hinted = FrameCtx {
            hint: Some("Click to capture"),
            ..hint_only(&shortcuts, left)
        };
        let key = DrawnKey::default();
        let now = Instant::now();
        let console = |drew| Some((left, PartDrawn::Console(drew)));
        let chrome = || Some((left, PartDrawn::Chrome(Drawn::of(key, &ctx, None))));
        let chrome_of = |ctx| PartWants::Chrome {
            key,
            ctx,
            banner: None,
        };
        let (idle, busy) = (
            PartWants::Console { idle: true },
            PartWants::Console { idle: false },
        );
        let rows = [
            (
                "an idle console just drawn",
                console(now),
                left,
                &idle,
                true,
            ),
            ("a console in use", console(now), left, &busy, false),
            (
                "an idle console past its interval",
                console(now - IDLE_FRAME),
                left,
                &idle,
                false,
            ),
            (
                "a console in another part",
                console(now),
                right,
                &idle,
                false,
            ),
            ("the same chrome", chrome(), left, &chrome_of(&ctx), true),
            ("a new pill", chrome(), left, &chrome_of(&hinted), false),
            ("a stream ends to its console", chrome(), left, &idle, false),
            ("nothing drawn yet", None, left, &idle, false),
        ];
        for (name, drawn, part, wants, shows) in rows {
            assert_eq!(
                part_shows(drawn.as_ref(), part, wants, now),
                shows,
                "{name}"
            );
        }
    }

    /// A side opened later gets a console of its own, which the binary hears of as it comes
    /// and goes. Each side's phase and ring are its own.
    #[test]
    fn each_side_has_its_own_console_and_ring() {
        use pf_client_core::sides::{Sides, Who};
        use std::cell::RefCell;
        use std::rc::Rc;
        let options = || {
            let mut opts = ConsoleOptions::desktop("deck".into(), false);
            let store = crate::SnapshotStore::new(Default::default(), Vec::new());
            opts.store = Some(Arc::new(store));
            opts
        };
        let (mut overlay, first) =
            SkiaOverlay::console(options(), ConsoleEntry::Home).expect("console");
        let heard = Rc::new(RefCell::new(Vec::new()));
        let log = heard.clone();
        overlay.more_consoles(&first, options, move |side, handles| {
            log.borrow_mut().push((side, handles.is_some()));
        });
        let (a, b) = (SideId::FIRST, Sides::new(2).open(Who::Keyboard).unwrap());
        overlay.open_side(b);
        assert_eq!(*heard.borrow(), [(b, true)]);
        assert!(overlay.console_visible(a) && overlay.console_visible(b));
        overlay.session_phase(b, SessionPhase::Streaming);
        assert!(overlay.console_visible(a));
        assert!(!overlay.console_visible(b), "B streams");
        overlay.ring_input(b, RingInput::Toggle { x: 10.0, y: 10.0 });
        assert!(overlay.ring_open(b));
        assert!(!overlay.ring_open(a), "A's ring stays shut");
        overlay.close_side(b);
        assert_eq!(*heard.borrow(), [(b, true), (b, false)]);
        assert!(!overlay.ring_open(b), "B is gone");
        assert!(overlay.console_visible(a));
    }

    fn stats(first: &str) -> Vec<HudLine> {
        use punktfunk_core::hud::Role;
        [
            (Role::Primary, first),
            (
                Role::Detail,
                "received 120 fps · decoded 120 · presented 119",
            ),
            (
                Role::Muted,
                "host 0.9 ms · decode 0.6 ms · display 1.5 ms (avg)",
            ),
            (Role::Warn, "lost 2.4% · rtt 2.4 ms"),
        ]
        .map(|(role, text)| HudLine::new(role, text.to_owned()))
        .to_vec()
    }

    /// One stream's HUD through a sequence of frames, drawn both ways: over a whole window,
    /// then over each half of a split one, which also shows players and the loss of the last.
    #[test]
    fn both_ways_draw_the_same_overlay() {
        use crate::stream_chrome::tests::Both;
        use crate::theme::{test_fonts, TEST_FALLBACK};
        let fonts = test_fonts(&[TEST_FALLBACK]);
        let shortcuts = pf_client_core::shortcuts::Shortcuts::default();
        let (a, b) = (stats("120 fps · 72.3 Mb/s"), stats("118 fps · 71.1 Mb/s"));
        let at = |x: u32, w, h| Rect { x, y: 0, w, h };
        type Step<'a> = (&'a str, &'a dyn Fn(&mut FrameCtx<'a>, &mut Chrome));
        let steps: [Step; 22] = [
            ("the hint alone", &|c, _| {
                c.hint = Some("Click to capture · Ctrl+Alt+Shift+Q leaves")
            }),
            ("stats", &|c, _| c.stats = Some(&a)),
            ("new numbers", &|c, _| c.stats = Some(&b)),
            ("top right", &|c, _| c.stats_corner = HudCorner::TopRight),
            ("the microphone", &|c, _| c.mic_notice = Some(true)),
            ("access", &|c, _| c.access = Some("Guest access 12 min")),
            ("the host's mute", &|c, _| {
                c.audio_mute = Some("Audio muted on the host")
            }),
            ("bottom left", &|c, _| {
                c.stats_corner = HudCorner::BottomLeft
            }),
            ("a held place", &|c, _| c.held = &[(2, 272)]),
            ("its next second", &|c, _| c.held = &[(2, 271), (3, 9)]),
            ("bottom right", &|c, _| {
                c.stats_corner = HudCorner::BottomRight
            }),
            ("the microphone again", &|c, _| c.mic_notice = Some(false)),
            ("the notice goes", &|c, _| c.mic_notice = None),
            ("a toast", &|c, _| {
                c.notice = Some("Access changed to View only")
            }),
            ("top left", &|c, _| c.stats_corner = HudCorner::TopLeft),
            ("larger stats", &|c, _| c.stats_scale = 1.5),
            ("another display", &|c, _| c.scale = 1.5),
            ("a 200 % display", &|c, _| c.scale = 2.0),
            ("the toast goes", &|c, _| c.notice = None),
            ("stats off", &|c, _| c.stats = None),
            ("nobody held", &|c, _| c.held = &[]),
            ("back to 100 %", &|c, _| c.scale = 1.0),
        ];
        let parts = |split, w: u32, h: u32| match split {
            0 => vec![at(0, w, h)],
            _ => vec![at(0, w / 2, h), at(w / 2, w / 2, h)],
        };
        for (split, name) in [(0, "whole"), (1, "split")] {
            let sides = 1 + split;
            let mut both: Vec<Both> = (0..sides).map(|_| Both::new()).collect();
            let mut side = Side::new(SideId::FIRST, None);
            let mut ctxs: Vec<_> = (0..sides)
                .map(|_| {
                    let mut ctx = hint_only(&shortcuts, WHOLE);
                    ctx.exit_hint = false;
                    ctx
                })
                .collect();
            for (i, (what, step)) in steps.iter().enumerate() {
                for (w, h) in [(1280, 800), (1920, 1080)] {
                    let places = parts(split, w, h);
                    for (n, part) in places.into_iter().enumerate() {
                        let ctx = &mut ctxs[n];
                        (ctx.width, ctx.height, ctx.part) = (w, h, part);
                        let mut c = side.chrome(ctx);
                        if split == 1 {
                            c.tags = [vec![], vec![1], vec![1, 3]][i % 3].clone();
                            c.tags_alpha = [1.0, 0.5][i % 2];
                            c.lost = n == 1 && i % 5 == 4;
                        }
                        // The second side runs behind the first.
                        if n <= i {
                            step(ctx, &mut c);
                        }
                        let scale = chrome_scale(ctx, &c, part.h);
                        let hud = hud_of(ctx, &c);
                        let (x, y) = (part.x as i32, part.y as i32);
                        let at = skia_safe::IRect::from_xywh(x, y, part.w as i32, part.h as i32);
                        let what = format!("{name} {n} {w}x{h} {what}");
                        both[n].compare(&fonts, &hud, (w, h), at, scale, &what);
                    }
                }
            }
            for (n, both) in both.iter().enumerate() {
                both.report(&format!("{name}, side {n}"));
            }
        }
    }

    /// Prints what a frame of the HUD costs both ways.
    #[test]
    fn what_a_hud_frame_costs() {
        use crate::stream_chrome::HudView;
        use crate::theme::{test_fonts, Frame, TEST_FALLBACK};
        let fonts = test_fonts(&[TEST_FALLBACK]);
        let shortcuts = pf_client_core::shortcuts::Shortcuts::default();
        let (a, d) = (
            stats("120 fps · 72.3 Mb/s"),
            stats("3840×2160@120 · HEVC 10-bit · native-vulkan · HDR · 118 fps"),
        );
        let mut ctx = hint_only(&shortcuts, WHOLE);
        ctx.exit_hint = false;
        ctx.stats = Some(&a);
        ctx.stats_corner = HudCorner::TopRight;
        ctx.access = Some("Guest access 12 min");
        ctx.audio_mute = Some("Audio muted on the host");
        ctx.hint = Some("Click to capture");
        let ui = Frame::default();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let mut side = Side::new(SideId::FIRST, None);
        let c = side.chrome(&ctx);
        const N: u32 = 20_000;
        const M: u32 = 400;
        let us = |t: Instant, n: u32| t.elapsed().as_nanos() as f64 / f64::from(n) / 1000.0;

        let drawn = Drawn::of(DrawnKey::of(&ctx, &c, 1280, 800), &ctx, None);
        let t = Instant::now();
        for _ in 0..N {
            let key = DrawnKey::of(&ctx, &c, 1280, 800);
            assert!(std::hint::black_box(&drawn).shows(key, &ctx, None));
        }
        println!("unchanged: the key {:.3} us", us(t, N));
        let mut view = HudView::new();
        let size = (1280, 800);
        view.show(&ui, &fonts, &hud_of(&ctx, &c), size, 1.0);
        view.draw(surface.canvas(), &ui, &fonts);
        let t = Instant::now();
        for _ in 0..N {
            let hud = hud_of(std::hint::black_box(&ctx), &c);
            assert!(!view.show(&ui, &fonts, &hud, size, 1.0));
        }
        println!("unchanged: the tree {:.3} us", us(t, N));

        fn cost<'a>(
            name: &str,
            ctx: &mut FrameCtx<'a>,
            c: &Chrome,
            (view, fonts): (&mut HudView, &Fonts),
            mut change: impl FnMut(&mut FrameCtx<'a>, usize),
        ) {
            let (ui, size) = (Frame::default(), (1280, 800));
            let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
            let (mut old, mut new, mut before) = (0.0, 0.0, 0.0);
            let us = |t: Instant| t.elapsed().as_nanos() as f64 / f64::from(M) / 1000.0;
            for i in 0..M as usize {
                change(ctx, i);
                let hud = hud_of(ctx, c);
                surface.canvas().clear(skia_safe::Color::TRANSPARENT);
                let t = Instant::now();
                crate::stream_chrome::draw_hud(surface.canvas(), &ui, fonts, &hud, size, 1.0);
                old += us(t);
                surface.canvas().clear(skia_safe::Color::TRANSPARENT);
                let t = Instant::now();
                assert!(view.show(&ui, fonts, &hud, size, 1.0), "{name} {i}");
                before += us(t);
                view.draw(surface.canvas(), &ui, fonts);
                new += us(t);
            }
            println!(
                "{name}: {old:.1} us alone, {new:.1} us by the tree, {before:.1} before it draws"
            );
        }
        let mut e = a.clone();
        e[3].text = "lost 0.0% · rtt 1.1 ms".into();
        let (ctx, on) = (&mut ctx, (&mut view, &fonts));
        cost("a new widest line", ctx, &c, (on.0, on.1), |ctx, i| {
            ctx.stats = Some([&d, &a][i % 2]);
        });
        cost("a new other line", ctx, &c, (on.0, on.1), |ctx, i| {
            ctx.stats = Some([&e, &a][i % 2]);
        });
        cost("a pill comes or goes", ctx, &c, (on.0, on.1), |ctx, i| {
            ctx.mic_notice = (i % 2 == 0).then_some(true);
        });
        cost("a corner change", ctx, &c, (on.0, on.1), |ctx, i| {
            ctx.stats_corner = HudCorner::ALL[i % 4];
        });
    }
}
