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

/// Whether a friend invite let in the device with this fingerprint.
pub type CameByInvite = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// The answer of the host's pairing list. A device an invite let in ends nobody's stream on a seat
/// ([`policy::DisplayPolicyStore::seat_rule`]). Unset, no device came through one.
pub static CAME_BY_INVITE: std::sync::OnceLock<CameByInvite> = std::sync::OnceLock::new();

/// What the display pool asks the host about games. Unset, keep-alive alone keeps a display.
#[cfg(target_os = "linux")]
pub static GAME_HOOKS: std::sync::OnceLock<GameHooks> = std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
pub struct GameHooks {
    /// The settings leave a game running after its stream: one the client stopped (`true`), or one
    /// whose connection dropped. Asked under no lock.
    pub leaves: fn(stopped: bool) -> bool,
    /// A game the host can follow runs in this compositor process. Reads processes.
    pub runs_in: fn(u32) -> bool,
    /// The host is ending the game this compositor process goes down with. Asked under no lock.
    pub ends_in: fn(u32) -> bool,
}

/// Backend contract: [`DisplayOwnership`], [`VirtualOutput`], [`VirtualDisplay`].
/// Re-exported so `crate::VirtualDisplay` stays the public name.
#[path = "vdisplay/backend.rs"]
pub(crate) mod backend;
pub use backend::{
    AppKind, AudioHold, AudioNodes, DisplayAudio, DisplayOwnership, IdleWatch, Placing,
    SessionIsolation, SessionParams, StartReport, VirtualDisplay, VirtualOutput,
};
#[cfg(target_os = "linux")]
pub use backend::{DeferredCast, SessionCast, SessionCastParts};
/// A screen the registry asks a backend for: its mode, its glass, whose it is.
#[path = "vdisplay/screen.rs"]
mod screen;
pub use screen::{size_from_page, Glass, Screen};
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
pub use session::{compositor_socket, session_epoch, session_x11_env};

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
    box_left_game_mode, cancel_pending_tv_restore, gamescope_installed, input_backend_id,
    managed_session_available, mark_session, preflight_takeover_privilege,
    reclaim_topology_journal, release_autologin_mask, resolve_gamescope_route,
    restore_managed_session, restore_takeover_now, restore_takeover_on_startup, session_left,
    start_restore_worker, take_game_mode_ahead, takeover_privilege_verdict,
    wants_dedicated_game_session, GamescopeRoute, OwnGamescope, SessionMark, TakeoverInapplicable,
    TakeoverVerdict,
};
#[cfg(target_os = "linux")]
pub use routing::{
    cancel_tv_restore_unless, claim_workspace, dedicated_game_exited,
    flatpak_without_document_portal, focus_streamed_output, game_mode_takes_input,
    gamescope_captured_pointer, gamescope_presenting, gamescope_show_running_game,
    gamescope_xwayland_cursor_targets, held_managed_session, home_steam_pid,
    launch_into_gamescope_session, launch_is_nested, launch_is_steam, log_silent_gamescope,
    pin_tablet_to_streamed_head, point_injector_at_game_mode, point_injector_at_managed_session,
    release_managed_session, steam_appid_from_launch, steam_in_managed_session,
    steam_in_spawned_gamescope, steam_owns_desk, steam_runs_beside, watch_steam_game_exit,
    GamescopeHdrContent, GamescopeHeldOnScreen, TabletIdentity, WorkspaceClaim,
};

/// Each compositor's facts and how the host picks the one it drives.
#[path = "vdisplay/compositor.rs"]
mod compositor;
pub use compositor::{
    available, detect, live_compositor, to_probe, Compositor, DisplayKind, WindowList,
};
#[cfg(target_os = "linux")]
pub use compositor::{in_use, unsupported_desktop, UnsupportedDesktop};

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

/// Counts what can move the monitor a live mirror streams: a stored display policy, and a
/// stream that moved to another monitor. A stream loop that sees it move asks its screen again.
static SCREEN_NEWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// [`SCREEN_NEWS`] now.
pub fn screen_news() -> u64 {
    SCREEN_NEWS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Move [`SCREEN_NEWS`]. The caller has stored what a stream loop reads next.
pub(crate) fn tell_screen_news() {
    SCREEN_NEWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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

/// Whether nothing names a screen for the device `fp` (hex), so [`screen_target`] is its own
/// screen for want of another: no env pin, no pick of its row that counts, no host-wide screen.
pub fn names_no_screen(fp: Option<&str>, may_choose: bool) -> bool {
    pf_host_config::config().capture_monitor.is_none()
        && policy::prefs().get().screen_for(fp, may_choose).is_none()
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

/// The description of the monitor a live mirror streams to the device `fp` (hex); `None` names a
/// session without a device.
pub fn streamed_to(fp: Option<&str>) -> Option<String> {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    {
        mirror::streamed_to(fp)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = fp;
        None
    }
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
            "the streamed-screen pin names a monitor but the host is locked, signed out or showing \
             an admin prompt, and that screen cannot be captured — creating a virtual display \
             instead; the pin applies again at the next session"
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
        Compositor::Aqueous => Ok(Box::<aqueous::AqueousDisplay>::default()),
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
            // The output socket must answer, from an Aqueous that makes virtual outputs.
            Compositor::Aqueous => aqueous::probe(),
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

/// The picture of the desktop session a flat game runs in, beside a VR session.
#[cfg(target_os = "linux")]
#[path = "vdisplay/desk.rs"]
mod desk;
#[cfg(target_os = "linux")]
pub use desk::{open_desk, DeskGames};

// The displays a macOS host lists, mirrors and makes.
#[cfg(target_os = "macos")]
#[path = "vdisplay/macos.rs"]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{creates_displays, declare_user_activity, display_hdr, hdr_displays};

// The private CoreGraphics classes behind a macOS virtual display, and nothing else.
#[cfg(target_os = "macos")]
#[path = "vdisplay/macos_sizes.rs"]
mod macos_sizes;
#[cfg(target_os = "macos")]
#[path = "vdisplay/macos_virtual.rs"]
mod macos_virtual;

// Pure lifecycle state machine (refcount + linger + pin). Registry executes the transitions.
#[path = "vdisplay/lifecycle.rs"]
pub(crate) mod lifecycle;
pub use lifecycle::{Access, QuitFlag};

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

// How a group of displays is arranged on every system: the plan, the placing rule it asks and
// the pass that moves the displays. The host notes a client's screen list in `client_screens`.
#[path = "vdisplay/arrangement.rs"]
pub(crate) mod arrangement;
pub use arrangement::client_screens;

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
/// (shared identity, no certificate) gets.
pub fn effective_topology(client: Option<[u8; 32]>) -> policy::Topology {
    match topology_policy() {
        Some(p) => resolve_topology(p.effective_for(policy::fp_hex(client).as_deref()).topology),
        None => unconfigured_topology(),
    }
}

/// The stored policy a topology comes from. `None` where the seat runner started the session
/// headless: the one screen there besides ours is the compositor's own, which nobody sees, so
/// keeping the monitors on would put the stream beside it.
fn topology_policy() -> Option<policy::DisplayPolicy> {
    if pf_paths::seat::role().runs_seat_session() {
        return None;
    }
    policy::prefs().configured()
}

/// The topology a session of the device `fp` (hex) wants
/// ([`policy::DisplayPolicy::topology_for`]), `auto` resolved. `None` on an unconfigured host or
/// in a seat's own session, whose backends keep [`effective_topology`].
pub fn wanted_topology(fp: Option<&str>, may_choose: bool) -> Option<policy::Topology> {
    let p = topology_policy()?;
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
#[cfg(target_os = "linux")]
pub use gamescope::{logs as gamescope_logs, GpuNeedsReset, NoVulkanDriver, SteamStillRunning};

/// The SteamOS takeover's restart verdict. Unconditional so its table runs without systemd.
#[path = "vdisplay/linux/gamescope/launch.rs"]
mod gamescope_launch;

/// Hidden `gamescope-splash` subcommand: X11 client backgrounded beside the
/// nested app so the compositor composites (and PipeWire delivers) before
/// Steam paints. `args` follow the subcommand. Blocks for the session;
/// gamescope's reaper tears it down. `vdisplay/linux/gamescope/splash.rs`.
#[cfg(target_os = "linux")]
pub fn gamescope_splash_client(args: &[String]) -> anyhow::Result<()> {
    gamescope::splash_run(args)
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

/// Does our Hyprland capture plugin answer, and now hand this host each head in the head's
/// own colour? Without it a Hyprland capture is an sRGB copy, whatever the head is lit in.
#[cfg(target_os = "linux")]
pub fn hyprland_capture_keeps_head_colour() -> bool {
    hyprland::capture_keeps_head_colour()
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

/// May a session on `route` move its gamescope to another mode while it streams? The game in it
/// keeps running. A build that paints no first frame for a capture that attaches again keeps its
/// mode, and an attach shows a screen that is not the session's to change.
pub fn gamescope_resizes(route: Option<&GamescopeRoute>) -> bool {
    #[cfg(target_os = "linux")]
    return match route {
        Some(GamescopeRoute::Spawn | GamescopeRoute::Managed { .. }) => {
            gamescope::gamescope_resizes_under_a_stream()
        }
        Some(GamescopeRoute::Attach { .. }) | None => false,
    };
    #[cfg(not(target_os = "linux"))]
    {
        let _ = route;
        false
    }
}

/// Whether at most one stream shows the Game Mode session this host started, so that stream may
/// move it to another mode.
#[cfg(target_os = "linux")]
pub fn game_mode_alone() -> bool {
    gamescope::managed_viewers() <= 1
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
/// Pass the session's own `route` ([`GamescopeRoute::captured`]). A caller without
/// one gets the host-wide screen and the ladder re-run with
/// [`OwnGamescope::Never`], which calls a launch's own spawn an attach as soon as
/// any other gamescope runs on the box. `create_managed_session` can still degrade `Managed` to Attach
/// after this answer is due. `gamescope::cursor_args` never asks it, so the host
/// checks [`gamescope_captured_pointer`] before it draws a pointer of its own.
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
        let foreign = session_is_a_foreign_gamescope(capture_monitor().is_some(), route, || {
            resolve_gamescope_route(Compositor::Gamescope, OwnGamescope::Never)
        });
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
/// `route` is the session's own ([`GamescopeRoute::captured`]) and answers alone:
/// foreign is [`GamescopeRoute::Attach`]. [`GamescopeRoute::Managed`] is not: takeover
/// starts through our `GAMESCOPE_BIN`, so the flags are ours. The host-wide pin is
/// another screen than this session's whenever the device has a row of its own, or the
/// pinned monitor is off, missing or streamed to another device.
///
/// A caller without a session is judged by the pin (`host_pinned`), then by `ladder`.
fn session_is_a_foreign_gamescope(
    host_pinned: bool,
    route: Option<&GamescopeRoute>,
    ladder: impl FnOnce() -> Option<GamescopeRoute>,
) -> bool {
    let attaches = |r: &GamescopeRoute| matches!(r, GamescopeRoute::Attach { .. });
    match route {
        Some(route) => attaches(route),
        None => host_pinned || ladder().as_ref().is_some_and(attaches),
    }
}

// Per-client stable display-id map (EDID serial / KWin output name / remembered scale key).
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

/// The `PF-` names of the heads the host names itself.
#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/output_name.rs"]
mod output_name;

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

#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/aqueous/mod.rs"]
mod aqueous;

/// One head at a time over `zwlr_output_manager_v1`: Umbriel and mango. Aqueous reads its
/// head list here.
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
// no desktop output. GNOME cannot (Mutter has no client DPMS). KWin refuses zero enabled
// outputs, so there a stand-in output of ours takes the desktop; elsewhere it is DPMS-off.
// Refcounted; `gamescope` consumes it, best-effort. `mirror` and `desk` wake a head here.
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
#[cfg(target_os = "linux")]
pub use mutter::dark::{keep_dark, DarkHeads};

#[cfg(target_os = "windows")]
#[path = "vdisplay/windows/pf_vdisplay.rs"]
pub mod driver;

#[cfg(target_os = "linux")]
#[path = "vdisplay/linux/wlroots.rs"]
mod wlroots;

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            compositor_for_kind(ActiveKind::DesktopAqueous),
            Some(Compositor::Aqueous)
        );
        // No live session → no backend; the caller maps this to handshake error / fallback.
        assert_eq!(compositor_for_kind(ActiveKind::None), None);
    }

    /// Spawn-vs-attach for [`gamescope_hdr_available`] /
    /// [`gamescope_composites_cursor`]. Both answers are irrevocable once
    /// punktfunk/1 Welcome has gone out; an over-promise is not recoverable.
    #[test]
    fn only_a_session_we_start_can_promise_gamescope_capabilities() {
        let attach = |node: &str| GamescopeRoute::Attach { node: node.into() };
        let managed = GamescopeRoute::Managed {
            client: "steam".into(),
        };
        let foreign = |host_pinned, route: Option<&GamescopeRoute>| {
            session_is_a_foreign_gamescope(host_pinned, route, || None)
        };
        // Attach is somebody else's session, whatever rung reached it.
        assert!(foreign(false, Some(&attach("auto"))));
        assert!(foreign(false, Some(&attach("42"))));
        // Spawn and Managed start through our GAMESCOPE_BIN; flags are ours. A host-wide pin
        // this session does not stream changes nothing: both sides would draw the pointer.
        for ours in [&GamescopeRoute::Spawn, &managed] {
            for host_pinned in [false, true] {
                assert!(!foreign(host_pinned, Some(ours)), "{ours:?}");
            }
            // A session that mirrors a monitor captures the gamescope that lights it.
            let own = GamescopeRoute::captured(Some(ours), false);
            let mirrored = GamescopeRoute::captured(Some(ours), true);
            assert_eq!(own.as_ref(), Some(ours));
            assert!(foreign(false, mirrored.as_ref()), "{ours:?}");
        }
        assert_eq!(GamescopeRoute::captured(None, true), None);
        // No session: the pin, then the ladder.
        assert!(!foreign(false, None));
        assert!(foreign(true, None));
        let ladder = || Some(attach("auto"));
        assert!(session_is_a_foreign_gamescope(false, None, ladder));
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

    /// The owner's Desk PC preset keeps the monitors on at the desk. Their headless session has
    /// none, so the stream's screen is the only one there.
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn the_owners_headless_session_keeps_no_monitor_on() {
        fn under_desk_pc(want: policy::Topology, wanted: Option<policy::Topology>) {
            let p = policy::DisplayPolicy {
                preset: policy::Preset::SharedDesktop,
                ..policy::DisplayPolicy::default()
            };
            policy::prefs().set(p).unwrap();
            assert_eq!(effective_topology(None), want);
            assert_eq!(wanted_topology(None, true), wanted);
        }
        // The same test as two children: `in_child` runs the body of the environment it is in.
        let name = "the_owners_headless_session_keeps_no_monitor_on";
        let body = || match pf_paths::seat::role().runs_seat_session() {
            true => under_desk_pc(policy::Topology::Exclusive, None),
            false => under_desk_pc(policy::Topology::Extend, Some(policy::Topology::Extend)),
        };
        let at_the_desk = [
            ("PUNKTFUNK_SEAT_SESSION", "1"),
            ("PUNKTFUNK_SEAT_OWNER", "1"),
            ("PUNKTFUNK_COMPOSITOR", "kwin"),
            ("PUNKTFUNK_KWIN_VIRTUAL_PRIMARY", "1"),
        ];
        let headless = [&at_the_desk[..], &[("PUNKTFUNK_SEAT_HEADLESS", "1")]].concat();
        for env in [&at_the_desk[..], &headless] {
            crate::fake::in_child(module_path!(), name, env, body);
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
            (Aqueous, "aqueous"),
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
            ("aqueous", Some((K::DesktopAqueous, 4))),
            // wanted: the launcher and the session helper are not the compositor
            ("aqueous-wm", None),
            ("aqueous-init", None),
            // wanted: any other process makes no session live
            ("plasmashell", None),
            ("Xorg", None),
        ];
        for (comm, want) in rows {
            assert_eq!(session::kind_for_comm(comm), *want, "{comm}");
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
            (K::DesktopAqueous, false, Some("Aqueous")),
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
            (
                K::DesktopAqueous,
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
}
