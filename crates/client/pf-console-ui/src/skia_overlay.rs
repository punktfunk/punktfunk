//! Skia overlay on the presenter's device: `DirectContext` over the shared
//! Vulkan handles, a two-slot offscreen ring (one frame in flight; the
//! presenter may still sample the previous image), and damage-driven redraws.
//!
//! Two personas on one `Overlay`, for each side of the window: the console shell (home, library,
//! settings, pairing — redrawn every frame, at 30 Hz once idle) and what lies over its stream
//! ([`StreamUi`]), which says itself when it has to be drawn again.

use crate::console::{Console, ConsoleEntry, ConsoleHandles, FrameCost};
use crate::shell::{ConsoleOptions, Shell};
use crate::stream::{OpenMap, Pace, Painted, StreamFacts, StreamUi};
use crate::theme::Fonts;
use anyhow::{anyhow, Context as _, Result};
use ash::vk as avk;
use ash::vk::Handle as _;
use pf_client_core::haptics::Feel;
use pf_client_core::menu_nav::MenuEvent;
use pf_client_core::menu_sound::Sink;
use pf_client_core::sides::{MapAction, Rect, SideId, Sides, Who};
use pf_presenter::overlay::{
    FrameCtx, Overlay, OverlayAction, OverlayFrame, PointerInput, RingCommand, RingInput,
    SessionPhase, SharedDevice,
};
use skia_safe::gpu::vk as skvk;
use skia_safe::gpu::{self, DirectContext, SurfaceOrigin};
use skia_safe::Surface;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// An idle console redraws at most this often. 30 Hz keeps the aurora moving.
const IDLE_FRAME: Duration = Duration::from_nanos(1_000_000_000 / 30);

/// Offscreen target. Skia owns the image (freed with the surface); we own the view.
struct Slot {
    surface: Surface,
    image: avk::Image,
    view: avk::ImageView,
    format: avk::Format,
    width: u32,
    height: u32,
    ten_bit: bool,
    /// What the last render drew, as [`OverlayFrame::rects`].
    rects: Option<Arc<[avk::Rect2D]>>,
}

impl Slot {
    /// `None` where the last render drew nothing.
    fn frame(&self) -> Option<OverlayFrame> {
        let blank = self.rects.as_ref().is_some_and(|r| r.is_empty());
        (!blank).then(|| OverlayFrame {
            image: self.image,
            view: self.view,
            format: self.format,
            width: self.width,
            height: self.height,
            rects: self.rects.clone(),
        })
    }
}

/// One side's console, and what lies over its stream.
struct Side {
    side: SideId,
    /// `--browse` shell. `None` for a plain `--connect` session.
    shell: Option<Shell>,
    stream: StreamUi,
    /// The part of the slot on glass that shows this side, and since when its console stands there;
    /// `None` for its stream. `None` while that slot shows nothing of this side.
    drew: Option<(Rect, Option<Instant>)>,
}

pub struct SkiaOverlay {
    /// Set in `init`. After a failed init the run loop drops us, so mid-session this is `Some`.
    gpu: Option<Gpu>,
    slots: [Option<Slot>; 2],
    /// Slot of the last returned frame; the next render takes the other.
    current: usize,
    /// The consoles' faces, which the stream chrome draws in too.
    fonts: Option<Fonts>,
    /// Every side's console and chrome; the window's first side comes first.
    sides: Vec<Side>,
    /// Builds the console of a side opened later. `None` for a plain `--connect` session.
    more: Option<MoreConsoles>,
    /// Plays every console's menu sounds, mixed. `None` for a plain `--connect` session.
    sounds: Option<Sink>,
    console_cost: FrameCost,
    /// The compact map across the window, and the controller it is open for.
    compact: Option<(u32, crate::Map)>,
    compact_pace: Pace,
    /// The slot on glass shows the compact map.
    compact_drew: bool,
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
            fonts: None,
            sides: vec![Side::new(SideId::FIRST, None)],
            more: None,
            sounds: None,
            console_cost: FrameCost::default(),
            compact: None,
            compact_pace: Pace::default(),
            compact_drew: false,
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
        let sounds = pf_client_core::menu_sound::player::on_desktop();
        shell.play_sounds_on(sounds.clone());
        o.sounds = Some(sounds);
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

/// The scale of what lies over a stream in a part `height` px tall: the frame's, the console's size
/// for that height under Game Mode, and `ui`, the person's interface size.
fn chrome_scale(ctx: &FrameCtx, ui: f32, height: u32) -> f32 {
    let couch = ctx.game_mode.map_or(1.0, |steam| {
        crate::theme::scale_for(f64::from(height)) as f32 * steam
    });
    (ctx.scale * couch * ui).clamp(0.5, 4.0)
}

/// A console that is `idle` and drew into `part` less than [`IDLE_FRAME`] before `now` still stands
/// there. `drew` is [`Side::drew`].
fn console_stands(
    drew: Option<(Rect, Option<Instant>)>,
    part: Rect,
    idle: bool,
    now: Instant,
) -> bool {
    let since = drew.filter(|(at, _)| *at == part).and_then(|(_, at)| at);
    idle && since.is_some_and(|at| now.saturating_duration_since(at) < IDLE_FRAME)
}

/// The look `shell` last drew in, or the default one for a side without a console, and its map while
/// that is open over the stream.
fn over_stream<'a>(
    shell: &'a mut Option<Shell>,
    plain: &'a crate::theme::Frame,
    ctx: &'a FrameCtx,
) -> (&'a crate::theme::Frame, Option<OpenMap<'a>>) {
    let size = (ctx.part.w, ctx.part.h);
    match shell {
        Some(shell) => shell.over_stream(size, ctx.height, ctx.pads),
        None => (plain, None),
    }
}

/// The compact map over a split window, drawn by any console in its look.
fn over_window<'a>(
    compact: &'a mut Option<(u32, crate::Map)>,
    sides: &'a [Side],
    ctxs: &'a [FrameCtx],
) -> Option<OpenMap<'a>> {
    let (_, map) = compact.as_mut().filter(|_| ctxs.len() > 1)?;
    let shell = sides.iter().find_map(|s| s.shell.as_ref())?;
    let pads = ctxs.iter().map(|c| c.pads).find(|p| !p.is_empty());
    let size = (ctxs[0].width, ctxs[0].height);
    Some(shell.over_window(map, size, pads.unwrap_or_default()))
}

impl Side {
    fn new(side: SideId, shell: Option<Shell>) -> Side {
        Side {
            side,
            shell,
            stream: StreamUi::default(),
            drew: None,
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
                let ring = &mut self.stream.ring;
                if ring.open() && !chord {
                    if let Some(key) = key_of(*sc) {
                        return ring.key(key, *repeat);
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
    fn handle_menu(&mut self, event: MenuEvent) -> Option<Feel> {
        // ☰ moves nothing, not even the glyph legend or the ring's idle clock.
        if event == MenuEvent::Menu {
            return None;
        }
        // menu_rx is pad-only (keyboard goes through `key`): every event here is a pad's,
        // sent by place and read by the pad's letters.
        let event = (self.shell.as_ref()).map_or(event, |s| s.by_letters(event));
        if let Some(shell) = (self.shell.as_mut()).filter(|s| s.map_open().is_some()) {
            return shell.pad_menu(event);
        }
        if !self.console_visible() && self.stream.ring.open() {
            let pulse = self.stream.ring.menu(event);
            let pulse = match &self.shell {
                Some(s) => s.felt(pulse),
                None => pulse,
            };
            return pulse.map(Feel::pad);
        }
        if self.console_visible() {
            self.shell.as_mut().and_then(|s| s.pad_menu(event))
        } else {
            None
        }
    }

    /// The console takes the pointer while visible or while its map is open over the stream,
    /// the open ring otherwise. The one that skips an event drops its finger, so no gesture
    /// outlives a switch.
    fn handle_pointer(&mut self, input: PointerInput) -> bool {
        if self.console_visible() {
            self.stream.let_go();
            return self.shell.as_mut().is_some_and(|s| s.pointer_input(input));
        }
        if let Some(shell) = (self.shell.as_mut()).filter(|s| s.map_open().is_some()) {
            self.stream.let_go();
            return shell.pointer_input(input);
        }
        if let Some(shell) = &mut self.shell {
            shell.touch.reset();
        }
        self.stream.pointer(input)
    }

    fn text_input_active(&self) -> bool {
        self.console_visible() && self.shell.as_ref().is_some_and(Shell::editing)
    }

    fn session_phase(&mut self, phase: SessionPhase) {
        // A plain `--connect` session has the line that says how to leave too; the phase itself is
        // the console shell's.
        match &phase {
            SessionPhase::Streaming => self.stream.begin(Instant::now()),
            SessionPhase::Reconnecting(_) => self.stream.pause(),
            SessionPhase::Ended(_) => self.stream.end(),
            SessionPhase::Connecting
            | SessionPhase::AwaitingApproval(_)
            | SessionPhase::LaunchRefused(_) => {}
        }
        if let Some(shell) = &mut self.shell {
            shell.session_phase(phase);
        }
    }

    /// Brings what this side shows to `ctx`. Answers whether it shows anything, and whether its part
    /// has to be drawn again. An idle console stands for [`IDLE_FRAME`].
    fn show(&mut self, ctx: &FrameCtx, fonts: &Fonts, split: bool, now: Instant) -> (bool, bool) {
        if let Some(shell) = &mut self.shell {
            // The window may have moved to another display since the last frame.
            shell.device.native_mode = Some(ctx.native);
            shell.device.system_ui = ctx.game_mode.map_or(1.0, f64::from);
        }
        if let Some(shell) = self.shell.as_ref().filter(|s| !s.in_stream) {
            let stands = console_stands(self.drew, ctx.part, shell.idle(), now);
            return (true, !stands);
        }
        let draws = self.show_stream(ctx, fonts, split, now);
        // Another part, or its console, may be what the slot shows.
        (
            self.stream.shows(),
            draws || self.drew != Some((ctx.part, None)),
        )
    }

    /// The person's interface size: the console's live setting, else the stream's.
    fn ui_size(&self, ctx: &FrameCtx) -> f32 {
        self.shell.as_ref().map_or(ctx.ui_scale, Shell::person_ui)
    }

    /// Hands the stream's UI the facts of `ctx`. Answers whether it has to be drawn again. The ring's
    /// host actions ride the console command bus, as the power rows do.
    fn show_stream(&mut self, ctx: &FrameCtx, fonts: &Fonts, split: bool, now: Instant) -> bool {
        let says = ctx.exit_hint && self.stream.says_exit();
        let exit = says.then(|| exit_hint(ctx.shortcuts, ctx.pad.is_some()));
        let exit = exit.flatten();
        let facts = StreamFacts {
            size: (ctx.part.w, ctx.part.h),
            scale: chrome_scale(ctx, self.ui_size(ctx), ctx.part.h),
            now,
            stats: ctx.stats,
            stats_corner: ctx.stats_corner,
            stats_scale: ctx.stats_scale,
            exit: exit.as_deref(),
            hint: ctx.hint,
            notice: ctx.notice,
            pill_air: crate::stream::chrome::base::PILL_BOTTOM,
            access: ctx.access,
            mic: ctx.mic_notice,
            mute: ctx.audio_mute,
            held: ctx.held,
            pad: ctx.pad_pref.unwrap_or_default(),
            split,
            resizing: ctx.resizing,
            ring: ctx.ring,
        };
        if self.stream.ring.open() {
            let shell = self.shell.as_ref();
            let plays = shell.and_then(Shell::dialed_plays);
            let k = shell.map_or(1.0, |s| s.last_k);
            let picture = (plays.as_ref()).and_then(|p| crate::screens::map::picture(p, k));
            self.stream.ring.set_plays(plays.as_ref(), picture);
        }
        let plain = crate::theme::Frame::default();
        let (look, map) = over_stream(&mut self.shell, &plain, ctx);
        let draws = self.stream.set(&facts, map, look, fonts);
        for cmd in self.stream.ring.take_cmds() {
            if let Some(shell) = &mut self.shell {
                shell.send_cmd(cmd);
            }
        }
        draws
    }

    /// Draws what [`Self::show`] brought into the side's part of `canvas`.
    fn draw(&mut self, canvas: &skia_safe::Canvas, ctx: &FrameCtx, fonts: &Fonts) -> Painted<'_> {
        if let Some(shell) = self.shell.as_mut().filter(|s| !s.in_stream) {
            shell.render_part(canvas, ctx.part, fonts, ctx.pad, ctx.pad_pref, ctx.pads);
            return Painted::Whole;
        }
        let r = ctx.part;
        let clip = skia_safe::Rect::from_xywh(r.x as f32, r.y as f32, r.w as f32, r.h as f32);
        canvas.save();
        canvas.clip_rect(clip, None, false);
        canvas.translate((r.x as f32, r.y as f32));
        let plain = crate::theme::Frame::default();
        let (look, map) = over_stream(&mut self.shell, &plain, ctx);
        let painted = self.stream.frame(canvas, map, look, fonts);
        canvas.restore();
        painted
    }
}

impl Drop for SkiaOverlay {
    fn drop(&mut self) {
        self.release_gpu();
    }
}

impl Overlay for SkiaOverlay {
    fn release_gpu(&mut self) {
        // Drop backdrop offscreen surfaces/images before flushing and dropping `DirectContext`
        // so no GPU-backed Skia objects outlive the presenter's `VkDevice`.
        for side in &mut self.sides {
            if let Some(shell) = &mut side.shell {
                shell.release_gpu();
            }
            side.drew = None;
        }
        if let Some(gpu) = &mut self.gpu {
            for slot in self.slots.iter_mut().flat_map(Option::take) {
                // SAFETY: the view belongs to this slot and GPU resources are being released, so
                // no further recording can reference it; the flush/submit + queue guard below
                // retires any work that still could.
                unsafe { gpu.device.destroy_image_view(slot.view, None) };
                drop(slot.surface);
            }
            let _q = gpu.queue_lock.guard(); // queue external sync vs FFmpeg's pump
            let _ = gpu.context.flush_and_submit();
        }
        self.gpu = None;
        self.current = 0;
        self.compact_drew = false;
    }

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
        let mut shell = self.more.as_mut().and_then(|m| m.console(side, av1));
        if let (Some(shell), Some(sounds)) = (&mut shell, &self.sounds) {
            shell.play_sounds_on(sounds.clone());
        }
        self.sides.push(Side::new(side, shell));
    }

    fn close_side(&mut self, side: SideId) {
        let Some(at) = self.sides.iter().position(|s| s.side == side) else {
            return;
        };
        let mut gone = self.sides.remove(at);
        // Nothing else would end the pad session of a console that is gone.
        if let Some(shell) = gone.shell.as_mut() {
            shell.close_pad_session();
        }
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

    fn handle_menu(&mut self, side: SideId, event: MenuEvent) -> Option<Feel> {
        self.side_mut(side)?.handle_menu(event)
    }

    fn take_feel(&mut self, side: SideId) -> Option<Feel> {
        self.side_mut(side)?.shell.as_mut()?.take_feel()
    }

    fn handle_pointer(&mut self, side: SideId, input: PointerInput) -> bool {
        self.side_mut(side).is_some_and(|s| s.handle_pointer(input))
    }

    fn take_action(&mut self, side: SideId) -> Option<OverlayAction> {
        self.side_mut(side)?.shell.as_mut()?.take_action()
    }

    fn side_players(&mut self, side: SideId, numbers: &[u8]) {
        if let Some(s) = self.side_mut(side) {
            s.stream.players(numbers, Instant::now());
        }
    }

    fn ring_input(&mut self, side: SideId, input: RingInput) {
        if let Some(s) = self.side_mut(side) {
            s.stream.ring.input(input);
        }
    }

    fn ring_open(&self, side: SideId) -> bool {
        self.side(side).is_some_and(|s| s.stream.ring.open())
    }

    fn ring_visible(&self, side: SideId) -> bool {
        self.side(side).is_some_and(|s| s.stream.ring.visible())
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
        self.side_mut(side)?.stream.ring.take_command()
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

    fn leave_pad_session(&mut self, side: SideId) {
        if let Some(shell) = self.side_mut(side).and_then(|s| s.shell.as_mut()) {
            shell.close_pad_session();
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
            s.stream.ring.offer_split(s.shell.is_some());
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

    fn map_asked(&mut self, side: SideId) -> Option<Who> {
        self.shell_mut(side)?.map_asked()
    }

    fn ring_asked_map(&mut self, side: SideId) -> bool {
        self.side_mut(side)
            .is_some_and(|s| s.stream.ring.take_map())
    }

    fn open_compact(&mut self, sides: &Sides, pad: u32) {
        let plays = self.plays();
        let map = crate::Map::compact(sides, pad, |side| plays_of(&plays, side));
        self.compact = Some((pad, map));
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
        self.frame_at(sides, Instant::now())
    }
}

impl SkiaOverlay {
    /// The cache budget of the first console, else the default one.
    fn base_cache_bytes(&self) -> usize {
        (self.sides.iter().find_map(|s| s.shell.as_ref()))
            .map_or(crate::shell::DEFAULT_GPU_CACHE_BYTES, |s| s.gpu_cache_bytes)
    }

    /// One frame of the window at `now`: each side draws into its part of one slot, its console or
    /// what lies over its stream, and the compact map goes across them all. The image blends over
    /// the whole window, or where it was drawn on when no console is in it.
    ///
    /// While no part has to be drawn again the slot on glass is handed back, and the presenter skips
    /// its present. Otherwise every part draws into the other slot. `None` with nothing to show.
    fn frame_at(&mut self, ctxs: &[FrameCtx], now: Instant) -> Result<Option<OverlayFrame>> {
        let Some(first) = ctxs.first() else {
            return Ok(None);
        };
        let (width, height, ten_bit) = (first.width, first.height, first.ten_bit);
        let ctx_of = |side: SideId| ctxs.iter().find(|c| c.side == side);
        let base = self.base_cache_bytes();
        let fonts = self.fonts.as_ref().expect("init ran");
        let (mut shows, mut draws, mut consoles) = (false, false, 0);
        for side in &mut self.sides {
            let Some(ctx) = ctx_of(side.side) else {
                side.drew = None;
                continue;
            };
            let (any, new) = side.show(ctx, fonts, ctxs.len() > 1, now);
            (shows, draws) = (shows || any, draws || new);
            consoles += usize::from(side.console_visible());
        }
        let map = over_window(&mut self.compact, &self.sides, ctxs);
        let compact = map.is_some();
        let map_draws = map.map_or(self.compact_drew, |mut m| m.needs_frame(fonts));
        let map_dt = self.compact_pace.step(now, map_draws);
        if consoles == 0 {
            // A cost window never spans a stream: it would report minutes for a few frames.
            self.console_cost = FrameCost::default();
            // The console's covers stay cached through a stream only up to the unscaled budget.
            if let Some(gpu) = &mut self.gpu {
                set_cache_limit(&mut gpu.context, base);
            }
        }
        if !shows && !compact {
            // What the slots hold is on glass no more.
            self.sides.iter_mut().for_each(|s| s.drew = None);
            self.compact_drew = false;
            return Ok(None);
        }
        let on_glass = (self.slots[self.current].as_ref())
            .filter(|s| (s.width, s.height, s.ten_bit) == (width, height, ten_bit));
        if let Some(slot) = on_glass.filter(|_| !draws && !map_draws) {
            return Ok(slot.frame());
        }

        let began = Instant::now();
        // Other slot: the presenter may still be sampling this one (one frame in flight).
        let next = 1 - self.current;
        self.ensure_slot(next, width, height, ten_bit)?;
        let slot = self.slots[next].as_mut().expect("just ensured");
        let fonts = self.fonts.as_ref().expect("init ran");
        // Skia hints a face at the size it is asked for, so every drawer sizes its own and nothing
        // scales the canvas: a magnified 14 px glyph is mush.
        let canvas = slot.surface.canvas();
        canvas.clear(skia_safe::Color::TRANSPARENT);
        // One clock tick per window frame, however many consoles draw.
        fonts.begin_frame();
        let (mut rects, mut ks) = (Some(Vec::new()), Vec::new());
        for side in &mut self.sides {
            let Some(ctx) = ctx_of(side.side) else {
                continue;
            };
            rects = match side.draw(canvas, ctx, fonts) {
                Painted::Rects(on) => rects.map(|all| [all, on.to_vec()].concat()),
                Painted::Whole => None,
            };
            let console = side.console_visible();
            side.drew = Some((ctx.part, console.then_some(now)));
            ks.extend((side.shell.as_ref().filter(|_| console)).map(|s| s.last_k));
        }
        if let Some(map) = over_window(&mut self.compact, &self.sides, ctxs) {
            map.draw(canvas, fonts, map_dt);
            rects = None;
        }
        self.compact_drew = compact;
        slot.rects = (rects.filter(|r| apart(r))).map(|r| r.iter().map(vk_rect).collect());
        if let Some(gpu) = &mut self.gpu {
            if !ks.is_empty() {
                set_cache_limit(&mut gpu.context, crate::shell::gpu_cache_budget(base, ks));
            }
            flush(gpu, slot);
        }
        self.current = next;
        if let (1, [_]) = (consoles, ctxs) {
            let took = began.elapsed();
            // A console alone in the window rests from the end of its frame on.
            for (_, console) in self.sides.iter_mut().filter_map(|s| s.drew.as_mut()) {
                *console = console.map(|at| at + took);
            }
            if let Some(r) = self.console_cost.add(took, now + took) {
                tracing::debug!(
                    width,
                    height,
                    frames = r.frames,
                    mean_ms = %format_args!("{:.1}", r.mean_ms),
                    peak_ms = %format_args!("{:.1}", r.peak_ms),
                    "console frame cost"
                );
            }
        }
        Ok(self.slots[next].as_ref().and_then(Slot::frame))
    }
}

/// No ink lies in two of `rects` as the presenter blends them, each on its own: twice is too much.
/// A rectangle has a pixel to spare around its ink, and the presenter takes one more around it.
fn apart(rects: &[skia_safe::IRect]) -> bool {
    rects.iter().enumerate().all(|(i, a)| {
        let near = |b: &skia_safe::IRect| {
            skia_safe::IRect::intersects(&a.with_outset((1, 1)), &b.with_inset((1, 1)))
        };
        rects.iter().enumerate().all(|(j, b)| i == j || !near(b))
    })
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
        let size = (width.max(1) as i32, height.max(1) as i32);
        // A test has no device and draws on the CPU.
        #[cfg(test)]
        if self.gpu.is_none() {
            self.slots[i] = Some(Slot {
                surface: skia_safe::surfaces::raster_n32_premul(size).expect("a raster"),
                image: avk::Image::null(),
                view: avk::ImageView::null(),
                format: avk::Format::B8G8R8A8_UNORM,
                width,
                height,
                ten_bit,
                rects: None,
            });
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
            size,
            if ten_bit {
                skia_safe::ColorType::RGBAF16
            } else {
                skia_safe::ColorType::N32
            },
            skia_safe::AlphaType::Premul,
            None,
        );
        let mut surface = match gpu::surfaces::render_target(
            &mut gpu.context,
            gpu::Budgeted::No,
            &info,
            None,
            SurfaceOrigin::TopLeft,
            None,
            false,
            None,
        ) {
            Some(s) => s,
            None if gpu.context.abandoned() => {
                return Err(anyhow::Error::new(avk::Result::ERROR_DEVICE_LOST)
                    .context("Skia render-target surface"));
            }
            None => anyhow::bail!("Skia render-target surface"),
        };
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
    use crate::theme::test_fonts;
    use punktfunk_core::hud::HudCorner;

    /// The faces a test draws in.
    fn dressed(mut o: SkiaOverlay) -> SkiaOverlay {
        o.fonts = Some(test_fonts(&[]));
        o
    }

    /// Whether a frame of `ctxs` at `now` draws, and what it hands the presenter.
    fn frame(o: &mut SkiaOverlay, ctxs: &[FrameCtx], now: Instant) -> (bool, Option<OverlayFrame>) {
        let before = o.current;
        let frame = o.frame_at(ctxs, now).expect("a frame");
        (o.current != before, frame)
    }

    /// Frames of `ctxs` until one asks for no other. Answers the last one.
    fn rest(o: &mut SkiaOverlay, ctxs: &[FrameCtx], now: &mut Instant) -> Option<OverlayFrame> {
        for _ in 0..240 {
            *now += Duration::from_nanos(1_000_000_000 / 60);
            if let (false, frame) = frame(o, ctxs, *now) {
                return frame;
            }
        }
        panic!("the overlay does not come to rest");
    }

    fn options() -> ConsoleOptions {
        let mut opts = ConsoleOptions::desktop("deck".into(), false);
        let store = crate::SnapshotStore::new(Default::default(), Vec::new());
        opts.store = Some(Arc::new(store));
        opts
    }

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
        let side = Side::new(SideId::FIRST, None);
        let ui = side.ui_size(&ctx);
        ctx.scale = 1.5;
        assert_eq!(chrome_scale(&ctx, ui, 2160), 1.5);
        ctx.scale = 1.0;
        ctx.game_mode = Some(1.0);
        assert_eq!(
            chrome_scale(&ctx, ui, 800),
            1.0,
            "the Deck's panel is unchanged"
        );
        assert_eq!(chrome_scale(&ctx, ui, 2160), 2.7);
        ctx.game_mode = Some(1.25);
        ctx.ui_scale = 1.25;
        let ui = side.ui_size(&ctx);
        assert_eq!(ui, 1.25, "no console: the stream's size");
        assert!((chrome_scale(&ctx, ui, 1080) - 1.35 * 1.25 * 1.25).abs() < 1e-5);
        assert_eq!(chrome_scale(&ctx, ui, 2160), 4.0);
    }

    const WHOLE: Rect = Rect {
        x: 0,
        y: 0,
        w: 1280,
        h: 800,
    };

    /// Whatever the run loop says of who is on a lone side, its chrome shows no tags and no loss, and
    /// the slot on glass stands.
    #[test]
    fn one_side_shows_no_players() {
        let shortcuts = pf_client_core::shortcuts::Shortcuts::default();
        let ctx = [FrameCtx {
            hint: Some("Click to capture"),
            ..hint_only(&shortcuts, WHOLE)
        }];
        let (mut o, now) = (dressed(SkiaOverlay::new()), Instant::now());
        let (_, before) = frame(&mut o, &ctx, now);
        let before = before.expect("the hint").rects.expect("a pill alone");
        assert_eq!(before.len(), 1);
        for numbers in [&[1, 2][..], &[]] {
            o.side_players(SideId::FIRST, numbers);
            let (drew, after) = frame(&mut o, &ctx, now);
            assert!(!drew, "{numbers:?}");
            assert_eq!(after.expect("the hint").rects, Some(before.clone()));
        }
    }

    /// A map that closes leaves nothing else changed, and its last frame is not handed back. An open
    /// map that nobody moves in stands on glass and asks for no frame.
    #[test]
    fn a_closed_map_redraws_the_slot() {
        use pf_client_core::sides::{Sides, Who};
        let shortcuts = pf_client_core::shortcuts::Shortcuts::default();
        let ctx = [FrameCtx {
            hint: Some("Click to capture"),
            ..hint_only(&shortcuts, WHOLE)
        }];
        let (o, _handles) = SkiaOverlay::console(options(), ConsoleEntry::Home).expect("console");
        let (mut o, mut now) = (dressed(o), Instant::now());
        o.session_phase(SideId::FIRST, SessionPhase::Streaming);
        let closed = rest(&mut o, &ctx, &mut now).expect("the hint").rects;
        assert!(closed.is_some(), "a pill alone names its rectangle");
        let sides = Sides::new(4);
        o.set_sides(&sides);
        o.open_map(SideId::FIRST, &sides, Who::Pad(1));
        let open = rest(&mut o, &ctx, &mut now).expect("the map");
        assert!(open.rects.is_none(), "the map blends over the window");
        o.close_map(SideId::FIRST);
        let (drew, after) = frame(&mut o, &ctx, now);
        assert!(drew);
        assert_eq!(after.expect("the hint").rects, closed);
    }

    /// The exit hint's words are part of what the slot shows: a pad plugged in while the hint
    /// is up swaps them, though nothing else moved.
    #[test]
    fn new_exit_hint_words_redraw_the_slot() {
        use pf_client_core::shortcuts::{defaults, Client};
        let shortcuts = defaults(Client::Desktop, false, "");
        let keyboard = [hint_only(&shortcuts, WHOLE)];
        let pad = [FrameCtx {
            pad: Some("Pad"),
            ..hint_only(&shortcuts, WHOLE)
        }];
        let (mut o, now) = (dressed(SkiaOverlay::new()), Instant::now());
        o.session_phase(SideId::FIRST, SessionPhase::Streaming);
        assert!(frame(&mut o, &keyboard, now).0);
        assert!(!frame(&mut o, &keyboard, now).0);
        assert!(frame(&mut o, &pad, now).0);
    }

    /// A split slot is handed back while each part shows what it drew: an idle console
    /// within its frame interval, or a stream's chrome that did not change. Anything else in
    /// any part redraws the slot.
    #[test]
    fn a_split_part_redraws_only_when_it_changed() {
        let left = Rect { w: 640, ..WHOLE };
        let right = Rect { x: 640, ..left };
        let mut now = Instant::now();
        let console = |drew| Some((left, Some(drew)));
        let rows = [
            ("an idle console just drawn", console(now), left, true, true),
            ("a console in use", console(now), left, false, false),
            (
                "an idle console past its interval",
                console(now - IDLE_FRAME),
                left,
                true,
                false,
            ),
            (
                "a console in another part",
                console(now),
                right,
                true,
                false,
            ),
            (
                "a stream ends to its console",
                Some((left, None)),
                left,
                true,
                false,
            ),
            ("nothing drawn yet", None, left, true, false),
        ];
        for (name, drawn, part, idle, shows) in rows {
            assert_eq!(console_stands(drawn, part, idle, now), shows, "{name}");
        }

        let shortcuts = pf_client_core::shortcuts::Shortcuts::default();
        let mut sides = pf_client_core::sides::Sides::new(2);
        let b = sides.open(pf_client_core::sides::Who::Keyboard).unwrap();
        let mut o = dressed(SkiaOverlay::new());
        o.open_side(b);
        let of = |hint| {
            let other = FrameCtx {
                side: b,
                hint: Some("Guest"),
                ..hint_only(&shortcuts, right)
            };
            [
                FrameCtx {
                    hint,
                    ..hint_only(&shortcuts, left)
                },
                other,
            ]
        };
        assert!(frame(&mut o, &of(None), now).0, "the first");
        assert!(!frame(&mut o, &of(None), now).0, "the same chrome");
        let (drew, new) = frame(&mut o, &of(Some("Click to capture")), now);
        assert!(drew, "a new pill");
        let rects = new.expect("two pills").rects.expect("no console");
        let sides = [left, right].map(|part| {
            let inside = |x: i32| x >= part.x as i32 && x < (part.x + part.w) as i32;
            rects.iter().filter(|r| inside(r.offset.x)).count()
        });
        assert_eq!(sides, [1, 1], "each in its own part");
        let quiet = of(None).map(|ctx| FrameCtx { hint: None, ..ctx });
        let (drew, fading) = frame(&mut o, &quiet, now);
        assert!(drew && fading.is_some(), "both pills fade out");
        assert!(rest(&mut o, &quiet, &mut now).is_none(), "none left");
    }

    /// The presenter blends each rectangle by itself, so a pill over the resize scrim would blend
    /// twice: the whole window blends once instead.
    #[test]
    fn a_pill_over_the_scrim_blends_once() {
        let shortcuts = pf_client_core::shortcuts::Shortcuts::default();
        let (mut o, now) = (dressed(SkiaOverlay::new()), Instant::now());
        let pill = FrameCtx {
            hint: Some("Click to capture"),
            ..hint_only(&shortcuts, WHOLE)
        };
        let over = [FrameCtx {
            resizing: true,
            ..pill
        }];
        let rects = |frame: Option<OverlayFrame>| frame.expect("a frame").rects;
        assert!(rects(frame(&mut o, &over, now).1).is_none());
        assert!(rects(frame(&mut o, &[pill], now).1).is_some());
    }

    /// A side opened later gets a console of its own, which the binary hears of as it comes
    /// and goes. Each side's phase and ring are its own.
    #[test]
    fn each_side_has_its_own_console_and_ring() {
        use pf_client_core::sides::{Sides, Who};
        use std::cell::RefCell;
        use std::rc::Rc;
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
}
