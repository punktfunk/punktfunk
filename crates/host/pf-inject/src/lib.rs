//! Host-side input injection: [`punktfunk_core::input::InputEvent`] → compositor or OS input.
//!
//! Backends are the [`Backend`] variants. Headless Sway sets `WLR_LIBINPUT_NO_DEVICES=1`, so
//! kernel `uinput` is never a seat device there; the wlroots backend uses virtual-input
//! (`zwlr_virtual_pointer_manager_v1` + `zwp_virtual_keyboard_manager_v1`) as an ordinary
//! Wayland client on Sway's `WAYLAND_DISPLAY`/`XDG_RUNTIME_DIR`. Its keyboard codes are Linux
//! evdev; the keymap is the box layout (`pf_host_config::layout` — `XKB_DEFAULT_*`, then
//! `localectl`) and modifiers are tracked so the compositor resolves shifted keysyms.
//!
//! Consumes `punktfunk_core::input` and `pf-driver-proto`. Not the orchestrator.

// Per-OS backends are defined before any target uses them.
#![allow(dead_code)]
use anyhow::Result;
use punktfunk_core::input::{InputEvent, InputKind};

#[path = "inject/keymap.rs"]
mod keymap;
pub use keymap::KEY_FLAG_SEMANTIC_VK;
// The Linux plan maps keys through this; the SendInput mirror test pins its table to it.
#[cfg_attr(not(target_os = "linux"), allow(unused_imports))]
pub use keymap::vk_to_evdev;

/// Dedup for HID-output reports (0xCD), shared by [`uhid_manager`].
#[path = "inject/hidout_dedup.rs"]
pub mod hidout_dedup;

/// Presses a session still holds, released at its end by both planes.
#[path = "inject/held.rs"]
pub mod held;

/// Scroll, normalized and legacy → per-backend primitive plans.
/// Pure and ungated so tests on any platform assert the same mapping the
/// injectors execute.
#[path = "inject/scroll.rs"]
pub mod scroll;

/// The streamed head absolute input lands on, one rule for every Linux backend. Pure and
/// ungated like [`scroll`].
#[path = "inject/head_pick.rs"]
mod head_pick;

/// Keys and pointer → what a Linux backend emits, and what its device holds. Pure and ungated
/// like [`scroll`].
#[path = "inject/plan.rs"]
mod plan;

/// Host-session injector. Not `Send`: owns compositor resources and stays on the thread that
/// opened it, the [`InjectorService`] thread.
pub trait InputInjector {
    fn inject(&mut self, event: &InputEvent) -> Result<()>;

    /// [`Self::inject`] for an event that carries its session's end flag. A backend that
    /// queues events tests [`Queued::admitted`] again where it injects them; a wrapper
    /// forwards this call to the injector it wraps.
    fn inject_queued(&mut self, queued: &Queued) -> Result<()> {
        self.inject(&queued.ev)
    }

    /// When the injector next needs [`InputInjector::on_deadline`] with no event arriving
    /// (a held scroll stop).
    fn deadline(&self) -> Option<std::time::Instant> {
        None
    }

    fn on_deadline(&mut self) -> Result<()> {
        Ok(())
    }

    /// How many moves a backlog of adjacent relative motion stays. 1 sums it into one. A
    /// backend whose OS reads each report's size for its pointer curve keeps them apart.
    fn motion_reports(&self) -> usize {
        1
    }

    /// The locks (Caps Lock, Num Lock) that are on in state this injector keeps itself, one
    /// bit each. 0 where the compositor or OS keeps them: those are the physical keyboard's too.
    fn locks(&self) -> u32 {
        0
    }

    /// What each typing key, by its US position, types unshifted under the layout the events
    /// injected here are read with. Empty where that layout is unknown.
    fn typed_keys(&mut self) -> Vec<(u8, char)> {
        Vec::new()
    }

    /// Switch off those of `locks` that are on, by state and not by a key press.
    fn clear_locks(&mut self, _locks: u32) -> Result<()> {
        Ok(())
    }
}

/// Preferred injection backend. Variants are per-OS so [`open`] cannot name a backend the
/// target lacks — that is a compile error, not `bail!`.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// wlroots virtual pointer + keyboard. Headless Sway.
    WlrVirtual,
    /// The same protocols on a compositor that maps absolute motion over its whole layout and
    /// ignores the pointer's output (Umbriel): the injector aims in layout space.
    WlrLayout,
    /// KWin `org_kde_kwin_fake_input`. Direct; no RemoteDesktop portal. Authorized by the
    /// host `.desktop`.
    KwinFakeInput,
    /// libei via `reis`. RemoteDesktop portal, Mutter's direct RemoteDesktop API on GNOME, or
    /// KWin's own on a seat (`libei_ei_source`).
    Libei,
    /// libei against gamescope's EIS socket (no portal). Nested-game / SteamOS-like session.
    GamescopeEi,
}

/// Preferred injection backend. Windows has only `SendInput`.
#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    SendInput,
}

/// Preferred injection backend. macOS has only CoreGraphics events.
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    CgEvent,
}

/// Preferred injection backend. [`open`] rejects it.
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Placeholder so the host still builds.
    Unsupported,
}

/// Open the injector for `backend`. One per-OS body; `backend` can only name a backend this
/// target has.
#[cfg(target_os = "linux")]
pub fn open(backend: Backend) -> Result<Box<dyn InputInjector>> {
    let injector: Box<dyn InputInjector> = match backend {
        Backend::WlrVirtual => Box::new(wlr::WlrootsInjector::open(false)?),
        Backend::WlrLayout => Box::new(wlr::WlrootsInjector::open(true)?),
        Backend::KwinFakeInput => Box::new(kwin_fake_input::KwinFakeInjector::open()?),
        Backend::Libei => Box::new(libei::LibeiInjector::open_with(libei_ei_source())?),
        Backend::GamescopeEi => Box::new(libei::LibeiInjector::open_with(
            libei::EiSource::SocketPathFile(pf_paths::gamescope_ei_socket_file(
                pf_host_config::session::runtime_dir().as_deref(),
            )),
        )?),
    };
    Ok(mouse::layered(injector, backend))
}

/// libei injector pinned to this session's gamescope EIS relay file.
///
/// Isolated multi-user spawns write `LIBEI_SOCKET` to their own file; this must read that
/// one, never the global file a concurrent spawn may rewrite. Separate from [`Backend`] so
/// the enum stays `Copy` (`SESSION_BACKEND` and the knob parser). The worker polls the
/// relay itself, so calling this before gamescope is up is fine.
#[cfg(target_os = "linux")]
pub fn open_gamescope_at(relay: std::path::PathBuf) -> Result<Box<dyn InputInjector>> {
    Ok(Box::new(libei::LibeiInjector::open_with(
        libei::EiSource::SocketPathFile(relay),
    )?))
}

#[cfg(target_os = "windows")]
pub fn open(backend: Backend) -> Result<Box<dyn InputInjector>> {
    match backend {
        Backend::SendInput => Ok(Box::new(sendinput::SendInputInjector::open()?)),
    }
}

#[cfg(target_os = "macos")]
pub fn open(backend: Backend) -> Result<Box<dyn InputInjector>> {
    match backend {
        Backend::CgEvent => Ok(Box::new(cgevent::CgEventInjector::open()?)),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub fn open(_backend: Backend) -> Result<Box<dyn InputInjector>> {
    anyhow::bail!("no input-injection backend on this platform")
}

/// Which output absolute coordinates belong to, by identity rather than size.
///
/// libei regions have no output name. Matching on size is a coin flip when two heads share
/// a mode. `mapping_id` is the protocol's correlate; origin is unique because two outputs
/// cannot share a top-left. An unmatched anchor warns and falls back to the size ladder —
/// the region set is the truth.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AbsoluteAnchor {
    /// Target output's top-left in compositor global logical space.
    pub origin: Option<(i32, i32)>,
    /// EI `mapping_id` of the target output. Wins over origin when both are set.
    pub mapping_id: Option<String>,
}

impl AbsoluteAnchor {
    /// Nothing to match on — treated as "no anchor" so callers can build one unconditionally.
    pub fn is_empty(&self) -> bool {
        self.origin.is_none() && self.mapping_id.is_none()
    }
}

/// Screens past the first a session's absolute input may land on ([`set_screen_head`]).
pub const EXTRA_SCREENS: usize = 3;

/// Where absolute input aims, as the host published it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct AimState {
    /// The session's output name, the streamed head's mode and the host-wide anchor.
    pub target: head_pick::StreamTarget,
    /// Capture bring-ups so far, unchanged head included: a new session owes a warp too.
    pub generation: u64,
    /// The heads of the screens past the first, screen `i + 1` at `i`; no anchor.
    pub screens: [head_pick::StreamTarget; EXTRA_SCREENS],
    /// Moves with each of those heads, and owes no warp.
    pub screens_generation: u64,
}

const NO_HEAD: head_pick::StreamTarget = head_pick::StreamTarget {
    name: None,
    extent: None,
    anchor: None,
};

/// One lock, so a reader sees one aim. `RwLock` not env: the injector is host-lifetime behind
/// a channel, so a session reaches it only through typed process state. See `SESSION_BACKEND`.
static AIM: std::sync::RwLock<AimState> = std::sync::RwLock::new(AimState {
    target: NO_HEAD,
    generation: 0,
    screens: [NO_HEAD; EXTRA_SCREENS],
    screens_generation: 0,
});

/// The aim in one read.
pub(crate) fn aim() -> AimState {
    AIM.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The aim's generation and first head's extent in one read, without cloning its names: the
/// injector service reads them on every wake.
pub(crate) fn aim_head() -> (u64, Option<(u16, u16)>) {
    let aim = AIM.read().unwrap_or_else(|e| e.into_inner());
    (aim.generation, aim.target.extent)
}

/// Capture bring-ups so far: a new one may stream another head.
pub fn aim_generation() -> u64 {
    AIM.read().unwrap_or_else(|e| e.into_inner()).generation
}

/// `f` on the aim under its read lock: a reader on every motion takes the fields it needs
/// without cloning the rest.
#[cfg(target_os = "linux")]
pub(crate) fn read_aim<R>(f: impl FnOnce(&AimState) -> R) -> R {
    f(&AIM.read().unwrap_or_else(|e| e.into_inner()))
}

/// Write the aim under its lock. A capture bring-up bumps the generation after its head is in
/// place, in the same write, so a reader that sees the new generation sees that head.
pub(crate) fn publish_aim(bring_up: bool, write: impl FnOnce(&mut head_pick::StreamTarget)) {
    let mut aim = AIM.write().unwrap_or_else(|e| e.into_inner());
    write(&mut aim.target);
    if bring_up {
        aim.generation += 1;
    }
}

/// Extent the pointer warp sends its centre at. A backend that resolves an absolute sample by
/// SIZE (libei regions) only recognizes the streamed head at the head's own mode; the others
/// normalize and take any extent. `None` leaves the warp on its neutral extent.
pub fn set_stream_extent(mode: Option<(u16, u16)>) {
    publish_aim(false, |t| t.extent = mode);
}

/// Host-only, at a further screen's capture bring-up: the head screen `screen` (1 or more)
/// streams, by output name where the compositor names one, and its mode. No warp: the pointer
/// stays where the first screen put it.
pub fn set_screen_head(screen: u8, name: Option<String>, extent: Option<(u16, u16)>) {
    AIM.write()
        .unwrap_or_else(|e| e.into_inner())
        .set_screen(screen, name, extent);
}

impl AimState {
    fn set_screen(&mut self, screen: u8, name: Option<String>, extent: Option<(u16, u16)>) {
        let Some(i) = usize::from(screen)
            .checked_sub(1)
            .filter(|&i| i < EXTRA_SCREENS)
        else {
            return;
        };
        if self.screens[i].name != name {
            tracing::info!(screen, output = ?name, "absolute-input screen output set");
        }
        self.screens[i] = head_pick::StreamTarget {
            name,
            extent,
            anchor: None,
        };
        self.screens_generation += 1;
    }

    fn target_for(&self, screen: u8) -> head_pick::StreamTarget {
        usize::from(screen)
            .checked_sub(1)
            .and_then(|i| self.screens.get(i))
            .filter(|t| t.name.is_some() || t.extent.is_some())
            .cloned()
            .unwrap_or_else(|| self.target.clone())
    }
}

/// The head screen `screen` aims at: the first screen's for screen 0 and for one never
/// published, so input for a screen the host lost still lands on a streamed head.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn stream_target_for(screen: u8) -> head_pick::StreamTarget {
    AIM.read()
        .unwrap_or_else(|e| e.into_inner())
        .target_for(screen)
}

#[cfg(test)]
mod aim_tests {
    /// A bring-up's head and its generation land in one write, so one read sees both.
    #[test]
    fn a_bring_up_publishes_its_head_with_its_generation() {
        let before = super::aim().generation;
        super::publish_aim(true, |t| t.extent = Some((1234, 567)));
        let aim = super::aim();
        assert!(aim.generation > before);
        assert_eq!(aim.target.extent, Some((1234, 567)));
        super::set_stream_extent(None);
    }

    /// A further screen's head is its own, owes no warp, and an unpublished one is the first's.
    #[test]
    fn a_screen_head_is_its_own_and_owes_no_warp() {
        let mut aim = super::AimState::default();
        aim.target.name = Some("Virtual-a".into());
        aim.set_screen(2, Some("Virtual-b".into()), Some((2560, 1440)));
        assert_eq!((aim.generation, aim.screens_generation), (0, 1), "no warp");
        let t = aim.target_for(2);
        assert_eq!(
            (t.name.as_deref(), t.extent),
            (Some("Virtual-b"), Some((2560, 1440)))
        );
        assert_eq!(aim.target_for(3), aim.target);
        assert_eq!(aim.target_for(0), aim.target);
        aim.set_screen(9, Some("ignored".into()), None);
        aim.set_screen(2, None, None);
        assert_eq!(aim.target_for(2), aim.target);
    }
}

/// Pin absolute coordinates to a specific output. `None` keeps size-matching.
///
/// Host-level, not per-session: the injector is host-lifetime and every session shares it, so
/// a per-session write would re-aim every other pointer. Fine for `PUNKTFUNK_CAPTURE_MONITOR`
/// (host-wide pin; `design/per-monitor-portal-capture.md`). Do not call from a session path.
///
/// The wlroots backend ignores this and aims via `stream_output::set_stream_output`, which
/// the host publishes per session (last-bring-up-wins, same as Windows `stream_target`).
/// Separate fields of the aim: this is the operator's host-wide capture pin, recomputed from
/// policy; stream output is the head the session's capture actually attached to.
pub fn set_absolute_anchor(anchor: Option<AbsoluteAnchor>) {
    let anchor = anchor.filter(|a| !a.is_empty());
    tracing::debug!(?anchor, "input: absolute-coordinate anchor set");
    publish_aim(false, |t| t.anchor = anchor);
}

pub fn absolute_anchor() -> Option<AbsoluteAnchor> {
    aim().target.anchor
}

/// Backend the live session resolved to. Host writes this from `pf_vdisplay::input_backend_id`
/// on connect and on mid-stream Desktop↔Game switch.
///
/// `RwLock` not env, same reason as [`AIM`]. [`default_backend`] runs once per
/// input batch; a `getenv` racing a per-session `setenv` is an `environ` data race with no
/// attacker needed. Host-lifetime, last-write-wins; nothing clears it when a session ends.
#[cfg(target_os = "linux")]
static SESSION_BACKEND: std::sync::RwLock<Option<Backend>> = std::sync::RwLock::new(None);

#[cfg(target_os = "linux")]
fn session_backend() -> Option<Backend> {
    *SESSION_BACKEND.read().unwrap_or_else(|e| e.into_inner())
}

/// The [`Backend`] an id names, in every spelling `PUNKTFUNK_INPUT_BACKEND` accepts.
/// Shared by that knob and [`set_backend_id`], so the two cannot drift.
#[cfg(target_os = "linux")]
fn backend_from_id(id: &str) -> Option<Backend> {
    Some(match id.trim().to_ascii_lowercase().as_str() {
        "wlr" | "wlroots" | "wlrvirtual" => Backend::WlrVirtual,
        "wlr-layout" => Backend::WlrLayout,
        "kwin" | "fakeinput" | "fake_input" | "kwin-fake-input" => Backend::KwinFakeInput,
        "libei" | "ei" | "portal" => Backend::Libei,
        "gamescope" | "gamescope-ei" => Backend::GamescopeEi,
        _ => return None,
    })
}

/// Whether `id` names an input backend, in a spelling [`set_backend_id`] takes.
#[cfg(target_os = "linux")]
pub fn knows_backend_id(id: &str) -> bool {
    backend_from_id(id).is_some()
}

/// Point input at the backend this session's video resolved to; the two must not diverge.
/// `id` is `pf_vdisplay::input_backend_id` (`gamescope`/`kwin`/`libei`/`wlr`/`wlr-layout`).
///
/// Host-threaded, not `PUNKTFUNK_INPUT_BACKEND`. Call wherever a session compositor is
/// decided. The operator-pinned `PUNKTFUNK_COMPOSITOR` path deliberately does not, so that
/// knob stays in charge.
#[cfg(target_os = "linux")]
pub fn set_backend_id(id: &str) {
    let Some(backend) = backend_from_id(id) else {
        tracing::warn!(
            value = id,
            "unknown input backend id — leaving input routing alone"
        );
        return;
    };
    tracing::debug!(?backend, "input: session backend set");
    *SESSION_BACKEND.write().unwrap_or_else(|e| e.into_inner()) = Some(backend);
}

/// The host routes input on every platform; only Linux has a backend to choose between.
#[cfg(not(target_os = "linux"))]
pub fn set_backend_id(_id: &str) {}

/// Pick the injection backend for the current session.
///
/// gamescope hosts its own EIS (no portal) — inject there. Sway implements ScreenCast only,
/// so libei cannot run — wlr virtual-input. KWin `org_kde_kwin_fake_input` is direct (host
/// `.desktop`, no portal). GNOME has neither; libei via Mutter's direct
/// `org.gnome.Mutter.RemoteDesktop` (`libei_ei_source`), so headless-capable.
///
/// Order: live [`set_backend_id`] (from `pf_vdisplay::input_backend_id`), then
/// `PUNKTFUNK_INPUT_BACKEND`, then `PUNKTFUNK_COMPOSITOR`, then the session's desktop name.
/// Env rungs run only before a session publishes (and on the operator-pinned path, which
/// publishes nothing), so a live stream never `getenv`s — see [`SESSION_BACKEND`].
#[cfg(target_os = "linux")]
pub fn default_backend() -> Backend {
    if let Some(b) = session_backend() {
        return b;
    }
    if let Ok(v) = std::env::var("PUNKTFUNK_INPUT_BACKEND") {
        match backend_from_id(&v) {
            Some(b) => return b,
            None => tracing::warn!(
                value = v.trim(),
                "unknown PUNKTFUNK_INPUT_BACKEND — auto-detecting"
            ),
        }
    }
    let compositor = pf_host_config::config().compositor.clone();
    backend_for_pin_or_desktop(compositor.as_deref(), || {
        let desktop = pf_host_config::session::current_desktop().unwrap_or_default();
        desktop.to_ascii_uppercase()
    })
}

/// The backend the `PUNKTFUNK_COMPOSITOR` pin names, else the one the session's uppercased
/// desktop name implies. `desktop` is read only when the pin names no backend.
#[cfg(target_os = "linux")]
fn backend_for_pin_or_desktop(pin: Option<&str>, desktop: impl FnOnce() -> String) -> Backend {
    use punktfunk_core::CompositorPref as C;
    // Explicit compositor pick (per connect / mid-stream) outranks the desktop sniff.
    if let Some(pref) = pin.and_then(C::from_name) {
        match pref {
            C::Gamescope => return Backend::GamescopeEi,
            C::Kwin => return Backend::KwinFakeInput,
            // Hyprland, niri, mango and Aqueous serve the wlr virtual-input protocols, as sway
            // and river do.
            C::Wlroots | C::Hyprland | C::Niri | C::Mango | C::Aqueous => {
                return Backend::WlrVirtual
            }
            C::Umbriel => return Backend::WlrLayout,
            // Mutter reads the desktop below, as a pin that names no backend does.
            C::Mutter | C::Auto | C::Windows => {}
        }
    }
    let d = desktop();
    if d.contains("KDE") {
        Backend::KwinFakeInput
    } else if d.contains("UMBRIEL") {
        Backend::WlrLayout
    } else if d.contains("NIRI") {
        // Before GNOME: niri may advertise `niri:GNOME`, and serves no libei.
        Backend::WlrVirtual
    } else if d.contains("GNOME") {
        Backend::Libei
    } else {
        Backend::WlrVirtual
    }
}

#[cfg(target_os = "windows")]
pub fn default_backend() -> Backend {
    Backend::SendInput
}

#[cfg(target_os = "macos")]
pub fn default_backend() -> Backend {
    Backend::CgEvent
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub fn default_backend() -> Backend {
    Backend::Unsupported
}

/// Whether this backend can type committed text ([`InputKind::TextInput`], `HOST_CAP_TEXT_INPUT`).
/// Windows always (`KEYEVENTF_UNICODE`). Linux on wlroots (Unicode virtual keyboard), on KWin
/// with `keyboard_keysym`, in gamescope through its input method, and on GNOME whose Mutter takes
/// a keymap; libei elsewhere can only press host-layout keycodes and drops text.
#[cfg(target_os = "windows")]
pub fn text_input_supported() -> bool {
    true
}

/// Linux types text through the wlroots virtual keyboard, KWin 6.5+ keysyms, gamescope's
/// input method, and a keymap GNOME takes from Mutter 50.1.
#[cfg(target_os = "linux")]
pub fn text_input_supported() -> bool {
    match default_backend() {
        Backend::WlrVirtual | Backend::WlrLayout | Backend::GamescopeEi => true,
        Backend::KwinFakeInput => kwin_fake_input::keysym_supported(),
        Backend::Libei => {
            libei_ei_source() == libei::EiSource::MutterEis && mutter_text::supported()
        }
    }
}

/// macOS types any scalar as the Unicode string of a key event.
#[cfg(target_os = "macos")]
pub fn text_input_supported() -> bool {
    true
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub fn text_input_supported() -> bool {
    false
}

/// Whether wire touch contacts land on the desktop (`HOST_CAP2_TOUCH`).
/// libei and KWin carry touch; wlroots virtual-pointer has no touch protocol and drops
/// contacts. Welcome-time so a client can fall back from passthrough.
#[cfg(target_os = "linux")]
pub fn touch_supported() -> bool {
    !matches!(default_backend(), Backend::WlrVirtual | Backend::WlrLayout)
}

/// `PT_TOUCH` synthetic pointer, same 1809 probe as [`pen_supported`], without the pen
/// kill-switch.
#[cfg(target_os = "windows")]
pub fn touch_supported() -> bool {
    pen::synthetic_pen_available()
}

/// Contacts land as the pointer, scroll and gestures macOS emulates touch with
/// (`touch_plan`).
#[cfg(target_os = "macos")]
pub fn touch_supported() -> bool {
    true
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub fn touch_supported() -> bool {
    false
}

/// Whether this backend consumes normalized scroll ([`InputKind::Scroll`],
/// `HOST_CAP2_SCROLL`). Every shipped backend does — the mapper lowers it onto
/// each one's own primitives. Welcome-time; a host without the bit only sees
/// the legacy `MouseScroll` wire.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub fn scroll_supported() -> bool {
    true
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub fn scroll_supported() -> bool {
    false
}

/// Full-fidelity stylus (`HOST_CAP_PEN`). Linux: [`pen::VirtualPen`] uinput tablet.
/// Probe is "can we open the kernel's /dev/uinput" (same permission as virtual gamepads) plus
/// the `PUNKTFUNK_PEN` row. A seat's proxy there refuses a tablet. Welcome-time; clients
/// without the bit fold pen into touch/pointer.
#[cfg(target_os = "linux")]
pub fn pen_supported() -> bool {
    if !pf_host_config::row_bool("PUNKTFUNK_PEN") {
        return false;
    }
    let node = std::path::Path::new("/dev/uinput");
    uapi::open_nonblock("/dev/uinput").is_ok() && !pad_broker::proxied(node)
}

/// Synthetic PT_PEN/PT_TOUCH on Win10 1809+. Probe creates then destroys a PT_PEN device.
/// Same `PUNKTFUNK_PEN` kill-switch. Result also stands in for PT_TOUCH (both APIs arrived
/// in 1809).
#[cfg(target_os = "windows")]
pub fn pen_supported() -> bool {
    if !pf_host_config::row_bool("PUNKTFUNK_PEN") {
        return false;
    }
    pen::synthetic_pen_available()
}

/// CoreGraphics tablet events, offered with the Accessibility grant the pen's create needs,
/// read at each offer, and under the same `PUNKTFUNK_PEN` kill-switch.
#[cfg(target_os = "macos")]
pub fn pen_supported() -> bool {
    pf_host_config::row_bool("PUNKTFUNK_PEN") && post_event_access()
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub fn pen_supported() -> bool {
    false
}

/// Whether this host presents touchpad frames on a virtual touchpad (`FEATURE_TOUCHPAD`).
/// Welcome-time; the backend decides ([`touchpad::supported`]).
pub fn touchpad_supported() -> bool {
    touchpad::supported()
}

/// Whether the host OS turns a tap on that touchpad into a click (`FEATURE_TOUCHPAD_TAPS`).
pub fn touchpad_taps() -> bool {
    touchpad::taps()
}

/// Whether the session's compositor reads the uinput devices this crate makes: the pen, the
/// touchpad and the mouse. A headless compositor reads none. The first call for a compositor
/// process asks it and blocks up to two seconds; call it off the async path.
#[cfg(target_os = "linux")]
pub fn uinput_reaches() -> bool {
    uinput_reach::reaches()
}

/// What [`uinput_reaches`] last heard, without asking: `false` before the first answer.
#[cfg(target_os = "linux")]
pub fn uinput_reach_known() -> bool {
    uinput_reach::known()
}

/// Ask the compositor at host start, so the first session reads a kept yes.
#[cfg(target_os = "linux")]
pub fn uinput_ask_ahead() {
    uinput_reach::ask_ahead();
}

/// Whether the session's compositor has answered [`uinput_reaches`] before, however long ago.
#[cfg(target_os = "linux")]
pub fn uinput_reach_heard() -> bool {
    uinput_reach::heard()
}

/// No uinput off Linux: each device's own probe decides.
#[cfg(not(target_os = "linux"))]
pub fn uinput_reaches() -> bool {
    true
}

/// As [`uinput_reaches`].
#[cfg(not(target_os = "linux"))]
pub fn uinput_reach_known() -> bool {
    true
}

/// Whether the box-wide devices this crate makes reach this process's own user: seat0's active
/// session is this uid's ([`uinput_reach::desk_is_ours`]). Yes where nobody can tell.
#[cfg(target_os = "linux")]
pub fn desk_is_ours() -> bool {
    uinput_reach::desk_is_ours()
}

/// Whether this login session is on the console, where the virtual HID devices land.
#[cfg(target_os = "macos")]
pub fn desk_is_ours() -> bool {
    hid_input::on_console()
}

/// The Windows host follows the console session: the box is the principal.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn desk_is_ours() -> bool {
    true
}

/// Result of [`uinput_probe`].
///
/// [`pen_supported`] returns a bool, so "module missing" and "not in `input` group" look the
/// same and need different remedies. This keeps the errno. A verdict enum on purpose — this
/// crate must not learn the host's wire types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UinputVerdict {
    /// Virtual gamepads and the pen can be created.
    Ok,
    /// `EACCES`/`EPERM`: node present, this process may not open it. User not in `input`, or
    /// the udev rule granting that group was never installed.
    PermissionDenied { path: &'static str },
    /// `ENOENT` and friends: the node does not exist — module or rule missing.
    Missing { path: &'static str },
    /// Some other errno; carried verbatim rather than guessed at.
    Error { path: &'static str, message: String },
    /// No uinput/uhid injection on this platform.
    Inapplicable,
}

/// Nodes every virtual input device needs, in report order: `/dev/uinput` kills pen and
/// evdev pads; `/dev/uhid` kills DualSense/Switch Pro HID.
#[cfg(target_os = "linux")]
const INPUT_NODES: &[&str] = &["/dev/uinput", "/dev/uhid"];

/// Probe `/dev/uinput` and `/dev/uhid` as the backends will, keeping the errno. Two
/// `open()`s; diagnostics can re-run on demand.
#[cfg(target_os = "linux")]
pub fn uinput_probe() -> UinputVerdict {
    for &path in INPUT_NODES {
        let Err(err) = uapi::open_nonblock(path) else {
            continue;
        };
        return match err.raw_os_error() {
            Some(libc::EACCES) | Some(libc::EPERM) => UinputVerdict::PermissionDenied { path },
            Some(libc::ENOENT) | Some(libc::ENXIO) | Some(libc::ENODEV) => {
                UinputVerdict::Missing { path }
            }
            _ => UinputVerdict::Error {
                path,
                message: err.to_string(),
            },
        };
    }
    UinputVerdict::Ok
}

/// uinput/uhid are Linux; Windows injects through its own driver stack.
#[cfg(not(target_os = "linux"))]
pub fn uinput_probe() -> UinputVerdict {
    UinputVerdict::Inapplicable
}

/// usbip/vhci attach node as seen from here — [`vhci_probe`].
///
/// Device facts only: module present, process can write the node. Does not reason about
/// group membership; in-group-on-disk vs in-group-in-this-process needs the user database,
/// which is the host's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VhciVerdict {
    /// Module loaded, and this process or the seat's pad broker can write `attach`.
    Ok,
    /// No `/sys/devices/platform/vhci_hcd*/status`: module not loaded.
    ModuleMissing,
    /// Node present; this process cannot write it. Why is the host's question.
    NotWritable { path: String },
    /// No pad attaches over USB/IP on this OS.
    Inapplicable { why: &'static str },
}

/// Probe the vhci attach node for the USB/IP pads: module present, and `attach` writable by
/// this process or, on a seat that can't write it, the supervisor's pad broker listening.
///
/// Probed whatever the Deck, SC2 and DualSense gates say: a client can always ask for a
/// Switch 2 pad, which has no other USB transport.
/// `60-punktfunk.rules` `chgrp punktfunk` + `chmod 0660`, so only a process that actually
/// carries the group gets `W_OK`.
#[cfg(target_os = "linux")]
pub fn vhci_probe() -> VhciVerdict {
    let Some(base) = usbip::vhci_base() else {
        return VhciVerdict::ModuleMissing;
    };
    let attach = base.join("attach");
    let reachable = if pad_broker::brokered(&attach) {
        std::path::Path::new(pf_paths::seat::PADS_SOCKET).exists()
    } else {
        pad_broker::writable(&attach)
    };
    if reachable {
        VhciVerdict::Ok
    } else {
        VhciVerdict::NotWritable {
            path: attach.display().to_string(),
        }
    }
}

/// usbip/vhci is Linux-only.
#[cfg(not(target_os = "linux"))]
pub fn vhci_probe() -> VhciVerdict {
    VhciVerdict::Inapplicable {
        why: "USB/IP pads are a Linux feature.",
    }
}

/// The Windows virtual-gamepad driver as the last pad that met it saw it — [`pad_driver_probe`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PadDriverVerdict {
    /// No virtual pad has met its driver this run.
    Unseen,
    /// The driver attached at this host's revision.
    Current,
    /// The driver attached with an older revision: an old package still serves the pads.
    Stale { driver_rev: u32, host_rev: u32 },
    /// The driver speaks another channel protocol, so it refuses every pad.
    ProtocolMismatch { driver_proto: u32, host_proto: u32 },
    /// The pad reports another controller's VID/PID than its hardware id names.
    WrongIdentity { want: (u16, u16), got: (u16, u16) },
    /// No driver attached to the pad within the grace period.
    NotAttached,
}

/// Verdict for a pad whose driver just attached. `devtype` is the identity its hardware id
/// names, `driver_rev` what the driver stamped, `vid_pid` what its HID collection reports.
pub fn pad_attach_verdict(
    devtype: u8,
    driver_rev: u32,
    vid_pid: Option<(u16, u16)>,
) -> PadDriverVerdict {
    use pf_driver_proto::gamepad::{identity_vid_pid, GAMEPAD_DRIVER_REV};
    if let (Some(want), Some(got)) = (identity_vid_pid(devtype), vid_pid)
        && want != got
    {
        return PadDriverVerdict::WrongIdentity { want, got };
    }
    if driver_rev < GAMEPAD_DRIVER_REV {
        return PadDriverVerdict::Stale {
            driver_rev,
            host_rev: GAMEPAD_DRIVER_REV,
        };
    }
    PadDriverVerdict::Current
}

/// Whether a pad devnode that failed to start (`CM_PROB_FAILED_START`, 10) is one the driver
/// refused: its lowercase hardware ids name no identity. UMDF reports that refusal as
/// `STATUS_DEVICE_DATA_ERROR`, not the driver's own status, so the ids are the evidence.
pub fn pad_refused(problem: u32, hwids: &str) -> bool {
    problem == 10 && pf_driver_proto::gamepad::devtype_from_hwids(hwids).is_none()
}

#[cfg(target_os = "windows")]
static PAD_DRIVER: std::sync::Mutex<PadDriverVerdict> =
    std::sync::Mutex::new(PadDriverVerdict::Unseen);

/// The latest verdict a pad recorded this run; every pad binds the same driver package.
#[cfg(target_os = "windows")]
pub fn pad_driver_probe() -> PadDriverVerdict {
    PAD_DRIVER
        .lock()
        .map_or(PadDriverVerdict::Unseen, |v| v.clone())
}

#[cfg(target_os = "windows")]
pub(crate) fn note_pad_driver(verdict: PadDriverVerdict) {
    if let Ok(mut v) = PAD_DRIVER.lock() {
        *v = verdict;
    }
}

#[cfg(test)]
mod pad_driver_verdict_tests {
    use super::*;
    use pf_driver_proto::gamepad::{DEVTYPE_DUALSENSE, DEVTYPE_XBOX_ELITE, GAMEPAD_DRIVER_REV};

    /// An attached driver below this host's revision still serves pads, with old behaviour.
    /// Only the revision tells; the channel protocol matches.
    #[test]
    fn an_older_driver_revision_reads_as_stale() {
        let ds = Some((0x054C, 0x0CE6));
        assert_eq!(
            pad_attach_verdict(DEVTYPE_DUALSENSE, GAMEPAD_DRIVER_REV, ds),
            PadDriverVerdict::Current
        );
        assert_eq!(
            pad_attach_verdict(DEVTYPE_DUALSENSE, 0, ds),
            PadDriverVerdict::Stale {
                driver_rev: 0,
                host_rev: GAMEPAD_DRIVER_REV
            },
            "a driver older than the revision field stamps 0"
        );
        assert_eq!(
            pad_attach_verdict(DEVTYPE_DUALSENSE, GAMEPAD_DRIVER_REV, None),
            PadDriverVerdict::Current,
            "an unread VID/PID is no evidence against the pad"
        );
    }

    /// A failed start on a devnode whose ids carry no pf_* token is the driver's refusal.
    #[test]
    fn a_failed_pad_with_no_pf_id_reads_as_refused() {
        let unknown =
            "zz_unknown_pad;usb\\vid_054c&pid_0ce6&rev_0100&mi_03;usb\\vid_054c&pid_0ce6&mi_03;";
        assert!(pad_refused(10, unknown));
        assert!(!pad_refused(
            10,
            "pf_dualsense;usb\\vid_054c&pid_0ce6&mi_03;"
        ));
        assert!(
            !pad_refused(28, unknown),
            "no driver bound is not a refusal"
        );
    }

    /// An old driver that does not know a hardware id answers as a DualSense.
    #[test]
    fn a_pad_answering_as_another_controller_is_named() {
        assert_eq!(
            pad_attach_verdict(DEVTYPE_XBOX_ELITE, 0, Some((0x054C, 0x0CE6))),
            PadDriverVerdict::WrongIdentity {
                want: (0x045E, 0x0B22),
                got: (0x054C, 0x0CE6)
            }
        );
    }
}

/// Whether this process may create virtual pads on macOS — [`hid_device_probe`].
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HidDeviceVerdict {
    /// The host's signature carries the HID virtual device entitlement.
    Ready,
    /// It does not, as in an unsigned or ad hoc build: the system refuses every pad.
    Refused,
}

/// Reads this process's signature; creates no device, so a running game never sees a pad.
#[cfg(target_os = "macos")]
pub fn hid_device_probe() -> HidDeviceVerdict {
    if hid_user_device::entitled() {
        HidDeviceVerdict::Ready
    } else {
        HidDeviceVerdict::Refused
    }
}

static THREAD_BOOST: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Install the call this crate's input threads make first to raise their own priority: input
/// waits on them. First caller wins; later calls are ignored.
pub fn set_thread_boost(boost: fn()) {
    let _ = THREAD_BOOST.set(boost);
}

/// Run the [`set_thread_boost`] hook on the calling thread, if one is installed.
pub(crate) fn boost_this_thread() {
    if let Some(boost) = THREAD_BOOST.get() {
        boost();
    }
}

#[path = "inject/service.rs"]
mod service;
pub use service::{InjectorService, InputSender, Queued};

/// The compositor a libei connection goes to, as far as its EIS route goes.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EisCompositor {
    Mutter,
    Kwin,
    Other,
}

/// How libei reaches EIS. GNOME's portal `Start()` needs an approval a headless host cannot
/// give, so GNOME uses Mutter's direct `org.gnome.Mutter.RemoteDesktop`, the API of the Mutter
/// video backend. A seat host on KWin asks KWin itself: a person's headless session has no
/// portal grant, and none may be written into their home. Any other KWin uses the portal.
#[cfg(target_os = "linux")]
fn ei_source_for(seat_host: bool, compositor: EisCompositor) -> libei::EiSource {
    match compositor {
        EisCompositor::Mutter => libei::EiSource::MutterEis,
        EisCompositor::Kwin if seat_host => libei::EiSource::KwinEis,
        EisCompositor::Kwin | EisCompositor::Other => libei::EiSource::Portal,
    }
}

/// [`ei_source_for`] this host: the compositor the host pinned, else the session's desktop.
#[cfg(target_os = "linux")]
fn libei_ei_source() -> libei::EiSource {
    let desktop = pf_host_config::session::current_desktop()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let compositor = eis_compositor_for(pf_host_config::config().compositor.as_deref(), &desktop);
    ei_source_for(pf_paths::seat::role().is_seat_host(), compositor)
}

/// The [`EisCompositor`] for the `PUNKTFUNK_COMPOSITOR` pin and the uppercased desktop name.
/// A pin or a desktop that names Mutter wins over one that names KWin.
#[cfg(target_os = "linux")]
fn eis_compositor_for(pin: Option<&str>, desktop: &str) -> EisCompositor {
    use punktfunk_core::CompositorPref as C;
    let pinned = pin.and_then(C::from_name).map(|pref| match pref {
        C::Mutter => EisCompositor::Mutter,
        C::Kwin => EisCompositor::Kwin,
        C::Auto
        | C::Gamescope
        | C::Wlroots
        | C::Hyprland
        | C::Niri
        | C::Umbriel
        | C::Mango
        | C::Aqueous
        | C::Windows => EisCompositor::Other,
    });
    if pinned == Some(EisCompositor::Mutter) || desktop.contains("GNOME") {
        EisCompositor::Mutter
    } else if pinned == Some(EisCompositor::Kwin) || desktop.contains("KDE") {
        EisCompositor::Kwin
    } else {
        EisCompositor::Other
    }
}

#[cfg(all(test, target_os = "linux"))]
mod ei_source_tests {
    use super::*;
    use libei::EiSource;

    /// Only a seat host on KWin asks KWin for input; GNOME keeps Mutter's route and every
    /// other host the portal.
    #[test]
    fn a_seat_on_kwin_asks_kwin_and_every_other_host_keeps_its_route() {
        for seat_host in [false, true] {
            let route = |compositor| ei_source_for(seat_host, compositor);
            assert_eq!(route(EisCompositor::Mutter), EiSource::MutterEis);
            assert_eq!(route(EisCompositor::Other), EiSource::Portal);
        }
        assert_eq!(ei_source_for(true, EisCompositor::Kwin), EiSource::KwinEis);
        assert_eq!(ei_source_for(false, EisCompositor::Kwin), EiSource::Portal);
    }
}

/// The compositor pin and the desktop name, as the injector reads them.
#[cfg(all(test, target_os = "linux"))]
mod pin_tests {
    use super::*;

    /// The desktop names the sniff and the EIS pick are asked about.
    const DESKTOPS: &[&str] = &[
        "KDE",
        "GNOME",
        "ubuntu:GNOME",
        "niri:GNOME",
        "X-Cinnamon",
        "X-Cinnamon:GNOME-Flashback",
        "sway",
        "scroll",
        "Hyprland",
        "niri",
        "umbriel",
        "mango",
        "Aqueous",
        "gamescope",
        "XFCE",
        "kde",
    ];

    /// The backend a pin and a desktop pick; the caller uppercases the desktop.
    fn backend(pin: Option<&str>, desktop: &str) -> Backend {
        backend_for_pin_or_desktop(pin, || desktop.to_ascii_uppercase())
    }

    /// Every spelling the pin ladder answers for: the backend it names, or `None` where the pin
    /// falls through to the desktop sniff.
    #[test]
    fn the_pin_ladder_answers_every_spelling_as_it_does_today() {
        use Backend::*;
        let rows: &[(&str, Option<Backend>)] = &[
            ("kwin", Some(KwinFakeInput)),
            ("kde", Some(KwinFakeInput)),
            ("plasma", Some(KwinFakeInput)),
            // wanted: a mutter pin and its alias fall through, so the GNOME desktop picks libei
            ("mutter", None),
            ("gnome", None),
            ("wlroots", Some(WlrVirtual)),
            ("sway", Some(WlrVirtual)),
            ("wlr", Some(WlrVirtual)),
            ("river", Some(WlrVirtual)),
            ("hyprland", Some(WlrVirtual)),
            ("hypr", Some(WlrVirtual)),
            ("niri", Some(WlrVirtual)),
            ("biri", Some(WlrVirtual)),
            ("umbriel", Some(WlrLayout)),
            ("mango", Some(WlrVirtual)),
            ("mangowm", Some(WlrVirtual)),
            ("mangowc", Some(WlrVirtual)),
            ("aqueous", Some(WlrVirtual)),
            ("gamescope", Some(GamescopeEi)),
            // wanted: these four are wire values; a pin names a backend or nothing
            ("auto", None),
            ("detect", None),
            ("default", None),
            ("windows", None),
            ("KWin", Some(KwinFakeInput)),
            (" kwin ", Some(KwinFakeInput)),
            ("nope", None),
        ];
        for (spelling, want) in rows {
            for desktop in DESKTOPS {
                let got = backend(Some(spelling), desktop);
                match want {
                    Some(named) => assert_eq!(got, *named, "{spelling:?} on {desktop:?}"),
                    None => assert_eq!(got, backend(None, desktop), "{spelling:?} on {desktop:?}"),
                }
            }
        }
    }

    /// The desktop sniff, for a session whose pin names no backend.
    #[test]
    fn the_desktop_sniff_answers_every_desktop_name_as_it_does_today() {
        use Backend::*;
        let rows: &[(&str, Backend)] = &[
            ("KDE", KwinFakeInput),
            ("GNOME", Libei),
            ("ubuntu:GNOME", Libei),
            // wanted: niri is read before GNOME, as a niri session may say both
            ("niri:GNOME", WlrVirtual),
            ("X-Cinnamon", WlrVirtual),
            // accident: this sniff has no Cinnamon guard, so a desktop that also says GNOME reads
            // as GNOME and the other sniff refuses it
            ("X-Cinnamon:GNOME-Flashback", Libei),
            ("sway", WlrVirtual),
            ("scroll", WlrVirtual),
            ("Hyprland", WlrVirtual),
            ("niri", WlrVirtual),
            ("umbriel", WlrLayout),
            ("mango", WlrVirtual),
            ("Aqueous", WlrVirtual),
            // accident: detection stores `gamescope` for a Game Mode session and no arm reads it
            ("gamescope", WlrVirtual),
            ("XFCE", WlrVirtual),
            ("kde", KwinFakeInput),
        ];
        assert_eq!(rows.len(), DESKTOPS.len());
        for (desktop, want) in rows {
            assert_eq!(backend(None, desktop), *want, "{desktop:?}");
        }
    }

    /// The sniff reads names in a fixed order. A desktop that names two takes the one it reads
    /// first, wherever that one stands in the name.
    #[test]
    fn a_desktop_that_names_two_takes_the_one_the_sniff_reads_first() {
        assert_eq!(backend(None, "KDE:umbriel"), Backend::KwinFakeInput);
        assert_eq!(backend(None, "umbriel:KDE"), Backend::KwinFakeInput);
        assert_eq!(backend(None, "umbriel:niri"), Backend::WlrLayout);
        assert_eq!(backend(None, "niri:umbriel"), Backend::WlrLayout);
    }

    /// A pin outranks the desktop, and the desktop is read only when the pin names no backend.
    #[test]
    fn a_pin_that_names_a_backend_skips_the_desktop() {
        let got = backend_for_pin_or_desktop(Some("kwin"), || unreachable!("the pin decided"));
        assert_eq!(got, Backend::KwinFakeInput);
    }

    fn eis(pin: Option<&str>, desktop: &str) -> EisCompositor {
        eis_compositor_for(pin, &desktop.to_ascii_uppercase())
    }

    /// Every spelling the libei pick answers for, on a desktop that names neither KWin nor Mutter.
    #[test]
    fn the_eis_pick_answers_every_pin_spelling_as_it_does_today() {
        use EisCompositor::*;
        let rows: &[(&str, EisCompositor)] = &[
            ("kwin", Kwin),
            ("kde", Kwin),
            ("plasma", Kwin),
            ("mutter", Mutter),
            ("gnome", Mutter),
            ("wlroots", Other),
            ("sway", Other),
            ("wlr", Other),
            ("river", Other),
            ("hyprland", Other),
            ("hypr", Other),
            ("niri", Other),
            ("biri", Other),
            ("umbriel", Other),
            ("mango", Other),
            ("mangowm", Other),
            ("mangowc", Other),
            ("aqueous", Other),
            ("gamescope", Other),
            ("auto", Other),
            ("detect", Other),
            ("default", Other),
            ("windows", Other),
            ("KWin", Kwin),
            (" kwin ", Kwin),
            ("nope", Other),
        ];
        for (spelling, want) in rows {
            assert_eq!(eis(Some(spelling), "XFCE"), *want, "{spelling:?}");
        }
    }

    /// The desktop half of the libei pick, with no pin.
    #[test]
    fn the_eis_pick_answers_every_desktop_name_as_it_does_today() {
        use EisCompositor::*;
        let rows: &[(&str, EisCompositor)] = &[
            ("KDE", Kwin),
            ("GNOME", Mutter),
            ("ubuntu:GNOME", Mutter),
            // accident: this pick has no niri guard, so a niri session that also says GNOME reads
            // as GNOME and the other sniffs read it as niri
            ("niri:GNOME", Mutter),
            ("X-Cinnamon", Other),
            // accident: this pick has no Cinnamon guard, as the pin ladder's sniff has none
            ("X-Cinnamon:GNOME-Flashback", Mutter),
            ("sway", Other),
            ("scroll", Other),
            ("Hyprland", Other),
            ("niri", Other),
            ("umbriel", Other),
            ("mango", Other),
            ("Aqueous", Other),
            ("gamescope", Other),
            ("XFCE", Other),
            ("kde", Kwin),
        ];
        assert_eq!(rows.len(), DESKTOPS.len());
        for (desktop, want) in rows {
            assert_eq!(eis(None, desktop), *want, "{desktop:?}");
        }
    }

    /// Mutter is checked before KWin, so a desktop or a pin that names Mutter wins.
    #[test]
    fn a_mutter_desktop_outranks_a_kwin_pin_in_the_eis_pick() {
        use EisCompositor::*;
        // accident: the pin ladder lets a pin outrank the desktop, and here GNOME outranks a
        // kwin pin
        assert_eq!(eis(Some("kwin"), "GNOME"), Mutter);
        assert_eq!(eis(Some("mutter"), "KDE"), Mutter);
        assert_eq!(eis(Some("kwin"), "KDE"), Kwin);
        assert_eq!(eis(Some("mutter"), "GNOME"), Mutter);
    }
}

/// Which process serves a Windows devnode (`pf_driver_proto::gamepad::ChannelProof`).
/// Unforgeable; the sealed pad channel duplicates DATA from it instead of a
/// LocalService-writable mailbox.
#[cfg(target_os = "windows")]
#[path = "inject/windows/channel_proof.rs"]
pub mod channel_proof;
/// The desk fence: the console host tags the desk's physical controllers with its session, as
/// every host tags its virtual pads, so the seats' listings leave them alone.
#[cfg(target_os = "windows")]
#[path = "inject/windows/desk_fence.rs"]
pub mod desk_fence;
/// Wire D-pad bits → the hat octant every HID pad codec reports.
#[path = "inject/proto/dpad.rs"]
mod dpad;
#[cfg(target_os = "linux")]
#[path = "inject/linux/dualsense.rs"]
pub mod dualsense;
/// Virtual DualSense Edge via UMDF + shm (device-type 2). Wire back grips land on the Edge
/// native back/Fn buttons.
#[cfg(target_os = "windows")]
#[path = "inject/windows/dualsense_edge_windows.rs"]
pub mod dualsense_edge_windows;
/// DualSense HID contract, shared by Linux UHID ([`dualsense`]) and Windows UMDF
/// ([`dualsense_windows`]).
#[path = "inject/proto/dualsense_proto.rs"]
pub mod dualsense_proto;
/// Virtual DualSense over USB/IP (`vhci_hcd`) with its own USB Audio Class card — real USB
/// topology so wine can derive a ContainerId and GE-Proton finds an ALSA card. [`dualsense`]
/// uhid can do neither.
#[cfg(target_os = "linux")]
#[path = "inject/linux/dualsense_usbip.rs"]
pub mod dualsense_usbip;
/// Virtual DualSense via UMDF minidriver + shm host channel.
#[cfg(target_os = "windows")]
#[path = "inject/windows/dualsense_windows.rs"]
pub mod dualsense_windows;
#[cfg(target_os = "linux")]
#[path = "inject/linux/dualshock4.rs"]
pub mod dualshock4;
/// DualShock 4 HID codec, shared by Linux UHID ([`dualshock4`]) and Windows UMDF
/// ([`dualshock4_windows`]).
#[path = "inject/proto/dualshock4_proto.rs"]
pub mod dualshock4_proto;
/// Virtual DualShock 4 via UMDF + shm (device-type 1).
#[cfg(target_os = "windows")]
#[path = "inject/windows/dualshock4_windows.rs"]
pub mod dualshock4_windows;
/// Virtual 8BitDo pads in their own HID mode via UHID (`hid-generic`; SDL and Steam read hidraw).
#[cfg(target_os = "linux")]
#[path = "inject/linux/eightbitdo.rs"]
pub mod eightbitdo;
/// 8BitDo HID-mode codec. Not cfg-gated: pure byte-packing, so layout tests run on any host.
#[path = "inject/proto/eightbitdo_proto.rs"]
pub mod eightbitdo_proto;
/// Virtual 8BitDo pads via UMDF + shm (device types 9–11).
#[cfg(target_os = "windows")]
#[path = "inject/windows/eightbitdo_windows.rs"]
pub mod eightbitdo_windows;
#[cfg(target_os = "linux")]
#[path = "inject/linux/gamepad.rs"]
pub mod gamepad;
/// Virtual Xbox 360 pads via the in-tree XUSB companion UMDF driver (classic XInput).
#[cfg(target_os = "windows")]
#[path = "inject/windows/gamepad_windows.rs"]
pub mod gamepad;
/// RAII wrappers (`Shm` section+view, `SwDevice` devnode) shared by DualSense / DualShock 4
/// / XUSB so each resource closes on drop.
#[cfg(target_os = "windows")]
#[path = "inject/windows/gamepad_raii.rs"]
mod gamepad_raii;
#[cfg(target_os = "windows")]
pub use gamepad_raii::set_pad_session;
/// Virtual DualSense and DualSense Edge on macOS.
#[cfg(target_os = "macos")]
#[path = "inject/macos/dualsense_macos.rs"]
pub mod dualsense_macos;
/// Virtual DualShock 4 on macOS.
#[cfg(target_os = "macos")]
#[path = "inject/macos/dualshock4_macos.rs"]
pub mod dualshock4_macos;
/// `vmouse-spike --selftest`: checks the device's input reads as hardware.
#[cfg(target_os = "windows")]
#[path = "inject/windows/hid_selftest.rs"]
pub mod hid_selftest;
/// `IOHIDUserDevice` and [`hid_user_device::HidUserDevice`], the one device every macOS pad
/// drives.
#[cfg(target_os = "macos")]
#[path = "inject/macos/hid_user_device.rs"]
pub mod hid_user_device;
/// HORIPAD for Steam codec. Not cfg-gated, like [`eightbitdo_proto`].
#[path = "inject/proto/hori_proto.rs"]
pub mod hori_proto;
/// Virtual HORIPAD for Steam via UHID (`hid-generic`; SDL and Steam read hidraw).
#[cfg(target_os = "linux")]
#[path = "inject/linux/hori_steam.rs"]
pub mod hori_steam;
/// Virtual HORIPAD for Steam via UMDF + shm (device type 12).
#[cfg(target_os = "windows")]
#[path = "inject/windows/hori_windows.rs"]
pub mod hori_windows;
/// Resident virtual HID mouse + keyboard via pf-mouse UMDF. Keeps `SM_MOUSEPRESENT` true on
/// headless hosts so DWM composites a cursor into the IDD frame, and carries the console
/// host's mouse and keyboard input as hardware reports.
#[cfg(target_os = "windows")]
#[path = "inject/windows/mouse_windows.rs"]
pub mod mouse_windows;
/// The seat pad broker: the wire a seat host asks the supervisor for a pad on, and the relay
/// the supervisor runs for it ([`pad_broker::relay`]).
#[cfg(target_os = "linux")]
#[path = "inject/linux/pad_broker.rs"]
pub mod pad_broker;
/// Buddy pads ([`pad_buddy::BuddyHub`]): sessions sharing one OS slot. Pure state, built on
/// every target like [`pad_pool`].
#[path = "inject/pad_buddy.rs"]
pub mod pad_buddy;
/// Virtual-pad creation-retry ([`pad_gate::PadGate`]), driven by [`pad_slots`]. Replaces a
/// per-backend permanent `broken` latch with capped-backoff retry.
///
/// Built on every target: pure `std::time` arithmetic. Gating it meant its tests — and
/// [`pad_slots`]' — could not run off a host box.
#[path = "inject/pad_gate.rs"]
pub mod pad_gate;
/// Host-wide OS pad slots ([`pad_pool::PadSlotPool`]) and per-session wire-index → slot map
/// ([`pad_pool::PadSlotMap`]).
///
/// Every OS name a virtual pad needs (mailboxes, `SwDeviceCreate` ids, DualSense MAC, Deck
/// serial, Switch MAC) is derived from a pad index, while every client numbers its first
/// pad 0 and the host serves several sessions. This is what keeps those from colliding.
///
/// Built on every target like [`pad_gate`]: a bitmap and an array, no OS pad API. The
/// collision only a multi-session host can show, so the policy has tests everywhere or
/// nowhere.
#[path = "inject/pad_pool.rs"]
pub mod pad_pool;
/// One sealed-channel UMDF pad ([`pad_shm::ShmPad`]): section, devnode and attach watcher, shared
/// by every Windows HID pad identity.
#[cfg(target_os = "windows")]
#[path = "inject/windows/pad_shm.rs"]
mod pad_shm;
/// Host half of a Windows pad's `PadShm` section: stamp order, input seqlock, output-ring
/// reader. Every access goes through the bounds-checked `SectionView`, so its tests run on
/// every OS.
#[path = "inject/pad_shm_ring.rs"]
mod pad_shm_ring;
/// Virtual-pad slot table + create lifecycle ([`pad_slots::PadSlots`]): `Vec<Option<Pad>>`,
/// `active_mask` unplug sweep, gate-checked create.
///
/// Built on every target like [`pad_gate`]: the backend supplies the pad type and `open`
/// closure, so a platform gate only blocked tests. [`pad_slots::PadCreateFault`] describes
/// a `cfg(windows)` failure only a Windows box produces — classification tests run
/// everywhere or nowhere.
#[path = "inject/pad_slots.rs"]
pub mod pad_slots;
/// Wakes a session's input thread when one of its pads has a request waiting
/// ([`pad_wake::PadWake`]).
#[cfg(target_os = "linux")]
#[path = "inject/linux/pad_wake.rs"]
pub mod pad_wake;
/// The IMU clock virtual pads stamp into their input reports ([`sensor_clock::SensorClock`]):
/// elapsed time in DualSense 1/3 µs, DualShock 4 5.33 µs, and µs for 8BitDo and HORIPAD.
#[path = "inject/sensor_clock.rs"]
pub mod sensor_clock;
/// Virtual Steam Deck via UHID — kernel `hid-steam` binds it as a real Deck.
#[cfg(target_os = "linux")]
#[path = "inject/linux/steam_controller.rs"]
pub mod steam_controller;
/// Virtual Steam Controller 2 (Triton, `28DE:1302`) via UHID — raw passthrough of a
/// client-captured physical pad; Steam Input drives hidraw (no kernel driver binds it).
#[cfg(target_os = "linux")]
#[path = "inject/linux/steam_controller2.rs"]
pub mod steam_controller2;
/// Virtual 2015 Steam Controller (`28DE:1102`) via UMDF + shm (device-type 15): raw mirror of
/// a client-captured pad, typed fallback, Steam's feature writes back to the client.
#[cfg(target_os = "windows")]
#[path = "inject/windows/steam_controller_windows.rs"]
pub mod steam_controller_windows;
/// Virtual Steam Deck via UMDF + shm (device-type 3). Steam Input promotes it because of
/// the `&MI_02` hardware-id synthesis.
#[cfg(target_os = "windows")]
#[path = "inject/windows/steam_deck_windows.rs"]
pub mod steam_deck_windows;
/// Virtual Steam Deck via USB gadget (`raw_gadget` + `dummy_hcd`), controller on USB interface
/// 2 so Steam Input promotes it. On by default on SteamOS only; [`steam_usbip`] is the other.
#[cfg(target_os = "linux")]
#[path = "inject/linux/steam_gadget.rs"]
pub mod steam_gadget;
/// Steam Controller / Steam Deck HID contract (descriptor, byte-exact Deck serializer,
/// XInput/rich mappers, rumble parser). Linux UHID ([`steam_controller`]) and Windows UMDF
/// ([`steam_deck_windows`]).
#[path = "inject/proto/steam_proto.rs"]
pub mod steam_proto;
/// Fallback remap of Steam-only inputs onto a non-Steam backend, plus Deck motion rescale.
/// Shared by DualSense/DS4 (slot-less pads that must fold Steam back grips). Deck rescale
/// is Linux-only but builds everywhere, so its tests run on any host.
#[path = "inject/proto/steam_remap.rs"]
pub mod steam_remap;
/// Virtual Steam Deck over USB/IP (`vhci_hcd`). Steam-Input-promotable on non-SteamOS hosts
/// where `dummy_hcd`/`raw_gadget` are not built. In-tree and signed; no MOK.
#[cfg(target_os = "linux")]
#[path = "inject/linux/steam_usbip.rs"]
pub mod steam_usbip;
/// Switch 2 Pro / GameCube codec for `switch2_usbip`. Not cfg-gated: pure byte-packing.
#[path = "inject/proto/switch2_proto.rs"]
pub mod switch2_proto;
/// Virtual Switch 2 Pro / GameCube controllers over USB/IP: the libusb-only pads.
#[cfg(target_os = "linux")]
#[path = "inject/linux/switch2_usbip.rs"]
pub mod switch2_usbip;
/// Virtual Switch Pro via UHID (kernel `hid-nintendo`).
#[cfg(target_os = "linux")]
#[path = "inject/linux/switch_pro.rs"]
pub mod switch_pro;
/// Virtual Switch Pro Controller on macOS.
#[cfg(target_os = "macos")]
#[path = "inject/macos/switch_pro_macos.rs"]
pub mod switch_pro_macos;
/// Virtual Switch Pro Controller (`057E:2009`) via UMDF + shm (device-type 8). The driver
/// answers the handshake; the host publishes `0x30` state and reads rumble and player lights.
#[cfg(target_os = "windows")]
#[path = "inject/windows/switch_pro_windows.rs"]
pub mod switch_pro_windows;
/// Switch Pro state mapping and feedback parsing, used by [`switch_pro`] and
/// `switch_pro_windows`. Not cfg-gated (same reason as `triton_proto`): pure byte-packing, so
/// layout tests and the IMU unit contract in `tests/motion_contract.rs` run on any host.
#[path = "inject/proto/switch_proto.rs"]
pub mod switch_proto;
/// Sysfs/procfs poll helpers shared by the Linux backends' `#[ignore]`d device tests.
#[cfg(all(test, target_os = "linux"))]
#[path = "inject/linux/test_sysfs.rs"]
mod test_sysfs;
/// Steam Controller 2 (Triton) contract: state layout, feature query-dance, rumble parse.
/// Not cfg-gated like `steam_controller2`: pure byte-packing, so layout tests run on any
/// host — consumers are Linux uhid/usbip and Windows `triton_windows`.
#[path = "inject/proto/triton_proto.rs"]
pub mod triton_proto;
/// Virtual Steam Controller 2 over USB/IP — USB device byte-matched to the physical wired
/// pad's captured descriptors, so Steam lists it (UHID is invisible to Steam). Preferred
/// transport of [`steam_controller2`].
#[cfg(target_os = "linux")]
#[path = "inject/linux/triton_usbip.rs"]
pub mod triton_usbip;
/// Virtual Steam Controller 2 (Triton, `28DE:1302`) via UMDF + shm (device-type 7). Raw
/// passthrough of a client-captured physical pad; Steam feature/output writes drain back
/// kind-tagged (FEATURE vs OUTPUT) for replay on the client's real controller.
#[cfg(target_os = "windows")]
#[path = "inject/windows/triton_windows.rs"]
pub mod triton_windows;
/// Device-node `open` and typed `ioctl`, shared by [`uinput_abi`], [`steam_gadget`] and the
/// `/dev/uinput` probes.
#[cfg(target_os = "linux")]
#[path = "inject/linux/uapi.rs"]
mod uapi;
/// `/dev/uhid` event ABI and [`uhid_abi::UhidDevice`], the one device every UHID gamepad
/// backend drives.
#[cfg(target_os = "linux")]
#[path = "inject/linux/uhid_abi.rs"]
pub mod uhid_abi;
/// Virtual-pad manager ([`uhid_manager::UhidManager`]) — event routing, frame merge,
/// heartbeat, and feedback pump shared by every UHID and UMDF pad, XUSB included; each
/// supplies only its protocol via [`uhid_manager::PadProto`].
#[path = "inject/uhid_manager.rs"]
pub mod uhid_manager;
/// `/dev/uinput` ABI and device shared by the uinput pad and pen.
#[cfg(target_os = "linux")]
#[path = "inject/linux/uinput_abi.rs"]
mod uinput_abi;
/// USB/IP attach on `vhci_hcd` shared by every usbip pad: the emulation server, the import
/// handshake and the vhci sysfs ports.
#[cfg(target_os = "linux")]
#[path = "inject/linux/usbip.rs"]
pub mod usbip;
/// The relay between a USB/IP pad and its server, and the devices a server builds from this
/// crate's tables: the one place a seat's USB device is defined.
#[cfg(target_os = "linux")]
#[path = "inject/linux/usbip_relay.rs"]
pub mod usbip_relay;
/// Byte-level tracing of the USB/IP socket (`PUNKTFUNK_USBIP_TRACE`). A framing bug in that
/// stream is only visible as damage the kernel notices later, so the wire itself has to be
/// recoverable.
#[cfg(target_os = "linux")]
#[path = "inject/linux/usbip_trace.rs"]
pub mod usbip_trace;
/// Virtual Xbox Wireless, One S and Elite Series 2 pads on macOS.
#[cfg(target_os = "macos")]
#[path = "inject/macos/xbox_macos.rs"]
pub mod xbox_macos;
/// Xbox HID codec — report `pf-gamepad` serves as device-types 4/5/6 (Wireless / One S /
/// Elite Series 2). Wireless has Share; One S and Elite serve the descriptor cut without it.
/// Gives HID footing `pf-xusb` never had: Steam / WGI / GameInput / DirectInput cannot see an
/// XUSB-interface-only device.
///
/// Not cfg-gated: pure byte-packing, so layout tests run on any host — including machines
/// that cannot build the Windows backends.
#[path = "inject/proto/xbox_proto.rs"]
pub mod xbox_proto;
/// Virtual Xbox pads via UMDF — Wireless (device-type 4), One S (5), Elite Series 2 (6).
/// HID-visible alternative to [`gamepad`]'s XUSB companion, which Steam / WGI / GameInput
/// / DirectInput cannot enumerate (XUSB interface only). VID/PID, product string, and INF
/// model line differ per identity; One S and Elite share the descriptor without Share.
#[cfg(target_os = "windows")]
#[path = "inject/windows/xbox_windows.rs"]
pub mod xbox_windows;
/// The macOS default pad is the Xbox Wireless `0B13`: macOS has no XInput, and `045E:028E` is
/// not allowed virtual.
#[cfg(target_os = "macos")]
pub mod gamepad {
    pub use crate::xbox_macos::XboxMacManager as GamepadManager;
}
/// Stub — no virtual gamepad backend on this platform; events are dropped.
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub mod gamepad {
    #[derive(Default)]
    pub struct GamepadManager;
    impl GamepadManager {
        pub fn new() -> Self {
            GamepadManager
        }
        pub fn handle(&mut self, _ev: &punktfunk_core::input::GamepadEvent) {}
        pub fn pump_rumble(&mut self, _send: impl FnMut(u16, u16, u16, u16, u16)) {}
    }
}
/// "Punktfunk Pen" uinput virtual tablet — per-session stylus the native pen plane injects
/// through.
#[cfg(target_os = "linux")]
#[path = "inject/linux/pen.rs"]
pub mod pen;
/// PT_PEN/PT_TOUCH synthetic pointer devices. `pen::VirtualPen` is the PT_PEN device;
/// `pen::SyntheticTouch` backs the SendInput injector's wire-touch path.
#[cfg(target_os = "windows")]
#[path = "inject/windows/pointer_windows.rs"]
pub mod pen;
/// The Linux pen's transitions → evdev events. Pure, so its tests run on any OS.
#[cfg(any(target_os = "linux", test))]
#[path = "inject/linux/pen_frames.rs"]
mod pen_frames;
#[cfg(any(target_os = "windows", test))]
#[path = "inject/windows/pointer_plan.rs"]
mod pointer_plan;
/// Streamed output's desktop rect that every absolute coordinate (pen, touch, absolute
/// mouse) maps into — published at capture bring-up, resolved through the CCD source rect
/// (cursor-readback poller's resolver, so both directions agree). Mapping over the whole
/// virtual desktop is the Extend-topology offset bug.
#[cfg(target_os = "windows")]
#[path = "inject/windows/stream_target.rs"]
pub mod stream_target;
#[cfg(target_os = "windows")]
pub use stream_target::{set_screen_target, set_stream_target};
/// Streamed compositor output (by name) that absolute coordinates map into — counterpart
/// of Windows `stream_target`. Published at capture bring-up; wlroots binds its pointer to
/// that `wl_output`.
#[cfg(target_os = "linux")]
#[path = "inject/linux/stream_output.rs"]
pub mod stream_output;
#[cfg(target_os = "linux")]
pub use stream_output::{set_stream_output, stream_output};
#[cfg(target_os = "macos")]
#[path = "inject/macos/cgevent.rs"]
mod cgevent;
#[cfg(any(target_os = "macos", test))]
#[path = "inject/macos/cgevent_plan.rs"]
mod cgevent_plan;
/// The virtual HID mouse and keyboard in front of CGEvent, behind `PUNKTFUNK_HID_INPUT=1`.
#[cfg(any(target_os = "macos", test))]
#[path = "inject/macos/hid_input.rs"]
mod hid_input;
#[cfg(target_os = "macos")]
#[path = "inject/macos/layout.rs"]
mod mac_layout;
#[cfg(any(target_os = "macos", test))]
#[path = "inject/macos/pen_plan.rs"]
mod pen_plan;
#[cfg(any(target_os = "macos", test))]
#[path = "inject/macos/touch_plan.rs"]
mod touch_plan;
#[cfg(target_os = "macos")]
pub use cgevent::{
    post_event_access, request_post_event_access, set_screen_display, set_stream_display,
};
/// The session's stylus as CoreGraphics tablet events.
#[cfg(target_os = "macos")]
pub mod pen {
    pub use crate::cgevent::VirtualPen;
}
/// Stub — no pen injection backend on this platform. `pen_supported()` is false here, so no
/// host advertises the cap and no batches arrive.
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub mod pen {
    use anyhow::{bail, Result};
    pub struct VirtualPen;
    impl VirtualPen {
        pub fn create() -> Result<VirtualPen> {
            bail!("no pen injection backend on this platform")
        }
        pub fn apply_batch(&mut self, _transitions: &[punktfunk_core::quic::PenTransition]) {}
    }
}
/// Per-session uinput multitouch touchpad the native touchpad plane presents frames on.
#[cfg(target_os = "linux")]
#[path = "inject/linux/touchpad.rs"]
pub mod touchpad;
/// Per-session Precision Touchpad (HID) the native touchpad plane presents frames on.
#[cfg(target_os = "windows")]
#[path = "inject/windows/touchpad_windows.rs"]
pub mod touchpad;
/// Stub — no virtual touchpad elsewhere. `supported()` is false, so no host offers the feature
/// and no frames arrive.
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub mod touchpad {
    use anyhow::{bail, Result};
    use punktfunk_core::quic::PadState;
    pub fn supported() -> bool {
        false
    }
    pub fn taps() -> bool {
        false
    }
    pub struct VirtualTouchpad;
    impl VirtualTouchpad {
        pub fn create() -> Result<VirtualTouchpad> {
            bail!("no virtual touchpad backend on this platform")
        }
        pub fn apply(&mut self, _pad: &PadState) {}
    }
}
#[cfg(target_os = "linux")]
#[path = "inject/linux/gamescope_text.rs"]
mod gamescope_text;
#[cfg(target_os = "linux")]
#[path = "inject/linux/kwin_fake_input.rs"]
mod kwin_fake_input;
#[cfg(target_os = "linux")]
#[path = "inject/linux/kwin_text.rs"]
mod kwin_text;
#[cfg(target_os = "linux")]
#[path = "inject/linux/libei.rs"]
mod libei;
/// Injector-lifetime uinput mouse a client's own mouse lands on.
#[cfg(target_os = "linux")]
#[path = "inject/linux/mouse.rs"]
mod mouse;
/// Committed text on GNOME, on spare keys of its keymap.
#[cfg(target_os = "linux")]
#[path = "inject/linux/mutter_text.rs"]
mod mutter_text;
#[cfg(target_os = "windows")]
#[path = "inject/windows/sendinput.rs"]
mod sendinput;
#[cfg(target_os = "linux")]
#[path = "inject/linux/typed_keys.rs"]
mod typed_keys;
/// Whether the session's compositor reads this crate's uinput devices.
#[cfg(target_os = "linux")]
#[path = "inject/linux/uinput_reach.rs"]
mod uinput_reach;
#[cfg(target_os = "linux")]
#[path = "inject/linux/wlr.rs"]
mod wlr;

/// `CLOCK_MONOTONIC` in µs: the clock libinput and the compositor stamp input with.
/// Clients compare our stamps with the compositor's synthesised events; GTK closes a
/// menu whose popup-grab release looks more than 500 ms after our press.
#[cfg(target_os = "linux")]
fn monotonic_us() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `CLOCK_MONOTONIC` is a valid clock id and `ts` is a live, writable timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1_000
}

#[cfg(all(test, target_os = "linux"))]
mod clock_tests {
    /// A stamp is a reading of `CLOCK_MONOTONIC` itself, not time since some private start.
    #[test]
    fn input_is_stamped_on_the_compositors_clock() {
        let read = || {
            let mut ts = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: as in `monotonic_us`: a valid clock id and a live, writable timespec.
            unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
            ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1_000
        };
        let before = read();
        let stamp = super::monotonic_us();
        assert!((before..=read()).contains(&stamp));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod backend_select_tests {
    use super::*;

    /// Session backend is a published value ([`set_backend_id`]) and outranks every env
    /// rung. [`default_backend`] runs per input batch, so a `getenv` there would race a
    /// connect-path `setenv`. Makes no claim about the environment: nothing needs to write it,
    /// so the test does not.
    #[test]
    fn the_session_backend_threads_through_instead_of_the_process_env() {
        set_backend_id("gamescope");
        assert_eq!(default_backend(), Backend::GamescopeEi);
        // A mid-stream Game→Desktop switch re-publishes; input follows, with no env write.
        set_backend_id("kwin");
        assert_eq!(default_backend(), Backend::KwinFakeInput);
        // An unrecognised id must leave routing where it was, not retarget a backend the
        // video side did not choose.
        set_backend_id("not-a-backend");
        assert_eq!(default_backend(), Backend::KwinFakeInput);
    }

    /// Every id `pf_vdisplay::input_backend_id` can emit must be one this crate accepts.
    /// The two are halves of one contract across a crate boundary the compiler cannot
    /// check — pf-vdisplay must not depend on pf-inject, so it emits `&'static str` and
    /// this pins the receiving end. Counterpart:
    /// `every_compositor_names_the_injector_backend_that_matches_it` in pf-vdisplay.
    #[test]
    fn every_id_the_video_side_emits_maps_to_a_backend() {
        for (id, want) in [
            ("gamescope", Backend::GamescopeEi),
            ("kwin", Backend::KwinFakeInput),
            ("libei", Backend::Libei),
            ("wlr", Backend::WlrVirtual),
            ("wlr-layout", Backend::WlrLayout),
        ] {
            assert_eq!(backend_from_id(id), Some(want), "{id}");
        }
        assert_eq!(backend_from_id("not-a-backend"), None);
    }
}

/// A file by its path from the repository root, in the checkout the test runs in. CI reuses a
/// test binary across checkouts, so a baked `env!("CARGO_MANIFEST_DIR")` can name one that is
/// gone; cargo sets the variable again for every test run.
#[cfg(all(test, windows))]
pub(crate) fn repo_file(rel: &str) -> std::path::PathBuf {
    let dir =
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").into());
    std::path::Path::new(&dir).join("../../..").join(rel)
}
