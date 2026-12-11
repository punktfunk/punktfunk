//! Client-sized virtual outputs for capture; released on disconnect.
//!
//! [`VirtualDisplay`] is the compositor-agnostic driver. [`VirtualDisplay::create`]
//! returns a [`VirtualOutput`] (capture target + RAII keepalive). Physical-monitor
//! capture is [`DisplayOwnership::External`]: lifecycle policy must not alter the
//! display. Gamescope spawn/manage/attach is [`GamescopeRoute`].

// Linux keeps `dead_code` on. Windows/macOS allow it: `proc`/`session`/`routing`/
// `monitors`/`lifecycle` exist for the Linux backends and are unused there. The
// Windows backend (`vdisplay/windows/`) is not enforced; review has to catch orphans.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use anyhow::Result;
pub use punktfunk_core::Mode;
#[cfg(target_os = "linux")]
use std::os::fd::OwnedFd;

/// Registry create/release of a managed virtual display. The host registers
/// [`DISPLAY_EVENT_SINK`]; this crate does not own the SSE bus type.
pub enum DisplayEvent {
    Created {
        backend: String,
        width: u32,
        height: u32,
        refresh_hz: u32,
    },
    Released {
        count: u32,
    },
}

/// Host SSE sink. Unset at startup: events before register are dropped.
pub static DISPLAY_EVENT_SINK: std::sync::OnceLock<Box<dyn Fn(DisplayEvent) + Send + Sync>> =
    std::sync::OnceLock::new();

pub(crate) fn emit_display_event(ev: DisplayEvent) {
    if let Some(sink) = DISPLAY_EVENT_SINK.get() {
        sink(ev);
    }
}

/// Backend contract: [`DisplayOwnership`], [`VirtualOutput`], [`VirtualDisplay`].
/// Re-exported so `crate::VirtualDisplay` stays the public name.
#[path = "vdisplay/backend.rs"]
pub(crate) mod backend;
#[cfg(target_os = "linux")]
pub use backend::{DeferredCast, SessionCast, SessionCastParts};
pub use backend::{
    DisplayOwnership, IdleWatch, Placing, SessionIsolation, SessionParams, VirtualDisplay,
    VirtualOutput,
};
/// What a backend changed on the desk, journaled before the step so teardown — or the next
/// host, after a crash — takes it back ([`VirtualDisplay::undo`]).
#[path = "vdisplay/topology_journal.rs"]
pub(crate) mod topology_journal;
/// Negotiated ScreenCast cursor mode of a portal-backed output
/// ([`VirtualDisplay::last_portal_cursor_mode`]). The verdict is the caller's.
pub use portal_cursor::Mode as PortalCursorMode;
pub use topology_journal::Undo;

/// A [`VirtualDisplay`] that records its calls and plays a script, for tests.
#[cfg(test)]
#[path = "vdisplay/fake.rs"]
pub(crate) mod fake;

/// Time-bounded child-process helpers. Compositor queries shell out; an unbounded wait wedges the session thread.
#[path = "vdisplay/proc.rs"]
pub(crate) mod proc;

#[path = "vdisplay/session.rs"]
pub(crate) mod session;
pub use session::{
    apply_session_env, compositor_for_kind, detect_active_session, observe_session_instance,
    settle_desktop_portal, try_recover_session, ActiveKind, ActiveSession, SessionEnv,
};
#[cfg(target_os = "linux")]
pub use session::{session_epoch, session_x11_env};

/// The compositor's windows and the verbs the launch path runs on the game's.
#[cfg(target_os = "linux")]
#[path = "vdisplay/toplevels.rs"]
pub(crate) mod toplevels;
#[cfg(target_os = "linux")]
pub use toplevels::{
    list_all_toplevels, list_toplevels, move_toplevel_to_output, places_windows, toplevels_token,
    window_action, Toplevel, WindowVerb,
};

#[path = "vdisplay/routing.rs"]
pub(crate) mod routing;
pub use routing::{
    box_left_game_mode, cancel_pending_tv_restore, input_backend_id, managed_session_available,
    mark_session, preflight_takeover_privilege, reclaim_topology_journal, release_autologin_mask,
    resolve_gamescope_route, restore_managed_session, restore_takeover_now,
    restore_takeover_on_startup, session_left, start_restore_worker, takeover_privilege_verdict,
    wants_dedicated_game_session, GamescopeRoute, SessionMark, TakeoverInapplicable,
    TakeoverVerdict,
};
#[cfg(target_os = "linux")]
pub use routing::{
    claim_workspace, dedicated_game_exited, flatpak_without_document_portal, focus_streamed_output,
    gamescope_presenting, gamescope_xwayland_cursor_targets, held_managed_session,
    launch_into_gamescope_session, launch_is_nested, launch_is_steam, pin_tablet_to_streamed_head,
    release_managed_session, steam_appid_from_launch, steam_owns_desk, watch_steam_game_exit,
    GamescopeHdrContent, TabletIdentity, WorkspaceClaim,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compositor {
    /// KWin / Plasma 6 — `zkde_screencast` virtual output.
    Kwin,
    /// wlroots proper (Sway / scroll / River) — headless `swaymsg create_output`.
    Wlroots,
    /// Mutter / GNOME — headless backend + Mutter DBus `RecordVirtual`.
    Mutter,
    /// gamescope — spawned headless at the client's size/refresh; capture its PipeWire node.
    Gamescope,
    /// Hyprland — `hyprctl output create` + xdph ScreenCast. Distinct from
    /// [`Wlroots`]: it serves the wlr client protocols without wlroots (0.42+), so
    /// virtual-input is shared but IPC and portal are not.
    Hyprland,
    /// niri — `CreateVirtualOutput` over its JSON IPC socket. Only a niri that serves that
    /// request can host (the biri fork today); `design/niri-support.md`.
    Niri,
    /// Umbriel, Noctalia's wlroots compositor — `output-create` over its JSON IPC socket,
    /// captured directly (no portal). `design/umbriel-support.md`.
    Umbriel,
    /// mango, a dwl-based wlroots compositor: a named headless output over its JSON IPC socket,
    /// moded over output management and captured directly (no portal).
    Mango,
    /// The pf-vdisplay IddCx driver — a Windows host's only backend. Never in [`Compositor::all`].
    Windows,
    /// A macOS host: a session's own screen is a virtual display where macOS offers one, else
    /// a mirror of the main display (`vdisplay/macos.rs`). Never in [`Compositor::all`].
    #[cfg(target_os = "macos")]
    MacOs,
}

impl Compositor {
    /// Wire / management id: the [`punktfunk_core::CompositorPref`] spelling. macOS has no
    /// wire byte and is `macos`.
    pub fn id(self) -> &'static str {
        #[cfg(target_os = "macos")]
        if self == Compositor::MacOs {
            return "macos";
        }
        self.as_pref().as_str()
    }

    /// True unless this backend can stand a session up from nothing ([`Compositor::Gamescope`]).
    /// Desktop backends attach over IPC; with no compositor running, `create` can only fail.
    pub fn needs_live_session(self) -> bool {
        !matches!(self, Compositor::Gamescope)
    }

    /// Keeps a `keep_monitors` head lit under `exclusive`: its exclusive path filters through
    /// `monitors::darkens`. Mutter's sole-monitor config and Windows never read the list.
    pub fn honours_keep_monitors(self) -> bool {
        #[cfg(target_os = "macos")]
        if self == Compositor::MacOs {
            return true;
        }
        matches!(
            self,
            Compositor::Kwin
                | Compositor::Hyprland
                | Compositor::Wlroots
                | Compositor::Niri
                | Compositor::Umbriel
                | Compositor::Mango
        )
    }

    /// Runs its virtual display at a rate that is not whole hertz ([`runs_fractional_rates`]).
    pub fn runs_fractional_rates(self) -> bool {
        runs_fractional_rates(match self {
            Compositor::Windows => "pf-vdisplay",
            other => other.id(),
        })
    }

    /// Makes the streamed screen the desktop's main one under `primary`. The tiling backends
    /// only focus it, so there `primary` is `extend` (`exclusive_wanted`).
    pub fn has_primary(self) -> bool {
        #[cfg(target_os = "macos")]
        if self == Compositor::MacOs {
            return true;
        }
        matches!(
            self,
            Compositor::Kwin | Compositor::Mutter | Compositor::Windows
        )
    }

    /// Puts a launch on a workspace of its own (`claim_workspace`).
    pub fn places_launch_workspace(self) -> bool {
        matches!(
            self,
            Compositor::Hyprland
                | Compositor::Wlroots
                | Compositor::Niri
                | Compositor::Umbriel
                | Compositor::Mango
        )
    }

    /// Starts a device's screen at the scale the console set for it: Mutter and niri. A Windows
    /// host only puts the screen back at the scale it was left at; KWin gives every virtual
    /// output streamed alone one shared scale.
    pub fn applies_device_scale(self) -> bool {
        matches!(self, Compositor::Mutter | Compositor::Niri)
    }

    pub fn label(self) -> &'static str {
        match self {
            Compositor::Kwin => "KWin / KDE Plasma",
            Compositor::Wlroots => "wlroots (Sway / River)",
            Compositor::Mutter => "Mutter / GNOME",
            Compositor::Gamescope => "gamescope",
            Compositor::Hyprland => "Hyprland",
            Compositor::Niri => "niri",
            Compositor::Umbriel => "Umbriel",
            Compositor::Mango => "mango",
            Compositor::Windows => "Windows virtual display",
            #[cfg(target_os = "macos")]
            Compositor::MacOs => "macOS display",
        }
    }

    pub fn as_pref(self) -> punktfunk_core::CompositorPref {
        use punktfunk_core::CompositorPref as P;
        match self {
            Compositor::Kwin => P::Kwin,
            Compositor::Wlroots => P::Wlroots,
            Compositor::Mutter => P::Mutter,
            Compositor::Gamescope => P::Gamescope,
            Compositor::Hyprland => P::Hyprland,
            Compositor::Niri => P::Niri,
            Compositor::Umbriel => P::Umbriel,
            Compositor::Mango => P::Mango,
            Compositor::Windows => P::Windows,
            // No wire byte names macOS: the Welcome echoes `Auto`.
            #[cfg(target_os = "macos")]
            Compositor::MacOs => P::Auto,
        }
    }

    /// `Wlroots` names the exact backend here; `pick_compositor` (host `native`) widens it
    /// to Hyprland too, because clients before the Hyprland byte sent it for both.
    pub fn from_pref(p: punktfunk_core::CompositorPref) -> Option<Compositor> {
        use punktfunk_core::CompositorPref as P;
        Some(match p {
            P::Auto => return None,
            P::Kwin => Compositor::Kwin,
            P::Wlroots => Compositor::Wlroots,
            P::Mutter => Compositor::Mutter,
            P::Gamescope => Compositor::Gamescope,
            P::Hyprland => Compositor::Hyprland,
            P::Niri => Compositor::Niri,
            P::Umbriel => Compositor::Umbriel,
            P::Mango => Compositor::Mango,
            P::Windows => Compositor::Windows,
        })
    }

    /// Every Linux backend, in stable UI/enumeration order.
    pub fn all() -> [Compositor; 8] {
        [
            Compositor::Kwin,
            Compositor::Gamescope,
            Compositor::Mutter,
            Compositor::Wlroots,
            Compositor::Hyprland,
            Compositor::Niri,
            Compositor::Umbriel,
            Compositor::Mango,
        ]
    }
}

/// Whether the backend named `backend` ([`VirtualDisplay::name`]) runs its virtual display at
/// a rate that is not whole hertz, 59.94 Hz say. Any other backend is asked for whole hertz
/// and a session on it is told so, so its modes compare as whole ones.
pub fn runs_fractional_rates(backend: &str) -> bool {
    // These two depend on what is installed: the gamescope build, the display driver.
    #[cfg(target_os = "linux")]
    if backend == "gamescope" {
        return gamescope::gamescope_runs_exact_rates();
    }
    #[cfg(target_os = "windows")]
    if backend == "pf-vdisplay" {
        return manager::runs_exact_rates();
    }
    matches!(
        backend,
        "wlroots" | "hyprland" | "mutter" | "niri" | "umbriel" | "mango" | "kwin"
    )
}

/// Backends usable now: gamescope if its binary exists, plus the live or pinned
/// session's compositor. **Not cheap, not memoized** — re-walks `/proc`, and
/// unexempted probes fork `gamescope --version` or do a Wayland/D-Bus roundtrip.
/// Cache if this is a hot path; do not block the async runtime.
///
/// Live/pinned session wins over each backend's env-reading probe. Those probes
/// miss a host started outside the session; the session is stored only by a connect
/// or [`detect`] ([`apply_session_env`]). Listing a live-but-ungranted KWin and failing at
/// `create` beats "no usable compositor" on a box that is running KDE.
pub fn available() -> Vec<Compositor> {
    #[cfg(target_os = "linux")]
    {
        let live = compositor_for_kind(detect_active_session().kind);
        // Operator pin is what `detect` returns and what the host drives.
        let pinned = pf_host_config::config()
            .compositor
            .as_deref()
            .and_then(compositor_from_pin);
        Compositor::all()
            .into_iter()
            .filter(|&c| {
                // Live or pinned ⇒ usable without the env-reading probe. KWin's probe also
                // checks the `zkde_screencast` grant; listing an ungranted KWin and failing
                // at create beats "no usable compositor" on a running KDE box.
                live == Some(c)
                    || pinned == Some(c)
                    || match c {
                        Compositor::Kwin => kwin::is_available(),
                        Compositor::Gamescope => gamescope::is_available(),
                        Compositor::Mutter => mutter::is_available(),
                        Compositor::Wlroots => wlroots::is_available(),
                        Compositor::Hyprland => hyprland::is_available(),
                        Compositor::Niri => niri::is_available(),
                        Compositor::Umbriel => umbriel::is_available(),
                        Compositor::Mango => mango::is_available(),
                        Compositor::Windows => false,
                    }
            })
            .collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

/// Backend named by an explicit `PUNKTFUNK_COMPOSITOR` pin, aliases included.
/// [`detect`] errors on `None`; [`available`] ignores a typo.
fn compositor_from_pin(v: &str) -> Option<Compositor> {
    Some(match v.trim().to_ascii_lowercase().as_str() {
        "kwin" | "kde" | "plasma" => Compositor::Kwin,
        // `hyprland` is its own backend; `wlroots`/`sway`/`wlr` stay wlroots-proper.
        "hyprland" | "hypr" => Compositor::Hyprland,
        // biri is the niri fork with virtual outputs; one backend serves both.
        "niri" | "biri" => Compositor::Niri,
        "umbriel" => Compositor::Umbriel,
        "mango" | "mangowm" | "mangowc" => Compositor::Mango,
        "wlroots" | "sway" | "wlr" | "river" => Compositor::Wlroots,
        "mutter" | "gnome" => Compositor::Mutter,
        "gamescope" => Compositor::Gamescope,
        _ => return None,
    })
}

/// Serializes this crate's process-env reads against its env writers.
///
/// The host writes no session variable: the live session is stored in
/// [`pf_host_config::session`]. Nothing in this crate calls `set_var`; a writer wraps it
/// in [`with_env_lock`] to stay off the readers that run beside it.
pub static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Run `f` with [`ENV_LOCK`] held. Wrap any session-setup `set_var`/`remove_var`.
pub fn with_env_lock<R>(f: impl FnOnce() -> R) -> R {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

/// Compositor to drive: `PUNKTFUNK_COMPOSITOR` pin, else the live session
/// ([`detect_active_session`]), else a last-resort read of the stored session's
/// `XDG_CURRENT_DESKTOP` ([`pf_host_config::session::current_desktop`]).
///
/// A live session is stored as a connect stores it. A unit started before its desktop
/// inherits no `WAYLAND_DISPLAY`, so the console's reads would otherwise reach no
/// compositor until a client connects. A macOS host is always [`Compositor::MacOs`].
pub fn detect() -> Result<Compositor> {
    #[cfg(target_os = "macos")]
    {
        Ok(Compositor::MacOs)
    }
    // Variants are Linux backends. Off Linux, do not fall through to the XDG
    // sniff: `mgmt/display.rs` puts that error verbatim on `/display/monitors`.
    // The operator pin is gated with it — a Wayland name cannot be honoured here.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        anyhow::bail!(
            "compositor detection is Linux-only; on {} the host enumerates displays through the OS \
             display API instead (`vdisplay::monitors::list_windows`)",
            std::env::consts::OS
        )
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(v) = pf_host_config::config().compositor.as_deref() {
            return compositor_from_pin(v).ok_or_else(|| unknown_pin_error(v));
        }
        let active = detect_active_session();
        if let Some(c) = compositor_for_kind(active.kind) {
            apply_session_env(&active);
            return Ok(c);
        }
        let desktop = pf_host_config::session::current_desktop()
            .unwrap_or_default()
            .to_ascii_uppercase();
        compositor_from_xdg(&desktop)
    }
}

/// The backend [`detect`] picks from the pin or the live session, read without storing the
/// session: for wording an error after the fact.
#[cfg(target_os = "linux")]
pub fn in_use() -> Option<Compositor> {
    match pf_host_config::config().compositor.as_deref() {
        Some(v) => compositor_from_pin(v),
        None => compositor_for_kind(detect_active_session().kind),
    }
}

/// Error for a `PUNKTFUNK_COMPOSITOR` value that names no backend.
///
/// `cinnamon`/`muffin` get their own answer: the bare list invites `mutter`
/// (Muffin is a Mutter fork), which then fails inside `org.gnome.Mutter.ScreenCast`.
/// There is no working desktop value; name the gamescope route instead.
#[cfg(target_os = "linux")]
fn unknown_pin_error(v: &str) -> anyhow::Error {
    const ACCEPTED: &str = "kwin|wlroots|hyprland|mutter|gamescope|niri|umbriel|mango";
    if matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "cinnamon" | "muffin"
    ) {
        return anyhow::anyhow!(
            "PUNKTFUNK_COMPOSITOR='{v}' names no backend — Muffin has no virtual-output API and \
             'mutter' does not substitute for it (Muffin is a Mutter fork that serves none of \
             `RecordVirtual`). Use PUNKTFUNK_COMPOSITOR=gamescope. See \
             https://docs.punktfunk.unom.io/docs/debian#cinnamon-linux-mint-and-lmde"
        );
    }
    anyhow::anyhow!("unknown PUNKTFUNK_COMPOSITOR '{v}' ({ACCEPTED})")
}

/// Last-resort `XDG_CURRENT_DESKTOP` sniff as a pure function of the (uppercased)
/// value so the error branches are testable without mutating process env.
/// Called only by [`detect`] after pin and live-session detection are empty.
#[cfg(target_os = "linux")]
fn compositor_from_xdg(desktop: &str) -> Result<Compositor> {
    // CINNAMON before GNOME is load-bearing: a session advertising both would
    // match GNOME, get Mutter, and fail inside `org.gnome.Mutter.ScreenCast`.
    // The more specific desktop wins.
    if desktop.contains("CINNAMON") {
        anyhow::bail!(
            "Cinnamon (XDG_CURRENT_DESKTOP='{desktop}') has no virtual-output API — its \
             compositor Muffin serves no `RecordVirtual`. Set PUNKTFUNK_COMPOSITOR=gamescope in \
             host.env for a headless gamescope per connect. See \
             https://docs.punktfunk.unom.io/docs/debian#cinnamon-linux-mint-and-lmde"
        )
    } else if desktop.contains("NIRI") {
        // Before GNOME: a niri session may advertise `niri:GNOME`.
        Ok(Compositor::Niri)
    } else if desktop.contains("UMBRIEL") {
        Ok(Compositor::Umbriel)
    } else if desktop.contains("MANGO") {
        Ok(Compositor::Mango)
    } else if desktop.contains("KDE") {
        Ok(Compositor::Kwin)
    } else if desktop.contains("GNOME") {
        Ok(Compositor::Mutter)
    } else if desktop.contains("HYPRLAND") {
        Ok(Compositor::Hyprland)
    } else if desktop.contains("SWAY") || desktop.contains("SCROLL") || desktop.contains("WLROOTS")
    {
        Ok(Compositor::Wlroots)
    } else {
        anyhow::bail!(
            "compositor not detected: no live graphical session for this uid and \
             XDG_CURRENT_DESKTOP='{desktop}'; set PUNKTFUNK_COMPOSITOR"
        )
    }
}

/// Attach-only probes: while held, `create` may only attach to a live output
/// and must not stop, relaunch, or take over a box session. Capture-loss rebuild
/// holds one while active-session detection can still be stale. A counter so
/// overlapping scopes compose.
static REBUILD_PROBES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub struct RebuildProbeScope(());

pub fn rebuild_probe_scope() -> RebuildProbeScope {
    REBUILD_PROBES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    RebuildProbeScope(())
}

impl Drop for RebuildProbeScope {
    fn drop(&mut self) {
        REBUILD_PROBES.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// True while any [`rebuild_probe_scope`] is live. Skip stop/relaunch/takeover-restart.
pub fn rebuild_probe_active() -> bool {
    REBUILD_PROBES.load(std::sync::atomic::Ordering::SeqCst) > 0
}

/// The host-wide monitor to mirror, or `None`: [`screen_target`] of a device with no row.
pub fn capture_monitor() -> Option<String> {
    screen_target(None, false).0.into_monitor()
}

/// What the device with pairing fingerprint `fp` (hex) is set to stream, and whether
/// `PUNKTFUNK_CAPTURE_MONITOR` fixes it.
///
/// **The env pin wins over stored policy**: an appliance pin in `host.env` must not be
/// overridden by a console click (the env is snapshotted at startup, so a UI cannot write
/// it). Unset, the device's row (a pick it set itself only when it `may_choose`), then the
/// host's screen, then its own screen. Read per call, not cached, so a console change takes
/// effect on the next session.
pub fn screen_target(fp: Option<&str>, may_choose: bool) -> (policy::DisplayTarget, bool) {
    if let Some(env) = pf_host_config::config().capture_monitor.as_deref() {
        return (policy::DisplayTarget::Monitor(env.to_string()), true);
    }
    let target = policy::prefs().get().screen_for(fp, may_choose);
    (target.unwrap_or(policy::DisplayTarget::Own), false)
}

/// Heads a live mirror streams now, each with the device (fingerprint hex) it streams to.
/// `None` is a session that named no device.
pub fn streamed_monitors() -> Vec<(String, Option<String>)> {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    {
        mirror::streamed()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    Vec::new()
}

/// Whether a session opened now on `target` streams that monitor instead of a virtual display:
/// a monitor, and on Windows a desktop that can be captured (see [`open_for`]).
pub fn mirrors(target: &policy::DisplayTarget) -> bool {
    let monitor = matches!(target, policy::DisplayTarget::Monitor(_));
    #[cfg(target_os = "windows")]
    {
        monitor && mirror::desktop_capturable()
    }
    #[cfg(not(target_os = "windows"))]
    {
        monitor
    }
}

/// [`mirrors`] for a device with no row of its own: the host-wide screen.
pub fn mirrors_pinned() -> bool {
    mirrors(&screen_target(None, false).0)
}

/// [`open_for`] the host-wide screen: what a device with no row of its own streams.
pub fn open(compositor: Compositor) -> Result<Box<dyn VirtualDisplay>> {
    open_for(compositor, screen_target(None, false).0)
}

/// Open the display `target` names on `compositor`: the mirror backend for a monitor
/// (physical head, no virtual display), else the virtual-display driver. macOS mirrors the
/// main display for an own screen when it has no virtual displays ([`creates_displays`]).
/// `design/per-monitor-portal-capture.md`.
pub fn open_for(
    compositor: Compositor,
    target: policy::DisplayTarget,
) -> Result<Box<dyn VirtualDisplay>> {
    #[cfg(target_os = "linux")]
    if let policy::DisplayTarget::Monitor(connector) = target {
        // No desk (nested/headless, or only our own kept outputs) degrades to a
        // virtual display so a persisted pin cannot refuse to stream. A miss among
        // real heads stays a hard error; an enumeration error stays on the mirror path.
        match monitors::list(compositor) {
            Ok(heads) if monitors::only_managed(&heads) => tracing::warn!(
                pinned = %connector,
                compositor = compositor.id(),
                "the streamed-screen pin names a monitor but this session has no physical heads to \
                 mirror (a nested or headless compositor) — creating a virtual display instead; the \
                 pin applies again as soon as a session with real heads runs"
            ),
            _ => return Ok(Box::new(mirror::MirrorDisplay::new(compositor, connector)?)),
        }
    }
    #[cfg(target_os = "linux")]
    {
        backend(compositor)
    }
    #[cfg(target_os = "windows")]
    if let policy::DisplayTarget::Monitor(connector) = target {
        if mirror::desktop_capturable() {
            return Ok(Box::new(mirror::MirrorDisplay::new(compositor, connector)?));
        }
        tracing::warn!(
            pinned = %connector,
            "the streamed-screen pin names a monitor but the host is locked or signed out, and \
             that screen cannot be captured — creating a virtual display instead; the pin applies \
             again at the next session"
        );
    }
    #[cfg(target_os = "windows")]
    {
        // The IddCx driver, whatever `compositor` says.
        let _ = compositor;
        // `ensure_available` waits out a D0 re-register (wake-from-sleep) and
        // reloads a hostless-zombie adapter (devnode present, interface gone).
        // `.context` appends to its reason; replacing it with "not installed" would hide a
        // driver that is still coming back from resume.
        use anyhow::Context as _;
        driver::ensure_available().context(
            "pf-vdisplay driver interface not available — the pf-vdisplay IddCx driver is not \
             installed, not loaded, or did not finish coming back up (the host installer bundles \
             it; reinstall or check the driver state)",
        )?;
        Ok(Box::new(driver::PfVdisplayDisplay::new()?))
    }
    // Only `MacOs` makes a display: any other name here is a test's stand-in.
    #[cfg(target_os = "macos")]
    match target.into_monitor() {
        None if compositor == Compositor::MacOs && creates_displays() => {
            Ok(Box::<macos::OwnScreen>::default())
        }
        connector => {
            let connector = connector.unwrap_or_else(macos::main_display);
            Ok(Box::new(mirror::MirrorDisplay::new(compositor, connector)?))
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = (compositor, target);
        anyhow::bail!("virtual displays require Linux or Windows")
    }
}

/// The virtual-display backend of `compositor` itself, pin or no pin.
#[cfg(target_os = "linux")]
fn backend(compositor: Compositor) -> Result<Box<dyn VirtualDisplay>> {
    match compositor {
        Compositor::Kwin => Ok(Box::new(kwin::KwinDisplay::new()?)),
        Compositor::Gamescope => Ok(Box::new(gamescope::GamescopeDisplay::new()?)),
        Compositor::Mutter => Ok(Box::new(mutter::MutterDisplay::new()?)),
        Compositor::Wlroots => Ok(Box::new(wlroots::WlrootsDisplay::new()?)),
        Compositor::Hyprland => Ok(Box::new(hyprland::HyprlandDisplay::new()?)),
        Compositor::Niri => Ok(Box::new(niri::NiriDisplay::new()?)),
        Compositor::Umbriel => Ok(Box::<umbriel::UmbrielDisplay>::default()),
        Compositor::Mango => Ok(Box::<mango::MangoDisplay>::default()),
        Compositor::Windows => {
            anyhow::bail!("the Windows virtual display needs a Windows host")
        }
    }
}

/// [`backend`] by its [`Compositor::id`], for a journal entry that names one. `None` for a name
/// this host has no backend for, or one that does not open now.
#[cfg(target_os = "linux")]
pub(crate) fn backend_by_id(id: &str) -> Option<Box<dyn VirtualDisplay>> {
    #[cfg(test)]
    if let Some(fake) = crate::fake::served(id) {
        return Some(fake);
    }
    let compositor = Compositor::all().into_iter().find(|c| c.id() == id)?;
    match backend(compositor) {
        Ok(b) => Some(b),
        Err(e) => {
            tracing::debug!(id, error = %format!("{e:#}"), "backend not opened for an undo");
            None
        }
    }
}

/// Mirror backend for an explicit head, bypassing [`open`]'s
/// `PUNKTFUNK_CAPTURE_MONITOR` pin. `pf_host_config` snapshots env at
/// startup, so a tool cannot set the pin for itself.
#[cfg(target_os = "linux")]
pub fn open_mirror(compositor: Compositor, connector: &str) -> Result<Box<dyn VirtualDisplay>> {
    Ok(Box::new(mirror::MirrorDisplay::new(
        compositor,
        connector.to_string(),
    )?))
}

/// Is `compositor` up and able to create a virtual output right now?
/// KWin checks the privileged `zkde_screencast` global; Hyprland, niri and Umbriel check that
/// their IPC answers. Gamescope, Mutter, wlroots and macOS have no pre-flight;
/// `Ok(())` means try `create`.
pub fn probe(compositor: Compositor) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        match compositor {
            Compositor::Kwin => kwin::probe(),
            // `hyprctl` must reach the compositor, plus the permission-system warning.
            Compositor::Hyprland => hyprland::probe(),
            // The IPC socket must answer, and the answer says whether this niri has virtual outputs.
            Compositor::Niri => niri::probe(),
            // The IPC socket must answer, from an Umbriel new enough to create outputs.
            Compositor::Umbriel => umbriel::probe(),
            // The IPC socket must answer.
            Compositor::Mango => mango::probe(),
            // Spawn / D-Bus / output-on-demand: nothing to pre-check beyond "Linux".
            Compositor::Gamescope | Compositor::Mutter | Compositor::Wlroots => Ok(()),
            Compositor::Windows => {
                anyhow::bail!("the Windows virtual display needs a Windows host")
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = compositor;
        driver::probe()
    }
    #[cfg(target_os = "macos")]
    {
        let _ = compositor;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = compositor;
        anyhow::bail!("virtual displays require Linux or Windows")
    }
}

/// The Windows virtual-display driver, as data for a diagnostics row. Off Windows it is
/// always `Inapplicable`. Bounded: a driver that never answers reports `Wedged`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriverHealth {
    Inapplicable,
    /// The control device opened and completed the version handshake.
    Ok {
        protocol: u32,
    },
    /// Installed, its control interface not up yet: still starting, or a crashed host
    /// process the next connect reloads.
    Installed,
    /// No adapter with the driver bound: not installed.
    Absent,
    /// The interface opens but the driver's host process never answers.
    Wedged,
    /// Installed, but speaks a protocol this host does not.
    Outdated {
        driver: u32,
        host: u32,
    },
    /// Present and not openable — mid-arrival, a problem code, or an IOCTL error.
    NotReady {
        detail: String,
    },
}

/// Read-only probe for a diagnostics UI; never reloads the adapter.
#[cfg(target_os = "windows")]
pub fn driver_health() -> DriverHealth {
    driver::health()
}

#[cfg(not(target_os = "windows"))]
pub fn driver_health() -> DriverHealth {
    DriverHealth::Inapplicable
}

// Management policy (keep-alive / topology / conflict / identity / layout).
// Platform-neutral — mgmt API and both host paths read it — so no cfg gate.
// `design/display-management.md`.
#[path = "vdisplay/policy.rs"]
pub mod policy;

// Physical heads the compositor already has — not ours. Platform-neutral
// facade; per-backend reads live beside each dialect.
// `design/per-monitor-portal-capture.md`.
#[path = "vdisplay/monitors.rs"]
pub mod monitors;

/// Windows kept the console display off, so a new virtual monitor would get no swap-chain.
#[derive(Debug)]
pub struct DisplayAsleep;

impl std::fmt::Display for DisplayAsleep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("wake the console display: Windows kept it off")
    }
}

impl std::error::Error for DisplayAsleep {}

impl DisplayAsleep {
    /// The sentence the client shows.
    pub fn user_message(&self) -> String {
        "The host's screen is asleep and couldn't be woken. Wake it, then connect again.".into()
    }
}

// Stream a head the compositor already has. `VirtualDisplay` so session
// machinery is unchanged; `DisplayOwnership::External` so lifecycle policy
// is not applied to someone else's monitor.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
#[path = "vdisplay/mirror.rs"]
mod mirror;

// The displays a macOS host lists, mirrors and makes.
#[cfg(target_os = "macos")]
#[path = "vdisplay/macos.rs"]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{creates_displays, display_hdr, hdr_displays, place_further};

// The private CoreGraphics classes behind a macOS virtual display, and nothing else.
#[cfg(target_os = "macos")]
#[path = "vdisplay/macos_virtual.rs"]
mod macos_virtual;

// Pure lifecycle state machine (refcount + linger + pin). Registry executes the transitions.
#[path = "vdisplay/lifecycle.rs"]
pub(crate) mod lifecycle;

// What a suspend did to the keep-alive windows. Read by the lifecycle owners' linger ticks.
#[path = "vdisplay/suspend.rs"]
pub(crate) mod suspend;
pub use suspend::{slept, slept_since};

// Snapshot/release facade over per-OS lifecycle owners for /display/state and /display/release.
#[path = "vdisplay/registry.rs"]
pub mod registry;

// Arrangement engine (auto-row / manual → positions). Registry readout and KWin apply consume it.
#[path = "vdisplay/layout.rs"]
pub(crate) mod layout;
pub use layout::desktop_extent;

// A client's screens on the desktop as its monitors sit. The Windows manager, the Linux
// registry and the macOS backend place a session's further screens with it.
#[cfg_attr(target_os = "macos", allow(dead_code))]
#[path = "vdisplay/client_screens.rs"]
pub mod client_screens;

// One arrangement pass over a Linux desktop's group of displays.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[path = "vdisplay/arrangement.rs"]
pub(crate) mod arrangement;

// The scale that fits a client's screen. The Linux and macOS backends call it; its tests run
// anywhere.
#[cfg(any(target_os = "linux", target_os = "macos", test))]
#[path = "vdisplay/panel_scale.rs"]
pub(crate) mod panel_scale;

/// Concrete topology (never [`policy::Topology::Auto`]). `Auto` is **extend**
/// under a `PUNKTFUNK_COMPOSITOR` pin (host is not the sole desktop), else
/// **exclusive** (promote the virtual output to sole).
pub fn resolve_topology(t: policy::Topology) -> policy::Topology {
    match t {
        policy::Topology::Auto => {
            if pf_host_config::config().compositor.is_some() {
                policy::Topology::Extend
            } else {
                policy::Topology::Exclusive
            }
        }
        concrete => concrete,
    }
}

/// Topology applied at create when the session carries none ([`create_topology`]), for the
/// client this display is being created for, and the one every readout names.
///
/// Precedence: configured console policy — that client's overlay over the host's
/// (`design/web-console-overhaul.md` §6.1), without a topology the device set itself — else
/// `unconfigured_topology`, the platform's own rule. Always concrete.
///
/// `None` for a client is the host policy, which is also what an unidentified session
/// (shared identity, GameStream) gets.
pub fn effective_topology(client: Option<[u8; 32]>) -> policy::Topology {
    match policy::prefs().configured() {
        Some(p) => resolve_topology(p.effective_for(policy::fp_hex(client).as_deref()).topology),
        None => unconfigured_topology(),
    }
}

/// The topology a session of the device `fp` (hex) wants
/// ([`policy::DisplayPolicy::topology_for`]), `auto` resolved. `None` on an unconfigured host or a contract seat, whose backends keep
/// [`effective_topology`].
pub fn wanted_topology(fp: Option<&str>, may_choose: bool) -> Option<policy::Topology> {
    let p = policy::prefs().configured()?;
    Some(resolve_topology(p.topology_for(fp, may_choose)))
}

/// The topology a backend's `create` applies: the one its session carries
/// ([`VirtualDisplay::set_topology`]), else [`effective_topology`] for `client`.
pub(crate) fn create_topology(
    carried: Option<policy::Topology>,
    client: Option<[u8; 32]>,
) -> policy::Topology {
    carried.unwrap_or_else(|| effective_topology(client))
}

/// The device (fingerprint hex) a display with identity slot `slot` belongs to, a further
/// screen's answered by its device. `None` for a shared or anonymous slot.
pub fn slot_device(slot: Option<u32>) -> Option<String> {
    identity::slot_device(slot)
}

/// The devices (fingerprint hex) holding a live or kept screen on this host or mirroring one
/// of its monitors, for [`policy::first_session_rule`]. A further screen counts as a screen of
/// its device. `None` stands for a screen whose device is not known: a shared identity slot, or
/// a session that named no device.
pub fn screen_holders() -> Vec<Option<String>> {
    registry::snapshot()
        .displays
        .into_iter()
        .map(|d| identity::slot_device(d.identity_slot))
        .chain(streamed_monitors().into_iter().map(|(_, device)| device))
        .collect()
}

/// The devices (fingerprint hex) whose screen here, live or kept, sits in a group that keeps the
/// host's monitors off: one of its members was made `exclusive`. A further screen counts as its
/// device's; `None` is a device not known. Linux reads the pool, Windows the group its first
/// monitor isolated.
pub fn monitors_off_by() -> Vec<Option<String>> {
    #[cfg(target_os = "linux")]
    {
        let slots = registry::dark_slots().into_iter();
        slots.map(identity::slot_device).collect()
    }
    #[cfg(target_os = "windows")]
    {
        let devices = manager::dark_devices().into_iter();
        devices
            .map(|d| identity::device_of(policy::fp_hex(d)))
            .collect()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    Vec::new()
}

// The Windows manager applies its own unconfigured rule (`PUNKTFUNK_NO_ISOLATE`).
#[cfg(target_os = "windows")]
use manager::unconfigured_topology;

/// Legacy `PUNKTFUNK_{KWIN,MUTTER}_VIRTUAL_PRIMARY` (`1`→exclusive, `0`→extend), else
/// [`resolve_topology`] of `Auto`.
#[cfg(not(target_os = "windows"))]
fn unconfigured_topology() -> policy::Topology {
    let legacy = with_env_lock(|| {
        [
            "PUNKTFUNK_KWIN_VIRTUAL_PRIMARY",
            "PUNKTFUNK_MUTTER_VIRTUAL_PRIMARY",
        ]
        .iter()
        .find_map(|k| std::env::var(k).ok())
    });
    match legacy.as_deref().map(str::trim) {
        Some("1" | "true" | "yes" | "on") => policy::Topology::Exclusive,
        Some("0" | "false" | "no" | "off") => policy::Topology::Extend,
        _ => resolve_topology(policy::Topology::Auto),
    }
}

// Per-compositor backends under `vdisplay/linux/` and `vdisplay/windows/`.
// `#[path]` keeps the `crate::*` module names flat.
#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/gamescope.rs"]
mod gamescope;

/// The SteamOS takeover's restart verdict. Unconditional so its table runs without systemd.
#[path = "vdisplay/linux/gamescope/launch.rs"]
mod gamescope_launch;

/// Hidden `gamescope-splash` subcommand: X11 client backgrounded beside the
/// nested app so the compositor composites (and PipeWire delivers) before
/// Steam paints. Blocks for the session; gamescope's reaper tears it down.
/// `vdisplay/linux/gamescope/splash.rs`.
#[cfg(target_os = "linux")]
pub fn gamescope_splash_client() -> anyhow::Result<()> {
    gamescope::splash_run()
}

/// Can a gamescope session on this host stream 10-bit BT.2020 PQ?
///
/// Settled **before spawn** — punktfunk/1 Welcome fixes bit depth and cannot
/// take it back. Both terms must hold: the resolved binary offers 10-bit PQ
/// capture (`--version` banner, kept once it answers), and this host **spawns**
/// gamescope rather than attaching (`PUNKTFUNK_GAMESCOPE_NODE` inherits
/// someone else's flags). A host-managed `gamescope-session-plus` / SteamOS
/// session counts as a spawn: we own `GAMESCOPE_BIN`.
///
/// `route` is the session's own; `None` re-runs the ladder without a launch.
pub fn gamescope_hdr_available(route: Option<&GamescopeRoute>) -> bool {
    gamescope_ours_and(
        route,
        #[cfg(target_os = "linux")]
        gamescope::gamescope_hdr_capable,
    )
}

/// Will gamescope paint the pointer into its PipeWire node (no XFixes blend)?
///
/// The blend forces encode onto the compute colour-conversion arm — the
/// zero-copy RGB-direct front end has no blend stage. Settled before
/// `SessionPlan::cursor_blend` opens the encoder. Same two terms as
/// [`gamescope_hdr_available`]: patched binary, and this host spawns it.
pub fn gamescope_composites_cursor(route: Option<&GamescopeRoute>) -> bool {
    gamescope_ours_and(
        route,
        #[cfg(target_os = "linux")]
        gamescope::gamescope_can_composite_cursor,
    )
}

/// May the capture offer tiled dmabuf modifiers to this gamescope? Same two terms as
/// [`gamescope_hdr_available`]; `false` keeps the LINEAR-only offer every gamescope links.
pub fn gamescope_tiled_capture(route: Option<&GamescopeRoute>) -> bool {
    gamescope_ours_and(
        route,
        #[cfg(target_os = "linux")]
        gamescope::gamescope_offers_tiled_capture,
    )
}

/// May the capture offer tiled modifiers on this gamescope's NV12/P010? Same two terms as
/// [`gamescope_hdr_available`]; `false` keeps the planar offer LINEAR.
pub fn gamescope_tiled_planar_capture(route: Option<&GamescopeRoute>) -> bool {
    gamescope_ours_and(
        route,
        #[cfg(target_os = "linux")]
        gamescope::gamescope_offers_tiled_planar_capture,
    )
}

/// May an NVENC capture take this gamescope's NV12/P010? Same two terms as
/// [`gamescope_hdr_available`]; `false` keeps packed RGB, which costs NVIDIA less than a
/// planar capture composited through system RAM.
pub fn gamescope_planar_capture(route: Option<&GamescopeRoute>) -> bool {
    gamescope_ours_and(
        route,
        #[cfg(target_os = "linux")]
        gamescope::gamescope_planar_capture_in_vram,
    )
}

/// May a 10-bit SDR session take this gamescope's own 10-bit SDR (P010 or packed RGB under
/// BT.709)? Same two terms as [`gamescope_hdr_available`]; `false` captures 8-bit and widens.
pub fn gamescope_sdr10_capture(route: Option<&GamescopeRoute>) -> bool {
    gamescope_ours_and(
        route,
        #[cfg(target_os = "linux")]
        gamescope::gamescope_captures_sdr10,
    )
}

/// Shared half of the HDR/cursor answers: this host must **spawn** the
/// session (an attach inherits someone else's flags), then `probe` the binary.
///
/// Ask the resolved **route**, never `PUNKTFUNK_GAMESCOPE_NODE` — that key is
/// an operator override, not the published decision. [`GamescopeRoute::Attach`]
/// and the monitor-pin mirror would otherwise answer "ours".
///
/// Pass the session's own `route`. A caller without one gets the ladder re-run
/// with `dedicated_launch = false`, which calls a dedicated spawn an attach as
/// soon as any other gamescope runs on the box. `create_managed_session` can
/// still degrade `Managed` to Attach after this answer is due; under-promising
/// there plus `gamescope::cursor_args` (binary probe, ungated) can double-draw
/// the pointer, which is the cheaper failure.
fn gamescope_ours_and(
    route: Option<&GamescopeRoute>,
    #[cfg(target_os = "linux")] probe: fn() -> bool,
) -> bool {
    #[cfg(target_os = "linux")]
    {
        // `probe` first: memoized `--version`. Route resolution walks `/proc`;
        // a stock gamescope is already `false` and skips the walk.
        if !probe() {
            return false;
        }
        let blind;
        let route = match route {
            Some(r) => Some(r),
            None => {
                blind = resolve_gamescope_route(Compositor::Gamescope, false);
                blind.as_ref()
            }
        };
        let foreign = session_is_a_foreign_gamescope(capture_monitor().is_some(), route);
        if foreign {
            tracing::info!(
                ?route,
                "gamescope capability withheld: this session uses a gamescope this host did not start"
            );
        }
        !foreign
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = route;
        false
    }
}

/// Is the gamescope this session will use one somebody else started?
///
/// Foreign if `mirror_pinned` ([`open`] attaches to the running session's
/// node without the sub-mode ladder) or [`GamescopeRoute::Attach`].
/// [`GamescopeRoute::Managed`] is not: takeover starts through our
/// `GAMESCOPE_BIN`, so the flags are ours.
///
/// `mirror_pinned` is the pin, not whether mirror actually took — [`open`]
/// degrades a pin with no heads to a bare spawn, and that session is still
/// called foreign here. Fail-closed: do not enumerate heads from a
/// capability query that must answer before anything exists to ask.
fn session_is_a_foreign_gamescope(mirror_pinned: bool, route: Option<&GamescopeRoute>) -> bool {
    mirror_pinned || matches!(route, Some(GamescopeRoute::Attach { .. }))
}

// Per-client stable display-id map (EDID serial / KWin output name / Mutter ScaleMap).
// `allow(dead_code)` covers helpers no current backend reaches; re-test without
// it on Linux, where dead_code is enforced.
#[allow(dead_code)]
#[path = "vdisplay/identity.rs"]
pub(crate) mod identity;

// Mode-conflict admission (separate/join/steal/reject) plus the live-session registry.
#[path = "vdisplay/admission.rs"]
pub mod admission;

/// In-place edit of the user's xdg-desktop-portal config (wlr-family needs
/// one key in a file the user owns). Unconditional so merge tests run on
/// every platform's CI, not only where the Linux callers compile.
#[path = "vdisplay/linux/portal_config.rs"]
mod portal_config;

/// ScreenCast cursor mode to request, negotiated against `AvailableCursorModes`.
/// Unconditional: [`PortalCursorMode`] is public on every platform.
#[path = "vdisplay/linux/portal_cursor.rs"]
mod portal_cursor;

/// Line fed to xdph's custom picker to select an output headlessly.
/// Unconditional: wire format has no schema and no error report; parser
/// tests are the only place a malformed line is visible.
#[path = "vdisplay/linux/portal_picker.rs"]
mod portal_picker;

/// One ScreenCast of a named output through a portal that reads a picker file
/// (Hyprland's xdph, wlroots' xdpw).
#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/portal_cast.rs"]
mod portal_cast;

#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/hyprland.rs"]
mod hyprland;

#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/niri/mod.rs"]
mod niri;
#[cfg(target_os = "linux")]
pub use niri::NoVirtualOutputs;

#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/umbriel/mod.rs"]
mod umbriel;
#[cfg(target_os = "linux")]
pub use umbriel::UmbrielIpcMismatch;

#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/mango/mod.rs"]
mod mango;

/// One head at a time over `zwlr_output_manager_v1`: Umbriel and mango.
#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/output_mgmt.rs"]
mod output_mgmt;

/// Bounded dispatch loop shared by the in-process Wayland protocol clients.
#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/wl_pump.rs"]
mod wl_pump;

/// A plain wlr-screencopy copy that makes the compositor render one output once.
#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/render_request.rs"]
mod render_request;
#[cfg(target_os = "linux")]
pub use render_request::{renders_on_request, request_render};

#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/kwin/mod.rs"]
mod kwin;

// KWin's window list over `org_kde_plasma_window_management`, for the launch window stage.
#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/kwin_windows.rs"]
mod kwin_windows;

// GNOME's window list from punktfunk's shell extension, for the launch window stage.
#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/gnome_windows.rs"]
mod gnome_windows;

// DPMS of the box's own panels: gamescope honors `Topology::Exclusive` with
// no desktop output. GNOME cannot (Mutter has no client DPMS). Outputs cannot
// be disabled (KWin refuses zero enabled); DPMS-off is the translation.
// Refcounted; `gamescope` consumes it, best-effort. `mirror` wakes its head here.
#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/panel_dpms.rs"]
mod panel_dpms;

// Wakes, at local input, the heads this host put back to sleep on a desk that would not.
#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/wake_watch.rs"]
mod wake_watch;

// Direct DRM CRTC-off when there is no desktop to ask (Game Mode). Reached
// from `panel_dpms`'s non-KDE arm, which owns the refcount and the hold.
#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/drm_dpms.rs"]
mod drm_dpms;

#[cfg(target_os = "windows")]
#[path = "vdisplay/windows/manager.rs"]
pub mod manager;

// The Windows isolate ladder is pure, so its table runs in every host's tests. The manager
// mounts it on Windows.
#[cfg(all(test, not(target_os = "windows")))]
#[path = "vdisplay/windows/manager/ladder.rs"]
mod ladder;

// The ghost reap's rules too; the driver module mounts it on Windows.
#[cfg(all(test, not(target_os = "windows")))]
#[path = "vdisplay/windows/reap.rs"]
mod reap;

// DDC/CI panel power: Windows manager blanks/wakes the box's real panels around a session.
#[cfg(target_os = "windows")]
#[path = "vdisplay/ddc.rs"]
mod ddc;

#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/mutter.rs"]
mod mutter;

#[cfg(target_os = "windows")]
#[path = "vdisplay/windows/pf_vdisplay.rs"]
pub mod driver;

#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/wlroots.rs"]
mod wlroots;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn xdg_sniff_maps_known_desktops() {
        assert_eq!(compositor_from_xdg("KDE").unwrap(), Compositor::Kwin);
        assert_eq!(compositor_from_xdg("GNOME").unwrap(), Compositor::Mutter);
        assert_eq!(
            compositor_from_xdg("UBUNTU:GNOME").unwrap(),
            Compositor::Mutter
        );
        assert_eq!(
            compositor_from_xdg("HYPRLAND").unwrap(),
            Compositor::Hyprland
        );
        assert_eq!(compositor_from_xdg("SWAY").unwrap(), Compositor::Wlroots);
        assert_eq!(compositor_from_xdg("SCROLL").unwrap(), Compositor::Wlroots);
        assert_eq!(compositor_from_xdg("NIRI").unwrap(), Compositor::Niri);
        assert_eq!(compositor_from_xdg("NIRI:GNOME").unwrap(), Compositor::Niri);
        assert_eq!(compositor_from_xdg("UMBRIEL").unwrap(), Compositor::Umbriel);
        assert_eq!(compositor_from_xdg("MANGO").unwrap(), Compositor::Mango);
    }

    /// The operator pin and the wire byte both name Umbriel.
    #[test]
    fn umbriel_is_named_by_its_pin_and_its_byte() {
        assert_eq!(compositor_from_pin(" Umbriel "), Some(Compositor::Umbriel));
        let byte = punktfunk_core::CompositorPref::from_u8(8);
        assert_eq!(Compositor::from_pref(byte), Some(Compositor::Umbriel));
        assert_eq!(Compositor::Umbriel.id(), "umbriel");
        assert!(Compositor::all().contains(&Compositor::Umbriel));
    }

    /// mango: its pin under each project name, the wire byte, and the desk integration it
    /// implements.
    #[test]
    fn mango_is_named_by_its_pin_and_its_byte() {
        for pin in ["mango", " MangoWM ", "mangowc"] {
            assert_eq!(compositor_from_pin(pin), Some(Compositor::Mango), "{pin}");
        }
        let byte = punktfunk_core::CompositorPref::from_u8(9);
        assert_eq!(Compositor::from_pref(byte), Some(Compositor::Mango));
        assert_eq!(Compositor::Mango.id(), "mango");
        assert!(Compositor::all().contains(&Compositor::Mango));
        assert!(Compositor::Mango.honours_keep_monitors());
        assert!(Compositor::Mango.places_launch_workspace());
        assert!(runs_fractional_rates("mango"));
    }

    /// Muffin has no virtual-output API: there is no `PUNKTFUNK_COMPOSITOR`
    /// that makes Cinnamon host a virtual display. The error must name gamescope.
    #[cfg(target_os = "linux")]
    #[test]
    fn cinnamon_is_told_to_use_gamescope_not_to_pick_a_backend() {
        // Mint/LMDE set `X-Cinnamon`; the GNOME-compatibility token must not win.
        for v in ["X-CINNAMON", "CINNAMON", "X-CINNAMON:GNOME-FLASHBACK"] {
            let err = compositor_from_xdg(v)
                .expect_err("Cinnamon cannot host a virtual display")
                .to_string();
            assert!(err.contains("gamescope"), "no gamescope route named: {err}");
            assert!(err.contains("Muffin"), "does not say why: {err}");
        }
    }

    /// An explicit `cinnamon`/`muffin` pin must not list `mutter` (Muffin is a
    /// Mutter fork). A typo still gets the ordinary accepted-values list.
    #[cfg(target_os = "linux")]
    #[test]
    fn pinning_cinnamon_explains_instead_of_listing_backends() {
        for v in ["cinnamon", "Cinnamon", "muffin", " MUFFIN "] {
            let err = unknown_pin_error(v).to_string();
            assert!(err.contains("gamescope"), "no working route named: {err}");
            assert!(
                err.contains("Muffin"),
                "does not explain why it cannot work: {err}"
            );
        }
        let typo = unknown_pin_error("kwim").to_string();
        assert!(
            typo.contains("kwin|wlroots|hyprland|mutter|gamescope|niri|umbriel|mango"),
            "{typo}"
        );
        assert!(!typo.contains("Muffin"), "{typo}");
    }

    /// Unknown desktop keeps the generic advice; the Cinnamon arm must not swallow it.
    #[cfg(target_os = "linux")]
    #[test]
    fn unknown_desktop_keeps_the_generic_error() {
        let err = compositor_from_xdg("XFCE").unwrap_err().to_string();
        assert!(err.contains("PUNKTFUNK_COMPOSITOR"), "{err}");
        assert!(!err.contains("Muffin"), "{err}");
    }

    #[test]
    fn active_kind_maps_to_its_backend() {
        assert_eq!(
            compositor_for_kind(ActiveKind::Gaming),
            Some(Compositor::Gamescope)
        );
        assert_eq!(
            compositor_for_kind(ActiveKind::DesktopKde),
            Some(Compositor::Kwin)
        );
        assert_eq!(
            compositor_for_kind(ActiveKind::DesktopGnome),
            Some(Compositor::Mutter)
        );
        assert_eq!(
            compositor_for_kind(ActiveKind::DesktopWlroots),
            Some(Compositor::Wlroots)
        );
        assert_eq!(
            compositor_for_kind(ActiveKind::DesktopHyprland),
            Some(Compositor::Hyprland)
        );
        assert_eq!(
            compositor_for_kind(ActiveKind::DesktopNiri),
            Some(Compositor::Niri)
        );
        assert_eq!(
            compositor_for_kind(ActiveKind::DesktopUmbriel),
            Some(Compositor::Umbriel)
        );
        assert_eq!(
            compositor_for_kind(ActiveKind::DesktopMango),
            Some(Compositor::Mango)
        );
        // No live session → no backend; the caller maps this to handshake error / fallback.
        assert_eq!(compositor_for_kind(ActiveKind::None), None);
    }

    /// The console greys out a setting no backend here can honour; niri honours these three.
    #[test]
    fn niri_claims_the_desktop_integration_it_implements() {
        let niri = Compositor::Niri;
        assert!(niri.honours_keep_monitors());
        assert!(niri.places_launch_workspace());
        assert!(niri.applies_device_scale());
    }

    /// Umbriel honours the same two; it has no runtime scale action.
    #[test]
    fn umbriel_claims_the_desktop_integration_it_implements() {
        let umbriel = Compositor::Umbriel;
        assert!(umbriel.honours_keep_monitors());
        assert!(umbriel.places_launch_workspace());
        assert!(!umbriel.applies_device_scale());
    }

    /// Spawn-vs-attach for [`gamescope_hdr_available`] /
    /// [`gamescope_composites_cursor`]. Both answers are irrevocable once
    /// punktfunk/1 Welcome has gone out; an over-promise is not recoverable.
    #[test]
    fn only_a_session_we_start_can_promise_gamescope_capabilities() {
        // Attach is somebody else's session, whatever rung reached it.
        assert!(session_is_a_foreign_gamescope(
            false,
            Some(&GamescopeRoute::Attach {
                node: "auto".into()
            })
        ));
        assert!(session_is_a_foreign_gamescope(
            false,
            Some(&GamescopeRoute::Attach { node: "42".into() })
        ));
        // Spawn and Managed start through our GAMESCOPE_BIN; flags are ours.
        assert!(!session_is_a_foreign_gamescope(
            false,
            Some(&GamescopeRoute::Spawn)
        ));
        assert!(!session_is_a_foreign_gamescope(
            false,
            Some(&GamescopeRoute::Managed {
                client: "steam".into()
            })
        ));
        // No route = not a gamescope session; the binary probe alone decides.
        assert!(!session_is_a_foreign_gamescope(false, None));
        // Monitor pin bypasses the ladder (mirror attaches to the running node).
        assert!(session_is_a_foreign_gamescope(true, None));
        assert!(session_is_a_foreign_gamescope(
            true,
            Some(&GamescopeRoute::Spawn)
        ));
    }

    #[test]
    fn detect_active_session_is_side_effect_free_and_terminates() {
        // /proc + runtime-dir probe: must not panic; CI has no session → ActiveKind::None.
        let a = detect_active_session();
        // Runtime-dir anchor is XDG; Windows has no equivalent.
        #[cfg(target_os = "linux")]
        assert!(!a.env.xdg_runtime_dir.is_empty());
        // Wayland sockets are resolved only for Wayland-protocol desktops.
        if matches!(
            a.kind,
            ActiveKind::Gaming | ActiveKind::DesktopGnome | ActiveKind::None
        ) {
            assert!(a.env.wayland_display.is_none());
        }
    }

    /// A create applies the topology its session carries over the one stored for its device;
    /// the session wants the device's own only while it may choose. Unconfigured, it carries none.
    #[test]
    fn a_create_takes_the_carried_topology_over_the_store() {
        let name = "a_create_takes_the_carried_topology_over_the_store";
        crate::fake::in_child(module_path!(), name, &[], || {
            use policy::{ClientOverlay, DisplayPolicy, DisplayTarget, Preset, Topology};
            let fp = [9; 32];
            let hex = policy::fp_hex(Some(fp)).unwrap();
            assert_eq!(wanted_topology(Some(&hex), true), None, "unconfigured");
            let mut row = ClientOverlay::default();
            row.set_device_pick(Some(DisplayTarget::Own), Some(Topology::Extend));
            let mut p = DisplayPolicy {
                preset: Preset::Custom,
                topology: Topology::Exclusive,
                ..DisplayPolicy::default()
            };
            p.clients.insert(hex.clone(), row);
            policy::prefs().set(p).unwrap();

            assert_eq!(wanted_topology(Some(&hex), true), Some(Topology::Extend));
            assert_eq!(
                wanted_topology(Some(&hex), false),
                Some(Topology::Exclusive)
            );
            assert_eq!(create_topology(None, Some(fp)), Topology::Exclusive);
            let carried = Some(Topology::Extend);
            assert_eq!(create_topology(carried, Some(fp)), Topology::Extend);
            assert!(backend::exclusive_wanted("test", None, Some(fp)));
            assert!(!backend::exclusive_wanted("test", carried, Some(fp)));
        });
    }

    /// Only the backends that can make the streamed screen the main one offer `primary`.
    #[test]
    fn primary_is_real_where_the_desktop_has_a_main_screen() {
        let with: Vec<_> = Compositor::all()
            .iter()
            .copied()
            .chain([Compositor::Windows])
            .filter(|c| c.has_primary())
            .collect();
        assert_eq!(
            with,
            [Compositor::Kwin, Compositor::Mutter, Compositor::Windows]
        );
    }

    /// What each compositor that exists on a Linux build answers, one row each. A row holds
    /// today's answer; a comment names the rule where a row differs from its neighbours.
    #[cfg(target_os = "linux")]
    #[test]
    fn every_compositor_answers_as_it_does_today() {
        use Compositor::*;

        enum Rates {
            Fixed(bool),
            /// Asked of the installed gamescope build or display driver, under this backend name.
            Probed(&'static str),
        }
        struct Row {
            compositor: Compositor,
            needs_live_session: bool,
            honours_keep_monitors: bool,
            fractional_rates: Rates,
            has_primary: bool,
            places_launch_workspace: bool,
            applies_device_scale: bool,
            label: &'static str,
            id: &'static str,
            /// Index in `Compositor::all()`, `None` where the list leaves it out.
            position: Option<usize>,
            input_backend: &'static str,
            names_ours_conclusively: bool,
            /// The session kind a live instance shows as, and whether that is a desktop kind.
            session: Option<(ActiveKind, bool)>,
            restarts_portal: bool,
            shares_capture: bool,
            nested_on_spawn: bool,
        }

        let rows = [
            Row {
                compositor: Kwin,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                has_primary: true,
                places_launch_workspace: false,
                // wanted: KWin gives every virtual output streamed alone one shared scale
                applies_device_scale: false,
                label: "KWin / KDE Plasma",
                id: "kwin",
                position: Some(0),
                input_backend: "kwin",
                names_ours_conclusively: true,
                session: Some((ActiveKind::DesktopKde, true)),
                restarts_portal: true,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Gamescope,
                // wanted: the one compositor the host starts from nothing
                needs_live_session: false,
                // wanted: its darken is a panel hold, not the list
                honours_keep_monitors: false,
                fractional_rates: Rates::Probed("gamescope"),
                has_primary: false,
                places_launch_workspace: false,
                applies_device_scale: false,
                label: "gamescope",
                id: "gamescope",
                // the order the /compositors list shows
                position: Some(1),
                input_backend: "gamescope",
                // wanted: it reports only the real DRM head, so a name proves nothing
                names_ours_conclusively: false,
                session: Some((ActiveKind::Gaming, false)),
                restarts_portal: false,
                // wanted: one PipeWire stream per spawn
                shares_capture: true,
                nested_on_spawn: true,
            },
            Row {
                compositor: Mutter,
                needs_live_session: true,
                // wanted: Mutter's sole-monitor config never reads the list
                honours_keep_monitors: false,
                fractional_rates: Rates::Fixed(true),
                has_primary: true,
                places_launch_workspace: false,
                // wanted: the scale order stays per compositor, and Mutter applies the device's
                applies_device_scale: true,
                label: "Mutter / GNOME",
                id: "mutter",
                position: Some(2),
                // wanted: neither fake_input nor wlr virtual input, so libei
                input_backend: "libei",
                // wanted: Mutter has no distinguishing output name
                names_ours_conclusively: false,
                session: Some((ActiveKind::DesktopGnome, true)),
                // wanted: GNOME uses Mutter's direct EIS, so no portal reads the environment
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Wlroots,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                // wanted: a tiling desktop only focuses the streamed screen
                has_primary: false,
                places_launch_workspace: true,
                applies_device_scale: false,
                // accident: River is named, and the backend speaks only sway's IPC
                label: "wlroots (Sway / River)",
                id: "wlroots",
                position: Some(3),
                input_backend: "wlr",
                // wanted: sway's `HEADLESS-N` includes its own
                names_ours_conclusively: false,
                session: Some((ActiveKind::DesktopWlroots, true)),
                // unexplained: it casts through a portal as Hyprland does and gets no restart
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Hyprland,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                has_primary: false,
                places_launch_workspace: true,
                applies_device_scale: false,
                label: "Hyprland",
                id: "hyprland",
                position: Some(4),
                input_backend: "wlr",
                names_ours_conclusively: true,
                session: Some((ActiveKind::DesktopHyprland, true)),
                // accident: unreachable today, callers only switch to KWin or GNOME
                restarts_portal: true,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Niri,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                has_primary: false,
                places_launch_workspace: true,
                // wanted: the scale order stays per compositor, and niri applies the device's
                applies_device_scale: true,
                label: "niri",
                id: "niri",
                position: Some(5),
                input_backend: "wlr",
                names_ours_conclusively: true,
                session: Some((ActiveKind::DesktopNiri, true)),
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Umbriel,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                has_primary: false,
                places_launch_workspace: true,
                applies_device_scale: false,
                label: "Umbriel",
                id: "umbriel",
                position: Some(6),
                // wanted: it maps absolute motion over the whole layout
                input_backend: "wlr-layout",
                names_ours_conclusively: true,
                session: Some((ActiveKind::DesktopUmbriel, true)),
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Mango,
                needs_live_session: true,
                honours_keep_monitors: true,
                fractional_rates: Rates::Fixed(true),
                has_primary: false,
                places_launch_workspace: true,
                applies_device_scale: false,
                label: "mango",
                id: "mango",
                position: Some(7),
                input_backend: "wlr",
                names_ours_conclusively: true,
                session: Some((ActiveKind::DesktopMango, true)),
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
            Row {
                compositor: Windows,
                needs_live_session: true,
                // wanted: the display driver never reads the list
                honours_keep_monitors: false,
                // wanted: its answer is what the installed driver runs
                fractional_rates: Rates::Probed("pf-vdisplay"),
                has_primary: true,
                places_launch_workspace: false,
                applies_device_scale: false,
                label: "Windows virtual display",
                id: "windows",
                // wanted: `all()` lists the Linux backends only
                position: None,
                input_backend: "windows",
                names_ours_conclusively: true,
                // wanted: no Linux session shows as Windows
                session: None,
                restarts_portal: false,
                shares_capture: false,
                nested_on_spawn: false,
            },
        ];

        for c in Compositor::all() {
            assert!(rows.iter().any(|r| r.compositor == c), "{c:?} has no row");
        }
        for r in &rows {
            let c = r.compositor;
            assert_eq!(c.needs_live_session(), r.needs_live_session, "{c:?}");
            assert_eq!(c.honours_keep_monitors(), r.honours_keep_monitors, "{c:?}");
            match r.fractional_rates {
                Rates::Fixed(want) => assert_eq!(c.runs_fractional_rates(), want, "{c:?}"),
                Rates::Probed(name) => {
                    assert_eq!(
                        c.runs_fractional_rates(),
                        runs_fractional_rates(name),
                        "{c:?}"
                    )
                }
            }
            assert_eq!(c.has_primary(), r.has_primary, "{c:?}");
            assert_eq!(
                c.places_launch_workspace(),
                r.places_launch_workspace,
                "{c:?}"
            );
            assert_eq!(c.applies_device_scale(), r.applies_device_scale, "{c:?}");
            assert_eq!(c.label(), r.label, "{c:?}");
            assert_eq!(c.id(), r.id, "{c:?}");
            let position = Compositor::all().iter().position(|&x| x == c);
            assert_eq!(position, r.position, "{c:?} in all()");
            assert_eq!(input_backend_id(c), r.input_backend, "{c:?}");
            assert_eq!(
                mirror::names_ours_conclusively(c),
                r.names_ours_conclusively,
                "{c:?}"
            );
            if let Some((kind, desktop)) = r.session {
                assert_eq!(compositor_for_kind(kind), Some(c), "{kind:?}");
                assert_eq!(session::is_desktop_kind(kind), desktop, "{kind:?}");
            }
            assert_eq!(
                !session::portal_units_to_restart(c).is_empty(),
                r.restarts_portal,
                "{c:?} portal restart"
            );
            assert_eq!(
                admission::shares_capture(Some(c)),
                r.shares_capture,
                "{c:?}"
            );
            assert_eq!(
                launch_is_nested(c, Some(&GamescopeRoute::Spawn)),
                r.nested_on_spawn,
                "{c:?}"
            );
            if c != Gamescope {
                assert!(resolve_gamescope_route(c, false).is_none(), "{c:?}");
            }
        }
        assert!(!admission::shares_capture(None));
    }

    /// The `/compositors` list is `all()`, in this order.
    #[test]
    fn the_compositor_list_keeps_its_order() {
        use Compositor::*;
        assert_eq!(
            Compositor::all(),
            [Kwin, Gamescope, Mutter, Wlroots, Hyprland, Niri, Umbriel, Mango]
        );
    }

    /// The by-name form of the fractional-rate answer, for a caller that holds only a name.
    #[test]
    fn the_fractional_rate_check_by_name_answers_as_it_does_today() {
        for name in [
            "kwin", "mutter", "wlroots", "hyprland", "niri", "umbriel", "mango",
        ] {
            assert!(runs_fractional_rates(name), "{name}");
        }
        // wanted: a mirror and macOS take whole hertz, as does any name this list leaves out
        for name in ["mirror", "macos", "nope"] {
            assert!(!runs_fractional_rates(name), "{name}");
        }
    }

    /// Each backend that builds without a running compositor names itself as its compositor's id.
    /// The Windows backend (`pf-vdisplay`) opens the display driver and the macOS one (`macos`)
    /// needs a Mac, so neither is built here.
    #[cfg(target_os = "linux")]
    #[test]
    fn each_backend_names_itself_by_its_compositors_id() {
        use Compositor::*;
        for (c, name) in [
            (Kwin, "kwin"),
            (Gamescope, "gamescope"),
            (Mutter, "mutter"),
            (Wlroots, "wlroots"),
            (Hyprland, "hyprland"),
            (Niri, "niri"),
            (Umbriel, "umbriel"),
            (Mango, "mango"),
        ] {
            let backend = backend(c).expect("a backend with no compositor to reach");
            assert_eq!(backend.name(), name, "{c:?}");
            // The journal replays a backend by `id()`; a name that differs opens nothing.
            assert_eq!(backend.name(), c.id(), "{c:?}");
        }
    }

    /// The process names a live session is read from, with the priority a desktop wins by.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_name_makes_its_session_kind_live() {
        use ActiveKind as K;
        let rows: &[(&str, Option<(ActiveKind, u8)>)] = &[
            ("gamescope", Some((K::Gaming, 1))),
            ("gamescope-wl", Some((K::Gaming, 1))),
            ("kwin_wayland", Some((K::DesktopKde, 4))),
            ("gnome-shell", Some((K::DesktopGnome, 4))),
            ("sway", Some((K::DesktopWlroots, 4))),
            ("river", Some((K::DesktopWlroots, 4))),
            ("scroll", Some((K::DesktopWlroots, 4))),
            ("Hyprland", Some((K::DesktopHyprland, 4))),
            ("hyprland", Some((K::DesktopHyprland, 4))),
            ("niri", Some((K::DesktopNiri, 4))),
            ("biri", Some((K::DesktopNiri, 4))),
            ("umbriel", Some((K::DesktopUmbriel, 4))),
            ("mango", Some((K::DesktopMango, 4))),
            // wanted: any other process makes no session live
            ("plasmashell", None),
            ("Xorg", None),
        ];
        for (comm, want) in rows {
            assert_eq!(session::kind_for_comm(comm), *want, "{comm}");
        }
    }

    /// The last-resort desktop sniff, as `detect` calls it: on the uppercased desktop name.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_desktop_sniff_reads_each_desktop_name() {
        use Compositor::*;
        let rows: &[(&str, Option<Compositor>)] = &[
            ("KDE", Some(Kwin)),
            ("GNOME", Some(Mutter)),
            ("ubuntu:GNOME", Some(Mutter)),
            // wanted: niri is read before GNOME, as a niri session may say both
            ("niri:GNOME", Some(Niri)),
            // wanted: Cinnamon has no virtual-output API and is refused ahead of GNOME
            ("X-Cinnamon", None),
            ("X-Cinnamon:GNOME-Flashback", None),
            ("sway", Some(Wlroots)),
            ("scroll", Some(Wlroots)),
            ("Hyprland", Some(Hyprland)),
            ("niri", Some(Niri)),
            ("umbriel", Some(Umbriel)),
            ("mango", Some(Mango)),
            // accident: detection stores `gamescope` for a Game Mode session and no arm reads it
            ("gamescope", None),
            ("XFCE", None),
            ("kde", Some(Kwin)),
            // The sniff reads names in a fixed order: Cinnamon, niri, Umbriel, mango, KDE, GNOME,
            // Hyprland, then the wlroots set. A desktop that names two takes the one it reads
            // first, wherever that one stands in the name.
            ("X-Cinnamon:niri", None),
            ("niri:X-Cinnamon", None),
            ("niri:umbriel", Some(Niri)),
            ("umbriel:niri", Some(Niri)),
            ("umbriel:mango", Some(Umbriel)),
            ("mango:umbriel", Some(Umbriel)),
            ("mango:KDE", Some(Mango)),
            ("KDE:mango", Some(Mango)),
            ("KDE:GNOME", Some(Kwin)),
            ("GNOME:KDE", Some(Kwin)),
            ("GNOME:Hyprland", Some(Mutter)),
            ("Hyprland:GNOME", Some(Mutter)),
            ("Hyprland:sway", Some(Hyprland)),
            ("sway:Hyprland", Some(Hyprland)),
            ("GNOME:niri", Some(Niri)),
            ("wlroots", Some(Wlroots)),
        ];
        for (desktop, want) in rows {
            let got = compositor_from_xdg(&desktop.to_ascii_uppercase()).ok();
            assert_eq!(got, *want, "{desktop:?}");
        }
    }

    /// The desktop name each kind of live session stores, and whether the winner is scroll.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_kind_stores_its_desktop_name() {
        use ActiveKind as K;
        let rows: &[(K, bool, Option<&str>)] = &[
            (K::DesktopKde, false, Some("KDE")),
            (K::DesktopGnome, false, Some("GNOME")),
            (K::DesktopWlroots, false, Some("sway")),
            (K::DesktopWlroots, true, Some("scroll")),
            // Portal routing reads the real name `Hyprland`.
            (K::DesktopHyprland, false, Some("Hyprland")),
            (K::DesktopNiri, false, Some("niri")),
            (K::DesktopUmbriel, false, Some("umbriel")),
            (K::DesktopMango, false, Some("mango")),
            (K::Gaming, false, Some("gamescope")),
            (K::None, false, None),
        ];
        for (kind, scroll, want) in rows {
            assert_eq!(session::xdg_name_for(*kind, *scroll), *want, "{kind:?}");
        }
    }

    /// The sockets and signatures a session of each kind is searched for.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_session_kind_gets_its_own_lookups() {
        use session::Lookups;
        use ActiveKind as K;
        const NONE: Lookups = Lookups {
            wayland: false,
            hyprland_signature: false,
            sway_socket: false,
            niri_socket: false,
            umbriel_socket: false,
        };
        let rows = [
            (
                K::DesktopKde,
                Lookups {
                    wayland: true,
                    ..NONE
                },
            ),
            (K::DesktopGnome, NONE),
            (
                K::DesktopWlroots,
                Lookups {
                    wayland: true,
                    sway_socket: true,
                    ..NONE
                },
            ),
            (
                K::DesktopHyprland,
                Lookups {
                    wayland: true,
                    hyprland_signature: true,
                    ..NONE
                },
            ),
            (
                K::DesktopNiri,
                Lookups {
                    wayland: true,
                    niri_socket: true,
                    ..NONE
                },
            ),
            // accident: Umbriel's socket is found per call and mango's is not looked up here,
            // while sway, Hyprland and niri keep theirs in the stored session
            (
                K::DesktopUmbriel,
                Lookups {
                    wayland: true,
                    umbriel_socket: true,
                    ..NONE
                },
            ),
            (
                K::DesktopMango,
                Lookups {
                    wayland: true,
                    ..NONE
                },
            ),
            (K::Gaming, NONE),
            (K::None, NONE),
        ];
        for (kind, want) in rows {
            assert_eq!(session::lookups_for(kind), want, "{kind:?}");
        }
    }

    /// Every spelling the pin reader answers for. It takes the full alias set; each other
    /// reader refuses some of it and marks the spelling it refuses.
    #[test]
    fn a_pin_answers_every_spelling_as_it_does_today() {
        use Compositor::*;
        let rows: &[(&str, Option<Compositor>)] = &[
            ("kwin", Some(Kwin)),
            ("kde", Some(Kwin)),
            ("plasma", Some(Kwin)),
            ("mutter", Some(Mutter)),
            ("gnome", Some(Mutter)),
            ("wlroots", Some(Wlroots)),
            ("sway", Some(Wlroots)),
            ("wlr", Some(Wlroots)),
            ("river", Some(Wlroots)),
            ("hyprland", Some(Hyprland)),
            ("hypr", Some(Hyprland)),
            ("niri", Some(Niri)),
            ("biri", Some(Niri)),
            ("umbriel", Some(Umbriel)),
            ("mango", Some(Mango)),
            ("mangowm", Some(Mango)),
            ("mangowc", Some(Mango)),
            ("gamescope", Some(Gamescope)),
            // wanted: these four are wire values; a pin names a backend or nothing
            ("auto", None),
            ("detect", None),
            ("default", None),
            ("windows", None),
            ("KWin", Some(Kwin)),
            (" kwin ", Some(Kwin)),
            ("nope", None),
        ];
        for (spelling, want) in rows {
            assert_eq!(compositor_from_pin(spelling), *want, "{spelling:?}");
        }
    }

    /// The error for a pin that names no backend lists each backend once, by its own name.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_pin_error_lists_each_backend_by_one_name() {
        let message = unknown_pin_error("nope").to_string();
        let list = message
            .rsplit_once('(')
            .and_then(|(_, rest)| rest.strip_suffix(')'))
            .expect("the message ends in a parenthesised list");
        // accident: this order matches no other list's
        let want = [
            "kwin",
            "wlroots",
            "hyprland",
            "mutter",
            "gamescope",
            "niri",
            "umbriel",
            "mango",
        ];
        assert_eq!(list.split('|').collect::<Vec<_>>(), want);
        for name in want {
            assert!(compositor_from_pin(name).is_some(), "{name}");
        }
    }
}
