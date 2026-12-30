//! The console's C ABI: the shared shell drawn by Skia's Metal backend into a texture Swift
//! hands over each display-link tick. Swift keeps the device, the queue and the drawables, and
//! presents after `punktfunk_console_frame` returns; Skia's work is already on that queue.
//!
//! The shell is bound to the thread that created it: `frame`, `wants_frame`, `menu`, `at_root`,
//! `holds_launch`, `pointer`, `key`, `text`, `phase` and `free` run there (the main thread).
//! `push`, `art`, `avatar`, `take_unlock`, `next_event` and `drain_cmds` are safe from any
//! thread. The JSON is `pf_console_ui::bridge`'s, which Android speaks too.

use crate::sides::{side_id, PunktfunkSides};
use pf_client_core::connect::ConnectOutcome;
use pf_client_core::console::{OverlayAction, SessionPhase};
use pf_client_core::haptics::{self, Feel};
use pf_client_core::library::ArtKind;
use pf_client_core::sides::board::Board;
use pf_client_core::sides::{MapAction, Who};
use pf_console_ui::bridge::{self, CreateOptions, Event, MenuCode, Pads, Published, Push, Routed};
use pf_console_ui::console::FrameCost;
use pf_console_ui::{
    Console, ConsoleEntry, ConsoleHandles, InputSource, Insets, Map, Platform, Prompt,
    SnapshotStore, Viewport,
};
use punktfunk_core::quic::v2::msg::{ProfileUnlock, UNLOCK_PASSWORD, UNLOCK_PASSWORD_MAX};
use skia_safe::gpu::{self, mtl, DirectContext, SurfaceOrigin};
use skia_safe::{Color, ColorType, Surface};
use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

/// A frame at most this often once the console is idle.
const IDLE_FRAME: Duration = Duration::from_micros(33_333);

/// What a layer's texture can wrap as: BGR10A2Unorm, RGB10A2Unorm (the Mac's), BGRA8Unorm.
const COLOR_TYPES: [ColorType; 3] = [
    ColorType::BGRA1010102,
    ColorType::RGBA1010102,
    ColorType::BGRA8888,
];

/// Safe-area insets in texture pixels.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PunktfunkInsets {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

// `punktfunk_console_push` kinds, each with the JSON it takes.

/// `[HostRow]` — the home carousel.
pub const PUNKTFUNK_CONSOLE_PUSH_HOSTS: u8 = 0;
/// `{"req": …, "phase": "Busy" | {"Failed": "why"} | {"Paired": {"key": "…"}}}`, `req` the
/// `Pair` or `RequestAccess` command's.
pub const PUNKTFUNK_CONSOLE_PUSH_PAIR: u8 = 1;
/// `WakeStatus` under the `Wake`'s `req`, or `null` when the wake ended.
pub const PUNKTFUNK_CONSOLE_PUSH_WAKE: u8 = 2;
/// A JSON string: a one-shot toast.
pub const PUNKTFUNK_CONSOLE_PUSH_NOTICE: u8 = 3;
/// `{"key": "…", "phase": SpeedPhase}` — the speed test on that host moved on.
pub const PUNKTFUNK_CONSOLE_PUSH_SPEED: u8 = 4;
/// Any JSON: a library fetch is starting for the shelf on screen.
pub const PUNKTFUNK_CONSOLE_PUSH_LIBRARY_BEGIN: u8 = 5;
/// `{"req": …, "phase": "Loading" | "Empty" | "Ready" | {"Error": {"title", "body",
/// "can_retry"}}}`, `req` the `FetchLibrary`'s.
pub const PUNKTFUNK_CONSOLE_PUSH_LIBRARY_PHASE: u8 = 6;
/// `{"req": …, "games": [LibraryGame]}` — the fetched catalog for that `FetchLibrary`.
pub const PUNKTFUNK_CONSOLE_PUSH_LIBRARY_GAMES: u8 = 7;
/// `{"req": …, "games": [LibraryGame]}` — the cached catalog, shown while the fetch runs.
pub const PUNKTFUNK_CONSOLE_PUSH_LIBRARY_CACHED: u8 = 8;
/// `[{"app_id": "steam:570", "state": "running"}]` — the host's running games.
pub const PUNKTFUNK_CONSOLE_PUSH_LIBRARY_RUNNING: u8 = 9;
/// `0` fresh, `1` waking, `2` offline.
pub const PUNKTFUNK_CONSOLE_PUSH_LIBRARY_STALE: u8 = 10;
/// `{"downloads": [{"app_id", "state", "done_bytes", …}], "grants": n}` — the host's
/// downloads, pushed before the same read's [`PUNKTFUNK_CONSOLE_PUSH_LIBRARY_RUNNING`].
pub const PUNKTFUNK_CONSOLE_PUSH_LIBRARY_DOWNLOADS: u8 = 19;
/// `Settings` changed elsewhere; the shell reads it on its next mutation. Not a save.
pub const PUNKTFUNK_CONSOLE_PUSH_SETTINGS: u8 = 11;
/// `[{id, name, overrides}]` — the preset catalog.
pub const PUNKTFUNK_CONSOLE_PUSH_PRESETS: u8 = 12;
/// `KnownHosts` — the records `punktfunk://` links are built from.
pub const PUNKTFUNK_CONSOLE_PUSH_KNOWN_HOSTS: u8 = 13;
/// `{"label", "pref", "pads": [..], "others": [..]}` — the connected controllers and the other
/// input devices; `pf_console_ui::bridge::PadsJson` has the fields.
pub const PUNKTFUNK_CONSOLE_PUSH_PADS: u8 = 14;
/// `{}` for Home, else one key holding a `HostRow`: `library` (its shelf), `stream` (the shelf
/// plus a connect to its desktop) or `pair` (its Pair screen). Re-roots on the next frame.
pub const PUNKTFUNK_CONSOLE_PUSH_NAVIGATE: u8 = 15;
/// `{"id", "title", "message", "choices": [..]}` — a question over the top screen; the
/// answer comes back as the `PromptAnswer` command.
pub const PUNKTFUNK_CONSOLE_PUSH_PROMPT: u8 = 16;
/// `[{"heading", "text"}]` — what this app bundles, for the Licences screen. The answer to
/// the `LoadLicenses` command.
pub const PUNKTFUNK_CONSOLE_PUSH_LICENSES: u8 = 17;
/// `{"held": [..], "axes": [[name, v]]}` — the pad's reading while the `PadTest` command is on.
pub const PUNKTFUNK_CONSOLE_PUSH_PAD_TEST: u8 = 18;
/// `{"fp_hex": "…", "answer": ProfilesAnswer}` — the answer to the `FetchProfiles` command:
/// `{"Listed": [rows]}`, `"NoProfiles"` or `{"Failed": "why"}`.
pub const PUNKTFUNK_CONSOLE_PUSH_PROFILES: u8 = 20;
/// `{"fp_hex": "…", "profile": "…", "answer": HiddenAnswer}` — the answer to the `FetchHidden`
/// command: `{"Listed": [LibraryGame]}` or `{"Failed": "why"}`.
pub const PUNKTFUNK_CONSOLE_PUSH_HIDDEN: u8 = 21;
/// `HideAnswer` — the answer to the `SetHidden` command, echoing its host, profile and title.
pub const PUNKTFUNK_CONSOLE_PUSH_HIDE: u8 = 22;
/// A JSON string: the host's sentence for the held launch it did not start.
pub const PUNKTFUNK_CONSOLE_PUSH_LAUNCH_REFUSED: u8 = 23;
/// A JSON string: this device's code, once its identity has loaded.
pub const PUNKTFUNK_CONSOLE_PUSH_DEVICE_CODE: u8 = 24;
/// `{"msg": "…", "refused": "<reject token>" | null, "trust_rejected": bool}` — the dial the
/// console raised failed.
pub const PUNKTFUNK_CONSOLE_PUSH_DIAL_END: u8 = 25;
/// `{"fp_hex": "…", "id": "<profile>", "answer": "Refused" | {"Failed": "<why>"}}` — a profile
/// wake that did not start its seat.
pub const PUNKTFUNK_CONSOLE_PUSH_SEAT_WAKE: u8 = 26;
/// `{"req": RequestKey, "phase": "Connecting" | "AwaitingApproval" | {"Live": {"leave": "…" |
/// null}} | null}` — the pad session of the `PadSession` command moved on, or with `null`
/// ended. `leave` is the line that says how a controller leaves.
pub const PUNKTFUNK_CONSOLE_PUSH_PAD_SESSION: u8 = 27;
/// Any JSON: the stream under the console has its first picture, so a launch hold's limits start.
/// Saying it again changes nothing.
pub const PUNKTFUNK_CONSOLE_PUSH_FIRST_PICTURE: u8 = 28;

// cbindgen writes these as literals; each is its kind's code in the shared `bridge::Push`.
const _: () = {
    assert!(PUNKTFUNK_CONSOLE_PUSH_HOSTS == Push::Hosts as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_PAIR == Push::Pair as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_WAKE == Push::Wake as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_NOTICE == Push::Notice as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_SPEED == Push::Speed as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_LIBRARY_BEGIN == Push::LibraryBegin as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_LIBRARY_PHASE == Push::LibraryPhase as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_LIBRARY_GAMES == Push::LibraryGames as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_LIBRARY_CACHED == Push::LibraryCached as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_LIBRARY_RUNNING == Push::LibraryRunning as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_LIBRARY_STALE == Push::LibraryStale as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_SETTINGS == Push::Settings as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_PRESETS == Push::Presets as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_KNOWN_HOSTS == Push::KnownHosts as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_PADS == Push::Pads as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_NAVIGATE == Push::Navigate as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_PROMPT == Push::Prompt as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_LICENSES == Push::Licenses as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_PAD_TEST == Push::PadTest as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_LIBRARY_DOWNLOADS == Push::LibraryDownloads as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_PROFILES == Push::Profiles as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_HIDDEN == Push::Hidden as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_HIDE == Push::Hide as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_LAUNCH_REFUSED == Push::LaunchRefused as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_DEVICE_CODE == Push::DeviceCode as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_DIAL_END == Push::DialEnd as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_SEAT_WAKE == Push::SeatWake as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_PAD_SESSION == Push::PadSession as u8);
    assert!(PUNKTFUNK_CONSOLE_PUSH_FIRST_PICTURE == Push::FirstPicture as u8);
    assert!(Push::ALL.len() == PUNKTFUNK_CONSOLE_PUSH_FIRST_PICTURE as usize + 1);
};

/// The room `punktfunk_console_take_unlock` needs: the longest password the wire takes.
pub const PUNKTFUNK_CONSOLE_UNLOCK_MAX: usize = 512;
const _: () = assert!(PUNKTFUNK_CONSOLE_UNLOCK_MAX == UNLOCK_PASSWORD_MAX);

/// One console. Opaque to C.
pub struct PunktfunkConsole {
    owner: ThreadId,
    shell: Mutex<Shell>,
    handles: ConsoleHandles,
    store: Arc<SnapshotStore>,
    events: Mutex<VecDeque<Event>>,
    /// Pushed from any thread, read by the next frame.
    pads: Mutex<Pads>,
    navigate: Mutex<Option<ConsoleEntry>>,
    prompt: Mutex<Option<Prompt>>,
    ended: Mutex<Option<ConnectOutcome>>,
}

struct Shell {
    console: Console,
    context: DirectContext,
    published: Published,
    cost: FrameCost,
    clock: IdleClock,
    /// The colour type the layer's texture last wrapped as. Swift owns the format; Skia
    /// refuses a mismatch, so a refused wrap tries [`COLOR_TYPES`] and sticks with the one
    /// that takes.
    color_type: ColorType,
    /// The compact map this console draws for a controller with no side, and what it answered.
    compact: Option<Map>,
    compact_answer: Option<MapAction>,
}

/// The idle redraw's clock. `wants_frame` asks before Swift takes a drawable, and the frame
/// that follows judges and stamps by that same instant, so the interval between idle frames is
/// measured at one point of the tick.
#[derive(Default)]
struct IdleClock {
    /// When the last frame was drawn, and at what size.
    drawn: Option<(Instant, u32, u32)>,
    /// The instant `wants_frame` read on this tick, for the frame that follows.
    asked: Option<Instant>,
}

impl IdleClock {
    /// An idle console redraws at most every [`IDLE_FRAME`]; a new size draws at once.
    fn holds(&self, idle: bool, now: Instant, width: u32, height: u32) -> bool {
        self.drawn
            .is_some_and(|(at, w, h)| idle && now - at < IDLE_FRAME && (w, h) == (width, height))
    }

    /// `wants_frame` at `now`: whether a frame draws, with `now` kept for that frame.
    fn ask(&mut self, idle: bool, now: Instant, width: u32, height: u32) -> bool {
        self.asked = Some(now);
        !self.holds(idle, now, width, height)
    }

    /// The instant a frame judges and stamps by: the one this tick asked at, else `now`.
    fn tick(&mut self, now: Instant) -> Instant {
        self.asked.take().unwrap_or(now)
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The console, a name and an encoded image, as the entry points taking one receive them.
/// `None` when any is missing.
///
/// # Safety
/// `c` is NULL or live; `name` is NULL or a NUL-terminated string; `bytes` is `len` readable bytes.
unsafe fn image_args<'a>(
    c: *const PunktfunkConsole,
    name: *const c_char,
    bytes: *const u8,
    len: usize,
) -> Option<(&'a PunktfunkConsole, &'a str, Vec<u8>)> {
    // SAFETY: live and NUL-terminated per this function's contract.
    let (c, name) = (unsafe { c.as_ref() }?, unsafe { str_arg(name) }?);
    if bytes.is_null() || len == 0 {
        return None;
    }
    // SAFETY: `len` readable bytes per this function's contract.
    let bytes = unsafe { std::slice::from_raw_parts(bytes, len) }.to_vec();
    Some((c, name, bytes))
}

/// Run `f`, turning a panic into `default`: unwinding across the C boundary is undefined.
pub(crate) fn guard<T>(default: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(default)
}

/// # Safety
/// `p` is NULL or a NUL-terminated string.
pub(crate) unsafe fn str_arg<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    // SAFETY: non-NULL and NUL-terminated per this function's contract.
    unsafe { CStr::from_ptr(p) }.to_str().ok()
}

fn json<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
    match serde_json::from_str(text) {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::error!("console: bad JSON from Swift: {e} in {text:.200}");
            None
        }
    }
}

pub(crate) fn out_string(s: String) -> *mut c_char {
    CString::new(s).map_or(std::ptr::null_mut(), CString::into_raw)
}

impl PunktfunkConsole {
    /// The shell, if this is its thread.
    fn shell(&self) -> Option<MutexGuard<'_, Shell>> {
        if std::thread::current().id() != self.owner {
            tracing::error!("console: called off the thread that created it; ignored");
            return None;
        }
        Some(lock(&self.shell))
    }

    /// Queue what the shell raised. `true` = it asked to quit.
    fn publish(&self, shell: &mut Shell) -> bool {
        let mut quit = false;
        let mut events = lock(&self.events);
        let Shell {
            console, published, ..
        } = shell;
        published.publish(console, &self.store, |e| {
            quit |= matches!(e, Event::Action(OverlayAction::Quit));
            events.push_back(e);
        });
        quit
    }
}

/// Build a console over Swift's Metal device and queue. `options_json` is the bridge's
/// `CreateOptions`. NULL if the JSON or Skia's Metal context fails; the log says which.
///
/// # Safety
/// `options_json` is a NUL-terminated string. `mtl_device` and `mtl_queue` are a live
/// `id<MTLDevice>` and an `id<MTLCommandQueue>` on it; the console retains both.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_new(
    options_json: *const c_char,
    mtl_device: *mut c_void,
    mtl_queue: *mut c_void,
) -> *mut PunktfunkConsole {
    guard(std::ptr::null_mut(), || {
        // SAFETY: NUL-terminated per this function's contract.
        let Some(opts) = unsafe { str_arg(options_json) }.and_then(json::<CreateOptions>) else {
            return std::ptr::null_mut();
        };
        if mtl_device.is_null() || mtl_queue.is_null() {
            return std::ptr::null_mut();
        }
        let (opts, entry, store) = opts.into_console(Platform::Apple);
        let cache_bytes = opts.gpu_cache_bytes;
        // SAFETY: a live device and a queue on it, per this function's contract; Skia retains
        // both for the context's lifetime.
        let backend =
            unsafe { mtl::BackendContext::new(mtl_device.cast_const(), mtl_queue.cast_const()) };
        let Some(mut context) = gpu::direct_contexts::make_metal(&backend, None) else {
            tracing::error!("console: Skia's Metal context did not come up");
            return std::ptr::null_mut();
        };
        context.set_resource_cache_limit(cache_bytes);
        let handles = ConsoleHandles::new();
        let mut console = match Console::new(opts, entry, &handles) {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("console: {e:#}");
                return std::ptr::null_mut();
            }
        };
        let output = store.clone();
        console.play_sounds_on(crate::menu_sound::sink(move || {
            output.snapshot().0.speaker_device
        }));
        let published = Published::new(&console, &store);
        Box::into_raw(Box::new(PunktfunkConsole {
            owner: std::thread::current().id(),
            shell: Mutex::new(Shell {
                console,
                context,
                published,
                cost: FrameCost::default(),
                clock: IdleClock::default(),
                color_type: ColorType::BGRA1010102,
                compact: None,
                compact_answer: None,
            }),
            handles,
            store,
            events: Mutex::new(VecDeque::new()),
            pads: Mutex::new((None, None, Vec::new())),
            navigate: Mutex::new(None),
            prompt: Mutex::new(None),
            ended: Mutex::new(None),
        }))
    })
}

/// Free a console. NULL is a no-op. Off the creating thread it leaks rather than drop the
/// shell there.
///
/// # Safety
/// `c` is NULL or from `punktfunk_console_new`, and is not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_free(c: *mut PunktfunkConsole) {
    guard((), || {
        if c.is_null() {
            return;
        }
        // SAFETY: from `punktfunk_console_new` and not used again, per the contract.
        let c = unsafe { Box::from_raw(c) };
        if std::thread::current().id() != c.owner {
            tracing::error!("console: freed off the thread that created it; leaked");
            std::mem::forget(c);
        }
    })
}

/// Draw one frame into `mtl_texture` (`width`×`height`) and submit it to the queue.
/// `scale` is device pixels per design unit; `0` takes the shell's own formula. `false` =
/// nothing drawn (idle, or the texture could not be wrapped): present nothing.
///
/// # Safety
/// `c` is live. `mtl_texture` is an `id<MTLTexture>` from the console's device, render-target
/// usable, BGR10A2Unorm, RGB10A2Unorm or BGRA8Unorm, at least `width`×`height`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_frame(
    c: *const PunktfunkConsole,
    mtl_texture: *mut c_void,
    width: u32,
    height: u32,
    insets: PunktfunkInsets,
    scale: f64,
) -> bool {
    guard(false, || {
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return false;
        };
        let Some(mut shell) = c.shell() else {
            return false;
        };
        if mtl_texture.is_null() || width == 0 || height == 0 {
            return false;
        }
        if let Some(entry) = lock(&c.navigate).take() {
            shell.console.navigate(entry);
        }
        if let Some(prompt) = lock(&c.prompt).take() {
            shell.console.prompt(prompt);
        }
        if let Some(outcome) = lock(&c.ended).take() {
            shell.console.session_phase(SessionPhase::Ended(outcome));
        }
        let now = shell.clock.tick(Instant::now());
        if shell.clock.holds(shell.console.idle(), now, width, height) {
            return false;
        }
        let started = Instant::now();
        // SAFETY: a live texture from this device, per the contract.
        let Some(mut surface) = (unsafe { wrap(&mut shell, mtl_texture, width, height) }) else {
            return false;
        };
        if shell
            .clock
            .drawn
            .is_none_or(|(_, w, h)| (w, h) != (width, height))
        {
            tracing::info!("console: drawing at {width}×{height}");
        }
        let viewport = Viewport {
            width,
            height,
            insets: Insets {
                left: insets.left.max(0.0),
                top: insets.top.max(0.0),
                right: insets.right.max(0.0),
                bottom: insets.bottom.max(0.0),
            },
            scale: (scale > 0.0).then_some(scale),
        };
        {
            let pads = lock(&c.pads);
            shell.console.frame(
                surface.canvas(),
                &viewport,
                pads.0.as_deref(),
                pads.1,
                &pads.2,
            );
        }
        drop(surface);
        let _ = shell.context.flush_and_submit();
        let done = Instant::now();
        shell.clock.drawn = Some((now, width, height));
        if let Some(r) = shell.cost.add(done - started, done) {
            tracing::info!(
                "console: {width}×{height}, {} frames in {:?} — {:.1} ms/frame mean, {:.1} ms peak",
                r.frames,
                r.window,
                r.mean_ms,
                r.peak_ms,
            );
        }
        c.publish(&mut shell);
        true
    })
}

/// `mtl_texture` as a Skia surface, in the colour type it last took.
///
/// # Safety
/// `mtl_texture` is a live `id<MTLTexture>` from the console's device, render-target usable, at
/// least `width`×`height`.
unsafe fn wrap(
    shell: &mut Shell,
    mtl_texture: *mut c_void,
    width: u32,
    height: u32,
) -> Option<Surface> {
    // SAFETY: a live texture from this device, per the contract; Skia retains it while the
    // render target lives.
    let info = unsafe { mtl::TextureInfo::new(mtl_texture.cast_const()) };
    let target = gpu::backend_render_targets::make_mtl((width as i32, height as i32), &info);
    for ct in std::iter::once(shell.color_type).chain(COLOR_TYPES) {
        let wrapped = gpu::surfaces::wrap_backend_render_target(
            &mut shell.context,
            &target,
            SurfaceOrigin::TopLeft,
            ct,
            None,
            None,
        );
        if wrapped.is_some() {
            shell.color_type = ct;
            return wrapped;
        }
    }
    tracing::error!("console: Skia could not wrap the {width}×{height} texture");
    None
}

/// Whether `punktfunk_console_frame` at `width`×`height` would draw now. Ask before taking a
/// drawable: a tick an idle console holds then takes none, and the frame that follows judges
/// by this call's instant. A pushed navigate, prompt or dial's end draws.
///
/// # Safety
/// `c` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_wants_frame(
    c: *const PunktfunkConsole,
    width: u32,
    height: u32,
) -> bool {
    guard(true, || {
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return false;
        };
        let Some(mut shell) = c.shell() else {
            return false;
        };
        let idle = shell.console.idle();
        let draws = shell.clock.ask(idle, Instant::now(), width, height);
        let pushed = lock(&c.navigate).is_some() || lock(&c.prompt).is_some();
        draws || pushed || lock(&c.ended).is_some()
    })
}

/// A discrete menu event: 0..3 move up/down/left/right, 4 confirm, 5 back, 6 secondary (Y),
/// 7 tertiary (X), 8 jump back (L1), 9 jump forward (R1), 10/11 a remote's OK down/up (acts
/// on release, held it is the card's menu), 12 ☰, 13 ⧉, 14 page back (L2), 15 page forward
/// (R2). `source` 1 = a pad (its glyphs), 0 = a remote or keyboard. `false` = Back at the
/// root: the press is the system's.
///
/// # Safety
/// `c` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_menu(
    c: *const PunktfunkConsole,
    event: u8,
    source: u8,
) -> bool {
    guard(true, || {
        let Some(code) = bridge::menu_code(event) else {
            return true;
        };
        let source = if source == 1 {
            InputSource::Pad
        } else {
            InputSource::Keys
        };
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return true;
        };
        let Some(mut shell) = c.shell() else {
            return true;
        };
        if let (Some(map), MenuCode::Menu(ev)) = (shell.compact.as_mut(), code) {
            shell.compact_answer = map.menu(ev).or(shell.compact_answer);
            return true;
        }
        let pulse = match code {
            MenuCode::Ok(down) => shell.console.ok(down, source),
            MenuCode::Menu(ev) => shell.console.menu(ev, source),
        };
        if let Some(p) = pulse {
            lock(&c.events).push_back(Event::Feel(p));
        }
        !c.publish(&mut shell)
    })
}

/// Whether a Back would leave the console rather than pop a screen. A tvOS host binds the
/// Menu button only while this is false, so at the root the press reaches the system.
///
/// # Safety
/// `c` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_at_root(c: *const PunktfunkConsole) -> bool {
    guard(true, || {
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return true;
        };
        c.shell().is_none_or(|shell| shell.console.at_root())
    })
}

/// Whether the console's launch hold is up. The app keeps the console over the stream it
/// dialled while this is true, and gives the stream the screen once it is false.
///
/// # Safety
/// `c` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_holds_launch(c: *const PunktfunkConsole) -> bool {
    guard(false, || {
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return false;
        };
        c.shell().is_some_and(|shell| shell.console.holds_launch())
    })
}

/// Touch or mouse in texture pixels: kind 0 move, 1 primary down (a mouse, acts at once),
/// 2 primary up, 3 secondary down (= Back), 4 wheel (`dy` steps, + = up), 5 cancel,
/// 6 primary down from a finger — deferred, so a swipe scrolls instead. `true` = consumed.
/// While the compact map is held, which a controller answers, the pointer acts on nothing.
///
/// # Safety
/// `c` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_pointer(
    c: *const PunktfunkConsole,
    kind: u8,
    x: f32,
    y: f32,
    dy: f32,
) -> bool {
    guard(false, || {
        let Some(input) = bridge::pointer_code(kind, x, y, dy) else {
            return false;
        };
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return false;
        };
        let Some(mut shell) = c.shell() else {
            return false;
        };
        if shell.compact.is_some() {
            return true;
        }
        let used = shell.console.pointer(input);
        c.publish(&mut shell);
        used
    })
}

/// A hardware key: 0..3 left/right/up/down, 4 return, 5 space, 6 escape, 7 backspace,
/// 8 page up, 9 page down, 10 tab, 11 Y, 12 X. `true` = consumed.
///
/// # Safety
/// `c` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_key(
    c: *const PunktfunkConsole,
    key: u8,
    shift: bool,
    repeat: bool,
) -> bool {
    guard(false, || {
        let Some(key) = bridge::key_code(key) else {
            return false;
        };
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return false;
        };
        let Some(mut shell) = c.shell() else {
            return false;
        };
        let used = shell.console.key(key, shift, repeat);
        c.publish(&mut shell);
        used
    })
}

/// Typed text while the console reports `editing`.
///
/// # Safety
/// `c` is live; `utf8` is a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_text(c: *const PunktfunkConsole, utf8: *const c_char) {
    guard((), || {
        // SAFETY: live and NUL-terminated per the contract.
        let (Some(c), Some(text)) = (unsafe { c.as_ref() }, unsafe { str_arg(utf8) }) else {
            return;
        };
        let Some(mut shell) = c.shell() else {
            return;
        };
        shell.console.text(text);
        c.publish(&mut shell);
    })
}

/// Where the session the console asked for stands: 0 connecting, 1 streaming, 2 failed,
/// 3 ended (`message` NULL or empty = clean), 4 reconnecting, 6 awaiting approval. A refusal
/// the host typed goes as `PUNKTFUNK_CONSOLE_PUSH_DIAL_END`.
///
/// # Safety
/// `c` is live; `message` is NULL or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_phase(
    c: *const PunktfunkConsole,
    phase: u8,
    message: *const c_char,
) {
    guard((), || {
        // SAFETY: live and NULL-or-NUL-terminated per the contract.
        let (Some(c), msg) = (unsafe { c.as_ref() }, unsafe { str_arg(message) }) else {
            return;
        };
        let Some(phase) = bridge::phase_code(phase, msg.unwrap_or("")) else {
            return;
        };
        let Some(mut shell) = c.shell() else {
            return;
        };
        shell.console.session_phase(phase);
        c.publish(&mut shell);
    })
}

/// The window's sides changed, or this console first hears them: `side` is the one it draws.
/// The board groups by side, the hint tray offers the map, and an open map follows.
///
/// # Safety
/// `c` and `s` are live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_set_sides(
    c: *const PunktfunkConsole,
    s: *const PunktfunkSides,
    side: u32,
) {
    guard((), || {
        // SAFETY: live per the contract.
        let (Some(c), Some(s)) = (unsafe { c.as_ref() }, unsafe { s.as_ref() }) else {
            return;
        };
        let Some(mut shell) = c.shell() else {
            return;
        };
        let inner = s.inner();
        (shell.console).set_sides(inner.window.sides(), side_id(side), inner.plays());
        if let Some(map) = shell.compact.as_mut() {
            map.refresh(inner.window.sides(), inner.plays());
        }
    })
}

/// Opens the map over this console for controller `pad`, or for the keyboard. Until it closes,
/// send this console only that one's menu events. Nothing opens before
/// `punktfunk_console_set_sides`.
///
/// # Safety
/// `c` and `s` are live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_open_map(
    c: *const PunktfunkConsole,
    s: *const PunktfunkSides,
    keyboard: bool,
    pad: i32,
) {
    guard((), || {
        // SAFETY: live per the contract.
        let (Some(c), Some(s)) = (unsafe { c.as_ref() }, unsafe { s.as_ref() }) else {
            return;
        };
        let Some(mut shell) = c.shell() else {
            return;
        };
        let who = if keyboard {
            Who::Keyboard
        } else {
            Who::Pad(pad as u32)
        };
        shell.console.open_map(s.inner().window.sides(), who);
    })
}

/// Holds the compact map for controller `pad`, which has no side during a split: this
/// console's menu events go to it, and `punktfunk_console_frame_map` draws it, until it answers.
///
/// # Safety
/// `c` and `s` are live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_open_compact(
    c: *const PunktfunkConsole,
    s: *const PunktfunkSides,
    pad: i32,
) {
    guard((), || {
        // SAFETY: live per the contract.
        let (Some(c), Some(s)) = (unsafe { c.as_ref() }, unsafe { s.as_ref() }) else {
            return;
        };
        let Some(mut shell) = c.shell() else {
            return;
        };
        let inner = s.inner();
        shell.compact = Some(Map::compact(
            inner.window.sides(),
            pad as u32,
            inner.plays(),
        ));
    })
}

/// Who the open map is for: 0 none, 1 the keyboard, 2 the controller written to `pad`. The
/// compact map counts.
///
/// # Safety
/// `c` is live; `pad` is NULL or a writable `int32_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_map_who(
    c: *const PunktfunkConsole,
    pad: *mut i32,
) -> u8 {
    guard(0, || {
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return 0;
        };
        let Some(shell) = c.shell() else {
            return 0;
        };
        let who = match (&shell.compact, shell.console.map_open()) {
            (Some(map), _) => Some(map.who()),
            (None, who) => who,
        };
        match who {
            None => 0,
            Some(Who::Keyboard) => 1,
            Some(Who::Pad(p)) => {
                // SAFETY: NULL or writable per the contract.
                if let Some(out) = unsafe { pad.as_mut() } {
                    *out = p as i32;
                }
                2
            }
        }
    })
}

/// What the map asked since the last call, carried out on the window's sides: OK on the chip
/// opens the map for the controller that pressed it, a click there or on the hint tray's ☰ opens
/// it for the keyboard, and each answer acts as the
/// desktop's run loop acts. The board after them, as `punktfunk_sides_step` answers it, or NULL
/// when nothing changed. A closed side's stream is the caller's to end. Free with
/// `punktfunk_console_string_free`.
///
/// # Safety
/// `c` and `s` are live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_take_map(
    c: *const PunktfunkConsole,
    s: *const PunktfunkSides,
) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        // SAFETY: live per the contract.
        let (Some(c), Some(s)) = (unsafe { c.as_ref() }, unsafe { s.as_ref() }) else {
            return std::ptr::null_mut();
        };
        let Some(mut shell) = c.shell() else {
            return std::ptr::null_mut();
        };
        let mut inner = s.inner();
        if let Some(who) = shell.console.map_asked() {
            shell.console.open_map(inner.window.sides(), who);
        }
        let mut actions: Vec<MapAction> =
            std::iter::from_fn(|| shell.console.take_map_action()).collect();
        actions.extend(shell.compact_answer.take());
        if shell.compact.is_some() && actions.iter().any(|a| matches!(a, MapAction::Move(..))) {
            shell.compact = None;
        }
        actions.retain(|a| *a != MapAction::Cancel);
        let mut board: Option<Board> = None;
        for action in actions {
            let next = inner.window.act(action);
            inner.forget_closed(&next);
            board = Some(match board {
                Some(b) => Board {
                    opened: next.opened.or(b.opened),
                    closed: next.closed.or(b.closed),
                    ..next
                },
                None => next,
            });
        }
        board.map_or(std::ptr::null_mut(), |b| {
            out_string(serde_json::to_string(&b).unwrap_or_default())
        })
    })
}

/// Draws only the map, the compact one first, over a clear texture: a side whose console is
/// off screen during a stream mounts this over the picture. `false`: the texture was refused,
/// present nothing.
///
/// # Safety
/// `c` is live. `mtl_texture` is as `punktfunk_console_frame` takes it, with an alpha the
/// layer blends.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_frame_map(
    c: *const PunktfunkConsole,
    mtl_texture: *mut c_void,
    width: u32,
    height: u32,
) -> bool {
    guard(false, || {
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return false;
        };
        let Some(mut shell) = c.shell() else {
            return false;
        };
        if mtl_texture.is_null() || width == 0 || height == 0 {
            return false;
        }
        // SAFETY: a live texture from this device, per the contract.
        let Some(mut surface) = (unsafe { wrap(&mut shell, mtl_texture, width, height) }) else {
            return false;
        };
        surface.canvas().clear(Color::TRANSPARENT);
        {
            let pads = lock(&c.pads);
            let Shell {
                console, compact, ..
            } = &mut *shell;
            console.draw_map_alone(surface.canvas(), compact.as_mut(), width, height, &pads.2);
        }
        drop(surface);
        let _ = shell.context.flush_and_submit();
        c.publish(&mut shell);
        true
    })
}

/// Moves the password the console's prompt typed for the `Launch` it just raised into `out`,
/// its "Stay signed in" switch into `*stay`, and returns its length: 0 when the console holds
/// none. The console's copy is wiped either way, so call it once per `Launch`, first.
///
/// # Safety
/// `c` is live; `out` is NULL or `cap` writable bytes; `stay` is NULL or a writable `bool`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_take_unlock(
    c: *const PunktfunkConsole,
    out: *mut u8,
    cap: usize,
    stay: *mut bool,
) -> usize {
    guard(0, || {
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return 0;
        };
        let taken = c.handles.console.take_unlock();
        if out.is_null() || stay.is_null() {
            return 0;
        }
        // SAFETY: `out` is `cap` writable bytes and `stay` a writable `bool`, per the contract.
        let (out, stay) = unsafe { (std::slice::from_raw_parts_mut(out, cap), &mut *stay) };
        hand_over(taken, out, stay)
    })
}

/// Copies a password unlock that fits into `out` and answers its length; anything else answers
/// 0. `unlock` wipes as it drops.
fn hand_over(unlock: Option<ProfileUnlock>, out: &mut [u8], stay: &mut bool) -> usize {
    let Some(u) = unlock.filter(|u| u.kind == UNLOCK_PASSWORD && u.secret.len() <= out.len())
    else {
        return 0;
    };
    out[..u.secret.len()].copy_from_slice(&u.secret);
    *stay = u.stay_signed_in;
    u.secret.len()
}

/// Hand the console a model update; `kind` is a `PUNKTFUNK_CONSOLE_PUSH_*`, which
/// `bridge::apply_push` maps for every host. A bad kind or bad JSON is a logged no-op.
///
/// # Safety
/// `c` is live; `json_text` is a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_push(
    c: *const PunktfunkConsole,
    kind: u8,
    json_text: *const c_char,
) {
    guard((), || {
        // SAFETY: live and NUL-terminated per the contract.
        let (Some(c), Some(text)) = (unsafe { c.as_ref() }, unsafe { str_arg(json_text) }) else {
            return;
        };
        let Some(kind) = Push::from_code(kind) else {
            tracing::error!(kind, "console push kind is unknown");
            return;
        };
        match bridge::apply_push(&c.handles, &c.store, kind, text) {
            Some(Routed::Navigate(entry)) => *lock(&c.navigate) = Some(entry),
            Some(Routed::Pads(pads)) => *lock(&c.pads) = pads,
            Some(Routed::Prompt(prompt)) => *lock(&c.prompt) = Some(prompt),
            Some(Routed::Ended(outcome)) => *lock(&c.ended) = Some(outcome),
            Some(Routed::Done) | None => {}
        }
    })
}

/// One title's poster, encoded (JPEG/PNG); the shell decodes it at the size it draws.
///
/// # Safety
/// `c` is live; `id` is a NUL-terminated string; `bytes` is `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_art(
    c: *const PunktfunkConsole,
    id: *const c_char,
    bytes: *const u8,
    len: usize,
) {
    guard((), || {
        // SAFETY: the contract above is `image_args`'.
        let Some((c, id, bytes)) = (unsafe { image_args(c, id, bytes, len) }) else {
            return;
        };
        c.handles.library.push_art(id.to_string(), bytes);
    })
}

/// The wide pictures and logos that pages have asked for since the last call, the most wanted
/// first, as `[{"id", "kind"}]`, or NULL when none. `kind` is the title's art field that serves
/// it: `hero`, `header` or `logo`. Answer each with `punktfunk_console_picture`. Free with
/// `punktfunk_console_string_free`.
///
/// # Safety
/// `c` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_picture_asks(c: *const PunktfunkConsole) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return std::ptr::null_mut();
        };
        let asks: Vec<_> = (c.handles.library.take_picture_asks().into_iter())
            .filter_map(|(id, kind)| {
                let field = picture_field(kind)?;
                Some(serde_json::json!({ "id": id, "kind": field }))
            })
            .collect();
        if asks.is_empty() {
            return std::ptr::null_mut();
        }
        out_string(serde_json::Value::from(asks).to_string())
    })
}

/// The art field a page's ask of `kind` is served by. A cover comes unasked.
fn picture_field(kind: ArtKind) -> Option<&'static str> {
    match kind {
        ArtKind::Cover => None,
        ArtKind::Wide => Some("hero"),
        ArtKind::Header => Some("header"),
        ArtKind::Logo => Some("logo"),
    }
}

/// The answer to one of `punktfunk_console_picture_asks`: the picture, encoded, or `len` 0 where
/// there is none.
///
/// # Safety
/// `c` is live; `id` and `kind` are NUL-terminated strings; `bytes` is `len` readable bytes, or
/// `len` is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_picture(
    c: *const PunktfunkConsole,
    id: *const c_char,
    kind: *const c_char,
    bytes: *const u8,
    len: usize,
) {
    guard((), || {
        // SAFETY: live and NUL-terminated per the contract.
        let (Some(c), Some(id), Some(kind)) = (unsafe { (c.as_ref(), str_arg(id), str_arg(kind)) })
        else {
            return;
        };
        let kinds = [ArtKind::Wide, ArtKind::Header, ArtKind::Logo];
        let Some(kind) = (kinds.into_iter()).find(|k| picture_field(*k) == Some(kind)) else {
            return;
        };
        // SAFETY: `len` readable bytes per the contract, where there are any.
        let bytes = (!bytes.is_null() && len > 0)
            .then(|| unsafe { std::slice::from_raw_parts(bytes, len) }.to_vec());
        c.handles.library.push_picture(id, kind, bytes);
    })
}

/// A profile's picture, encoded, under the URL `ConsoleCmd::FetchAvatar` named.
///
/// # Safety
/// `c` is live; `url` is a NUL-terminated string; `bytes` is `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_avatar(
    c: *const PunktfunkConsole,
    url: *const c_char,
    bytes: *const u8,
    len: usize,
) {
    guard((), || {
        // SAFETY: the contract above is `image_args`'.
        let Some((c, url, bytes)) = (unsafe { image_args(c, url, bytes, len) }) else {
            return;
        };
        c.handles.console.set_avatar(url, bytes);
    })
}

/// The next event the shell raised, or NULL when there is none: `{"action": OverlayAction}`,
/// `{"feel": …}` (a haptic cue, as `bridge::Event::to_json` writes it), `{"editing": bool}`,
/// `{"edit_text": EditField}`, `{"announce": "…"}` or `{"settings": Settings}` (persist it).
/// Free with `punktfunk_console_string_free`.
///
/// # Safety
/// `c` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_next_event(c: *const PunktfunkConsole) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return std::ptr::null_mut();
        };
        let event = lock(&c.events).pop_front();
        event.map_or(std::ptr::null_mut(), |e| out_string(e.to_json()))
    })
}

/// Every `ConsoleCmd` queued since the last call, as a JSON array, or NULL when none. Free with
/// `punktfunk_console_string_free`.
///
/// # Safety
/// `c` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_drain_cmds(c: *const PunktfunkConsole) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        // SAFETY: live per the contract.
        let Some(c) = (unsafe { c.as_ref() }) else {
            return std::ptr::null_mut();
        };
        let cmds = c.handles.bus.drain();
        if cmds.is_empty() {
            return std::ptr::null_mut();
        }
        out_string(serde_json::to_string(&cmds).unwrap_or_else(|_| "[]".into()))
    })
}

/// The console's background palettes in cycle order, as `[{"id", "name"}]`: what a native
/// picker offers for `ui_palette`. Free with `punktfunk_console_string_free`.
#[unsafe(no_mangle)]
pub extern "C" fn punktfunk_console_palettes() -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        let list: Vec<_> = (pf_console_ui::palette::PALETTES.iter())
            .map(|p| serde_json::json!({ "id": p.id, "name": (p.name)() }))
            .collect();
        out_string(serde_json::Value::from(list).to_string())
    })
}

/// A cue as PCM for a pad's two voice coils (`pf_client_core::haptics::coils`), interleaved left
/// and right at `rate` Hz. `key` is the `key` of the cue's `feel` event. The answer is the cue's
/// length in samples, 0 for an unknown key. A cue longer than `cap` samples leaves `out` as it
/// was. No cue lasts a second. Needs no console; safe from any thread.
///
/// # Safety
/// `key` is NULL or a NUL-terminated string; `out` is room for `cap` samples, or NULL with a
/// `cap` of 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_feel_coils(
    key: *const c_char,
    rate: u32,
    out: *mut f32,
    cap: usize,
) -> usize {
    // SAFETY: the same contract.
    unsafe { feel_pcm(haptics::coils, key, rate, out, cap) }
}

/// The same for the pad's speaker (`pf_client_core::haptics::speaker`), interleaved stereo.
///
/// # Safety
/// As for `punktfunk_feel_coils`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_feel_speaker(
    key: *const c_char,
    rate: u32,
    out: *mut f32,
    cap: usize,
) -> usize {
    // SAFETY: the same contract.
    unsafe { feel_pcm(haptics::speaker, key, rate, out, cap) }
}

/// `render`'s samples for the cue `key` names, into `out`.
///
/// # Safety
/// As for [`punktfunk_feel_coils`].
unsafe fn feel_pcm(
    render: fn(&Feel, u32) -> Vec<f32>,
    key: *const c_char,
    rate: u32,
    out: *mut f32,
    cap: usize,
) -> usize {
    guard(0, || {
        // SAFETY: NULL or NUL-terminated per this function's contract.
        let Some(feel) = (unsafe { str_arg(key) }).and_then(Feel::from_key) else {
            return 0;
        };
        let pcm = render(&feel, rate);
        if pcm.len() <= cap && !out.is_null() {
            // SAFETY: `out` has room for `cap` samples per this function's contract, `pcm` is no
            // longer, and a buffer of the caller's never overlaps one allocated here.
            unsafe { std::ptr::copy_nonoverlapping(pcm.as_ptr(), out, pcm.len()) };
        }
        pcm.len()
    })
}

/// One event into the process's player-number table, as a JSON object; the board back, as
/// JSON (`pf_client_core::players::table` names both). Needs no console. NULL or text that is
/// not UTF-8 is the time passing. Free with `punktfunk_console_string_free`.
///
/// # Safety
/// `event` is NULL or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_players_step(event: *const c_char) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        // SAFETY: NULL or NUL-terminated per this function's contract.
        let event = unsafe { str_arg(event) }.unwrap_or(r#"{"event":"tick"}"#);
        out_string(pf_client_core::players::table::step_json(event))
    })
}

/// Read a `punktfunk://` link, or an invite's web address: its fields as JSON, or why it was
/// refused (`pf_client_core::deeplink::parse_json` names both). Needs no console. NULL for NULL
/// and for text that is not UTF-8. Free with `punktfunk_console_string_free`.
///
/// # Safety
/// `url` is NULL or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_link_parse(url: *const c_char) -> *mut c_char {
    guard(std::ptr::null_mut(), || {
        // SAFETY: NULL or NUL-terminated per this function's contract.
        match unsafe { str_arg(url) } {
            Some(url) => out_string(pf_client_core::deeplink::parse_json(url)),
            None => std::ptr::null_mut(),
        }
    })
}

/// Word the Rust side's text in the first of `languages_json` that Punktfunk ships, a JSON
/// array of BCP-47 tags, most preferred first. `punktfunk_console_new` does this from its
/// `languages`; call it first when the palettes or the PyroWave warning are read with no
/// console. NULL or bad JSON leaves the language as it was.
///
/// # Safety
/// `languages_json` is NULL or a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_set_languages(languages_json: *const c_char) {
    guard((), || {
        // SAFETY: NULL or NUL-terminated per this function's contract.
        if let Some(tags) = unsafe { str_arg(languages_json) }.and_then(json::<Vec<String>>) {
            pf_l10n::set_languages(&tags);
        }
    })
}

/// Free a string from `punktfunk_console_next_event`, `punktfunk_console_drain_cmds`,
/// `punktfunk_console_palettes`, `punktfunk_console_take_map`, `punktfunk_players_step`,
/// `punktfunk_link_parse` or a `punktfunk_sides_*` call.
///
/// # Safety
/// `s` is NULL or one of those strings, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_console_string_free(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: from `CString::into_raw` in this module, freed once, per the contract.
        drop(unsafe { CString::from_raw(s) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::quic::v2::msg::{Zeroizing, UNLOCK_KEY_PROOF};

    fn unlock(kind: u8, secret: &[u8], stay: bool) -> ProfileUnlock {
        ProfileUnlock::new(kind, Zeroizing::new(secret.to_vec()), stay, 0, Vec::new()).unwrap()
    }

    /// Asking before the drawable arrives keeps the idle cadence of a frame call that judged
    /// alone: the check and the stamp move together, so the drawable's wait cancels out.
    #[test]
    fn asking_first_keeps_the_idle_cadence() {
        const W: u32 = 1920;
        const H: u32 = 1080;
        let late = Duration::from_millis(3); // the drawable comes this long after the ask
        for period in [Duration::from_micros(16_667), Duration::from_micros(8_333)] {
            let start = Instant::now();
            let (mut alone, mut asked) = (IdleClock::default(), IdleClock::default());
            for i in 0..600 {
                let at = start + period * i;
                let before = !alone.holds(true, at + late, W, H);
                if before {
                    alone.drawn = Some((at + late, W, H));
                }
                let after = asked.ask(true, at, W, H) && {
                    let now = asked.tick(at + late);
                    let draws = !asked.holds(true, now, W, H);
                    if draws {
                        asked.drawn = Some((now, W, H));
                    }
                    draws
                };
                assert_eq!(before, after, "tick {i} at {period:?}");
            }
        }
    }

    /// The palette names the picker offers are messages, read in the thread's language.
    #[test]
    fn palette_names_are_worded_from_messages() {
        let names = |tag: &str| {
            pf_l10n::with_language(tag, || {
                let raw = punktfunk_console_palettes();
                // SAFETY: a NUL-terminated string from `punktfunk_console_palettes`, freed once.
                let text = unsafe { CStr::from_ptr(raw) }.to_str().unwrap().to_owned();
                // SAFETY: as above, and not used again.
                unsafe { punktfunk_console_string_free(raw) };
                serde_json::from_str::<Vec<serde_json::Value>>(&text).unwrap()
            })
        };
        let (plain, pseudo) = (names("en"), names("en-XA"));
        assert!(!plain.is_empty());
        for (p, x) in plain.iter().zip(&pseudo) {
            assert_eq!(p["id"], x["id"]);
            assert!(!p["name"].as_str().unwrap().starts_with('['));
            assert!(x["name"].as_str().unwrap().starts_with('['));
        }
    }

    /// The board comes back for an event, and for NULL.
    #[test]
    fn players_step_answers_the_board() {
        let board = |event: *const c_char| {
            // SAFETY: NULL or a NUL-terminated literal.
            let raw = unsafe { punktfunk_players_step(event) };
            // SAFETY: a NUL-terminated string from `punktfunk_players_step`, freed once.
            let text = unsafe { CStr::from_ptr(raw) }.to_str().unwrap().to_owned();
            // SAFETY: as above, and not used again.
            unsafe { punktfunk_console_string_free(raw) };
            serde_json::from_str::<serde_json::Value>(&text).unwrap()
        };
        let tick = board(c"{\"event\": \"tick\"}".as_ptr());
        assert!(tick["controllers"].is_array());
        assert!(board(std::ptr::null())["controllers"].is_array());
    }

    /// The caller gets the shared renderer's samples whole, or their count alone.
    #[test]
    fn a_cues_coils_fill_the_callers_buffer() {
        let feel = Feel {
            pan: -1.0,
            gain: 0.6,
            ..Feel::pad(pf_client_core::menu_nav::MenuPulse::Launch)
        };
        let want = haptics::coils(&feel, 48_000);
        let key = CString::new(feel.key()).unwrap();
        let mut out = vec![9.0f32; 96_000];
        // SAFETY: a NUL-terminated string and a buffer of the length given, or NULL and 0.
        unsafe {
            let short = punktfunk_feel_coils(key.as_ptr(), 48_000, out.as_mut_ptr(), 10);
            assert_eq!((short, out[0]), (want.len(), 9.0));
            let len = punktfunk_feel_coils(key.as_ptr(), 48_000, out.as_mut_ptr(), out.len());
            assert_eq!(out[..len], want);
            assert_eq!(out[len], 9.0);
            let none = std::ptr::null_mut();
            assert_eq!(punktfunk_feel_coils(key.as_ptr(), 48_000, none, 0), len);
            assert_eq!(punktfunk_feel_coils(std::ptr::null(), 48_000, none, 0), 0);
            let heard = haptics::speaker(&feel, 48_000);
            let len = punktfunk_feel_speaker(key.as_ptr(), 48_000, out.as_mut_ptr(), out.len());
            assert_eq!(out[..len], heard);
            assert_eq!(
                punktfunk_feel_coils(c"wobble 0 0 1".as_ptr(), 48_000, none, 0),
                0
            );
        }
    }

    /// Bad input leaves the language alone; a list it ships is taken.
    #[test]
    fn set_languages_takes_a_list_and_ignores_the_rest() {
        let before = pf_l10n::language();
        // SAFETY: NULL, or a NUL-terminated literal.
        unsafe {
            punktfunk_console_set_languages(std::ptr::null());
            punktfunk_console_set_languages(c"not json".as_ptr());
            assert_eq!(pf_l10n::language(), before);
            punktfunk_console_set_languages(c"[\"en-GB\"]".as_ptr());
        }
        assert_eq!(pf_l10n::language(), "en");
    }

    /// A password that fits goes over with its switch. One that does not fit, a key proof and
    /// nothing at all leave the buffer and the switch untouched.
    #[test]
    fn only_a_password_that_fits_is_handed_over() {
        let (mut out, mut stay) = ([0u8; 8], false);
        let fits = Some(unlock(UNLOCK_PASSWORD, b"pw!", true));
        assert_eq!(hand_over(fits, &mut out, &mut stay), 3);
        assert_eq!((&out[..4], stay), (&b"pw!\0"[..], true));
        let (mut small, mut stay) = ([0u8; 2], false);
        let long = Some(unlock(UNLOCK_PASSWORD, b"pw!", true));
        assert_eq!(hand_over(long, &mut small, &mut stay), 0);
        let proof = Some(unlock(UNLOCK_KEY_PROOF, b"sig", false));
        assert_eq!(hand_over(proof, &mut small, &mut stay), 0);
        assert_eq!(hand_over(None, &mut small, &mut stay), 0);
        assert_eq!((small, stay), ([0, 0], false));
    }

    /// A console on this Mac's GPU, built as Swift builds one.
    fn metal_console() -> *mut PunktfunkConsole {
        use objc2_metal::{MTLCreateSystemDefaultDevice, MTLDevice};
        let device = MTLCreateSystemDefaultDevice().expect("a Metal device");
        let queue = device.newCommandQueue().expect("a Metal queue");
        let options = c"{\"device_name\": \"Mac\", \"gpu_cache_bytes\": 0, \"settings\": {}}";
        // SAFETY: a NUL-terminated literal, and a live device with a queue on it, which the
        // console retains.
        let c = unsafe {
            punktfunk_console_new(
                options.as_ptr(),
                std::ptr::from_ref(&*device).cast::<c_void>().cast_mut(),
                std::ptr::from_ref(&*queue).cast::<c_void>().cast_mut(),
            )
        };
        assert!(!c.is_null(), "the console comes up");
        c
    }

    /// ⧉ and the triggers do nothing on a page with no use for them, as an unknown code does. All that a
    /// new console raises over them is what has focus, once, for a screen reader.
    #[test]
    fn a_key_the_page_has_no_use_for_does_nothing() {
        let c = metal_console();
        let mut events = Vec::new();
        for code in [13, 14, 15, 99, 13, 14, 15] {
            // SAFETY: a live console on this thread, and strings that are freed once.
            unsafe {
                assert!(punktfunk_console_menu(c, code, 1), "code {code}");
                loop {
                    let raw = punktfunk_console_next_event(c);
                    if raw.is_null() {
                        break;
                    }
                    let text = CStr::from_ptr(raw).to_str().unwrap().to_owned();
                    punktfunk_console_string_free(raw);
                    events.push((code, text));
                }
            }
        }
        let named = matches!(&events[..], [(13, e)] if e.starts_with("{\"announce\":"));
        assert!(named, "{events:?}");
        // SAFETY: from `punktfunk_console_new` on this thread, and not used again.
        unsafe { punktfunk_console_free(c) };
    }

    /// Each kind Swift pushes, with its sample from the bridge vectors, moves its own model
    /// slots and no others: the console's, and the ones this host keeps for the next frame.
    #[test]
    fn each_push_lands_in_its_slots() {
        use pf_console_ui::{RequestKey, SpeedStatus};
        let raw = include_str!("../../../shared/console-bridge-vectors.json");
        let doc: serde_json::Value = serde_json::from_str(raw).unwrap();
        let req = RequestKey {
            host: "ab12".into(),
            epoch: 3,
        };
        let held = |c: &PunktfunkConsole| {
            let mut slots = bridge::slots_for_test(&c.handles, &c.store, "ab12", "a1b2c3d4e5f6");
            let pads = lock(&c.pads);
            let pads = format!("{:?} {} {}", pads.0, pads.1.is_some(), pads.2.len());
            slots.insert("pads", pads);
            slots.insert("navigate", lock(&c.navigate).is_some().to_string());
            slots.insert("prompt", format!("{:?}", *lock(&c.prompt)));
            slots.insert("ended", format!("{:?}", *lock(&c.ended)));
            slots
        };
        let rows: [(u8, &str, &[&str]); 27] = [
            (PUNKTFUNK_CONSOLE_PUSH_HOSTS, "hosts", &["hosts"]),
            (PUNKTFUNK_CONSOLE_PUSH_PAIR, "pair", &["pair"]),
            (PUNKTFUNK_CONSOLE_PUSH_WAKE, "wake", &["wake"]),
            (PUNKTFUNK_CONSOLE_PUSH_NOTICE, "notice", &["notice"]),
            (PUNKTFUNK_CONSOLE_PUSH_SPEED, "speed", &["speed"]),
            (
                PUNKTFUNK_CONSOLE_PUSH_LIBRARY_BEGIN,
                "library_begin",
                &["library_generation"],
            ),
            (
                PUNKTFUNK_CONSOLE_PUSH_LIBRARY_PHASE,
                "library_phase",
                &["library_generation", "library_phase"],
            ),
            (
                PUNKTFUNK_CONSOLE_PUSH_LIBRARY_GAMES,
                "library_games",
                &["library_games", "library_generation", "library_phase"],
            ),
            (
                PUNKTFUNK_CONSOLE_PUSH_LIBRARY_CACHED,
                "library_cached",
                &[
                    "library_games",
                    "library_generation",
                    "library_phase",
                    "library_stale",
                ],
            ),
            (
                PUNKTFUNK_CONSOLE_PUSH_LIBRARY_RUNNING,
                "library_running",
                &["library_status"],
            ),
            (
                PUNKTFUNK_CONSOLE_PUSH_LIBRARY_STALE,
                "library_stale",
                &["library_generation", "library_stale"],
            ),
            (PUNKTFUNK_CONSOLE_PUSH_SETTINGS, "settings", &["settings"]),
            (PUNKTFUNK_CONSOLE_PUSH_PRESETS, "presets", &["presets"]),
            (
                PUNKTFUNK_CONSOLE_PUSH_KNOWN_HOSTS,
                "known_hosts",
                &["known_hosts"],
            ),
            (
                PUNKTFUNK_CONSOLE_PUSH_PADS,
                "pads",
                &["bluetooth_off", "other_devices", "pads"],
            ),
            (PUNKTFUNK_CONSOLE_PUSH_NAVIGATE, "navigate", &["navigate"]),
            (PUNKTFUNK_CONSOLE_PUSH_PROMPT, "prompt", &["prompt"]),
            (PUNKTFUNK_CONSOLE_PUSH_LICENSES, "licenses", &["licenses"]),
            (PUNKTFUNK_CONSOLE_PUSH_PAD_TEST, "pad_test", &["pad_test"]),
            (
                PUNKTFUNK_CONSOLE_PUSH_LIBRARY_DOWNLOADS,
                "library_downloads",
                &["library_downloads"],
            ),
            (PUNKTFUNK_CONSOLE_PUSH_PROFILES, "profiles", &["profiles"]),
            (PUNKTFUNK_CONSOLE_PUSH_HIDDEN, "hidden", &["hidden"]),
            (PUNKTFUNK_CONSOLE_PUSH_HIDE, "hide", &["hide_answers"]),
            (PUNKTFUNK_CONSOLE_PUSH_DIAL_END, "dial_end", &["ended"]),
            (
                PUNKTFUNK_CONSOLE_PUSH_SEAT_WAKE,
                "seat_wake",
                &["seat_wake"],
            ),
            // No shell raised a controller card here, so its push moves nothing.
            (PUNKTFUNK_CONSOLE_PUSH_PAD_SESSION, "pad_session", &[]),
            (
                PUNKTFUNK_CONSOLE_PUSH_FIRST_PICTURE,
                "first_picture",
                &["first_picture"],
            ),
        ];
        for (kind, name, want) in rows {
            let sample = &doc["pushes"][name];
            assert!(!sample.is_null(), "{name} has a sample");
            let c = metal_console();
            // SAFETY: from `punktfunk_console_new`, freed at the end of this pass.
            let console = unsafe { &*c };
            console.handles.library.begin_for_test(&req);
            let speed = SpeedStatus::new("ab12".into(), "Desk".into());
            console.handles.console.set_speed(Some(speed));
            if kind == PUNKTFUNK_CONSOLE_PUSH_LIBRARY_STALE {
                console.handles.library.set_games_cached(&req, Vec::new());
            }
            let before = held(console);
            let text = CString::new(sample.to_string()).unwrap();
            // SAFETY: a live console and a NUL-terminated string.
            unsafe { punktfunk_console_push(c, kind, text.as_ptr()) };
            let after = held(console);
            let moved: Vec<&str> = (after.iter())
                .filter(|(slot, v)| before[*slot] != **v)
                .map(|(slot, _)| *slot)
                .collect();
            assert_eq!(moved, want, "{name}");
            // SAFETY: from `punktfunk_console_new` on this thread, and not used again.
            unsafe { punktfunk_console_free(c) };
        }
    }

    /// The map over a console answers through `take_map`, which acts on the window's sides: the
    /// keyboard opens a side, then a controller with no side picks one on the compact map.
    #[test]
    fn the_map_acts_on_the_windows_sides() {
        use crate::sides::{punktfunk_sides_free, punktfunk_sides_new, punktfunk_sides_step};
        let c = metal_console();
        let s = punktfunk_sides_new(true);
        let board = |raw: *mut c_char| {
            assert!(!raw.is_null(), "a board");
            // SAFETY: a NUL-terminated string from this crate, freed once.
            let text = unsafe { CStr::from_ptr(raw) }.to_str().unwrap().to_owned();
            // SAFETY: as above, and not used again.
            unsafe { punktfunk_console_string_free(raw) };
            serde_json::from_str::<serde_json::Value>(&text).unwrap()
        };
        let mut pad = 0;
        // SAFETY: a live console and sides on this thread, NUL-terminated literals, and a
        // writable pad; both freed once at the end.
        unsafe {
            punktfunk_console_set_sides(c, s, 0);
            assert!(punktfunk_console_take_map(c, s).is_null(), "nothing asked");
            assert!(punktfunk_console_picture_asks(c).is_null(), "no page yet");
            // An answer nothing waits for, and one with no picture, are both let go.
            punktfunk_console_picture(c, c"a".as_ptr(), c"logo".as_ptr(), std::ptr::null(), 0);
            punktfunk_console_open_map(c, s, true, 0);
            assert_eq!(punktfunk_console_map_who(c, &mut pad), 1, "the keyboard's");
            punktfunk_console_menu(c, 4, 0);
            let opened = board(punktfunk_console_take_map(c, s));
            assert_eq!(opened["opened"]["side"], 1, "{opened}");
            assert_eq!(
                punktfunk_console_map_who(c, &mut pad),
                0,
                "an answer closes it"
            );
            let raw = punktfunk_sides_step(s, c"{\"event\":\"in_use\",\"pads\":[5]}".as_ptr());
            assert_eq!(board(raw)["sideless"], serde_json::json!([5]));
            punktfunk_console_open_compact(c, s, 5);
            assert_eq!((punktfunk_console_map_who(c, &mut pad), pad), (2, 5));
            punktfunk_console_menu(c, 4, 1);
            let placed = board(punktfunk_console_take_map(c, s));
            assert_eq!(placed["sideless"], serde_json::json!([]), "{placed}");
            assert_eq!(punktfunk_console_map_who(c, &mut pad), 0);
            punktfunk_sides_free(s);
            punktfunk_console_free(c);
        }
    }
}
