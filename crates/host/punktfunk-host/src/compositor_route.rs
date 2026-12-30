//! Map a [`CompositorPref`] to a live `crate::vdisplay::Compositor`, for both planes.
//!
//! [`pick_compositor`] is pure. [`resolve_compositor`] runs the blocking
//! session probes — call it off the async reactor (`spawn_blocking`). An
//! explicit name wins only when that backend is available; `Auto` and a miss
//! fall back to the detected graphical session. A VR session has no compositor
//! to resolve: [`aim_vr_input`] does the part of it that input needs.
//!
//! [`GamescopeHold`] counts the sessions, on either plane, that may stream a
//! gamescope the host took over. The last one dropped hands Game Mode back.
//!
//! Pin with `PUNKTFUNK_COMPOSITOR`. A pin names a backend, not a running
//! session, and outranks dedicated-launch and auto-follow. Leave it unset
//! except for CI and single-session appliances.
//!
//! Evidence: `design/gamemode-and-dedicated-sessions.md`,
//! `design/gamescope-multiuser.md`.

use crate::lifecycle::Lifecycle;
use crate::vdisplay::OwnGamescope;
use anyhow::Result;
use punktfunk_core::config::CompositorPref;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `None` when nothing was detected *and* no backend the client named is available — the
/// caller turns that into a handshake error.
#[cfg_attr(
    any(windows, target_os = "macos"),
    allow(dead_code, reason = "Windows and macOS have one compositor")
)]
fn pick_compositor(
    pref: CompositorPref,
    available: &[crate::vdisplay::Compositor],
    detected: Option<crate::vdisplay::Compositor>,
) -> Option<crate::vdisplay::Compositor> {
    use crate::vdisplay::Compositor;
    match Compositor::from_pref(pref) {
        Some(want) if available.contains(&want) => Some(want),
        // Clients before the Hyprland byte sent `Wlroots` for Hyprland too, so it
        // stays the family: the live member, else the first available of the two.
        Some(Compositor::Wlroots) => match detected {
            Some(d @ (Compositor::Wlroots | Compositor::Hyprland)) => Some(d),
            _ => [Compositor::Wlroots, Compositor::Hyprland]
                .into_iter()
                .find(|c| available.contains(c))
                .or(detected),
        },
        _ => detected,
    }
}

/// A pin still appears in [`crate::vdisplay::available`] and skips the
/// `XDG_CURRENT_DESKTOP` scrub, so [`pick_compositor`]'s `None` arm cannot
/// fire. [`Compositor::Gamescope`] is exempt: it stands a session up.
#[cfg(not(target_os = "windows"))]
#[cfg_attr(
    target_os = "macos",
    allow(dead_code, reason = "macOS has one compositor")
)]
fn pinned_at_a_dead_session(
    overridden: bool,
    chosen: crate::vdisplay::Compositor,
    live: crate::vdisplay::ActiveKind,
) -> bool {
    overridden && chosen.needs_live_session() && live == crate::vdisplay::ActiveKind::None
}

/// Why a connect found no compositor: the desktop that runs here can't be streamed.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(crate) struct DesktopCantStream {
    pub(crate) desktop: crate::vdisplay::UnsupportedDesktop,
    /// Whether gamescope is installed, so that the desktop's games stream.
    pub(crate) gamescope: bool,
}

#[cfg(target_os = "linux")]
impl std::fmt::Display for DesktopCantStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let missing = match self.gamescope {
            true => "",
            false => " (gamescope isn't installed)",
        };
        write!(f, "{}{missing}", self.desktop)
    }
}

#[cfg(target_os = "linux")]
impl std::error::Error for DesktopCantStream {}

#[cfg(target_os = "linux")]
impl DesktopCantStream {
    /// The close's words.
    pub(crate) fn words(&self) -> crate::native::Said {
        use crate::native::Said;
        let desktop = self.desktop.name;
        let said = if self.gamescope {
            Said::new(
                "close_desktop_unsupported",
                &format!(
                    "Couldn't stream the host's desktop — it runs {desktop}, which can't be \
                     streamed. Start a game from the host's library instead."
                ),
            )
        } else {
            Said::new(
                "close_desktop_unsupported_no_gamescope",
                &format!(
                    "Couldn't stream from this host — it runs {desktop}, which can't be streamed. \
                     The host's owner can install gamescope to stream its games."
                ),
            )
        };
        said.param("desktop", desktop)
    }
}

/// With `recover`, fires the operator recovery hook (debounced) when configured,
/// so a retry a few seconds later can land in a recovered desktop. `pinned` is
/// the `PUNKTFUNK_COMPOSITOR` value when the pin is what got us here, so the
/// message names the knob to change. `gamescope` says whether that is installed.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn no_live_session(pinned: Option<&str>, recover: bool, gamescope: bool) -> anyhow::Error {
    if recover && crate::vdisplay::try_recover_session() {
        return anyhow::anyhow!(
            "no live graphical session for this uid — host session recovery launched \
             (PUNKTFUNK_RECOVER_SESSION_CMD); retry in a few seconds"
        );
    }
    if let Some(pin) = pinned {
        return anyhow::anyhow!(
            "PUNKTFUNK_COMPOSITOR={pin} pins this host to a backend that can only attach to an \
             already-running compositor, and no graphical session is live for this uid — start a \
             session, pin `gamescope` (it stands its own up), or set PUNKTFUNK_RECOVER_SESSION_CMD"
        );
    }
    #[cfg(target_os = "linux")]
    if let Some(desktop) = crate::vdisplay::unsupported_desktop() {
        return DesktopCantStream { desktop, gamescope }.into();
    }
    anyhow::anyhow!(
        "no usable compositor (no live graphical session for this uid; set \
         PUNKTFUNK_COMPOSITOR or start a desktop/gaming session)"
    )
}

/// Isolated planes: own pinned injector, env-routed audio, per-session mic
/// (`design/gamescope-multiuser.md`).
///
/// Only a bare spawn of a compositor the host starts itself (gamescope) qualifies —
/// managed/attach are single-occupant, shared-desktop backends want shared planes.
/// `PUNKTFUNK_GAMESCOPE_ISOLATE` turns it off. The resolve paths and `serve_session`'s
/// plane setup must never disagree about this predicate.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub(crate) fn session_is_isolated(
    compositor: crate::vdisplay::Compositor,
    route: Option<&crate::vdisplay::GamescopeRoute>,
) -> bool {
    compositor.session().is_nested()
        && matches!(route, Some(crate::vdisplay::GamescopeRoute::Spawn))
        && pf_host_config::config().gamescope_isolate
}

/// The first steps of a connect with a display; [`aim_vr_input`] takes them for VR. Drops a
/// pending hand-back of Game Mode, so the box stays in the streamed session: keep-alive REUSE
/// skips `create_managed_session`'s own cancel. Then points the host at the live session.
/// Returns that session and the compositor of [`store_live_session`]. `revive` as in
/// [`resolve_compositor`].
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn follow_live_session(
    revive: bool,
) -> (
    crate::vdisplay::ActiveSession,
    Option<crate::vdisplay::Compositor>,
) {
    crate::vdisplay::cancel_pending_tv_restore();
    // Read under a pin too: a pin names a backend, not a running session, and
    // [`pinned_at_a_dead_session`] asks for this one.
    let active = live_session();
    #[cfg(target_os = "linux")]
    let _ = crate::session_gpu::observe(&active);
    // A box that left our managed session for its desktop with no watcher to see it still
    // runs our Steam beside it. A rebuild skips this: the stop would widen the stream's gap.
    if revive {
        crate::vdisplay::release_autologin_mask(active.kind);
    }
    let compositor = store_live_session(&active, || false);
    (active, compositor)
}

/// Points the host at `active`, the live session, and returns its compositor. A
/// `PUNKTFUNK_COMPOSITOR` pin is assumed to come with a hand-set env, so under one nothing is
/// stored and the compositor is the pin's. The session is not stored once `stopped` holds.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn store_live_session(
    active: &crate::vdisplay::ActiveSession,
    stopped: impl Fn() -> bool,
) -> Option<crate::vdisplay::Compositor> {
    if pf_host_config::config().compositor.is_some() {
        return crate::vdisplay::detect().ok();
    }
    // Capture and input open against the stored session. A new compositor instance bumps the
    // epoch, so this connect never reuses a node id from the dead one.
    crate::vdisplay::observe_session_instance(active);
    // Taking note of a new instance can hold this for the 10 s of a `systemctl` call.
    if stopped() {
        return None;
    }
    crate::vdisplay::apply_session_env(active);
    tracing::info!(
        active = ?active.kind,
        wayland = active.env.wayland_display.as_deref().unwrap_or("-"),
        "detected active graphical session"
    );
    crate::vdisplay::compositor_for_kind(active.kind)
}

/// The session live on this box. In a test, `tests::LIVE` can name its kind.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn live_session() -> crate::vdisplay::ActiveSession {
    let active = crate::vdisplay::detect_active_session();
    #[cfg(test)]
    tests::READS.fetch_add(1, Ordering::SeqCst);
    #[cfg(test)]
    if let Some(kind) = *tests::LIVE.lock().unwrap() {
        return crate::vdisplay::ActiveSession { kind, ..active };
    }
    active
}

/// Whether Steam runs in the host's managed Game Mode session. A test sets
/// `tests::STEAM_IN_MANAGED`.
#[cfg(target_os = "linux")]
fn steam_in_managed_session() -> bool {
    #[cfg(test)]
    if tests::STEAM_IN_MANAGED.load(Ordering::SeqCst) {
        return true;
    }
    crate::vdisplay::steam_in_managed_session()
}

/// Whether a VR game can be started in the live session with its input there: a desktop at once,
/// Game Mode once its gamescope takes input and its Steam runs. A `steam` command sent before
/// that would become the client itself, and the box's own Steam would exit.
#[cfg(target_os = "linux")]
fn session_takes_vr() -> bool {
    use crate::vdisplay::ActiveKind;
    match live_session().kind {
        ActiveKind::None => false,
        ActiveKind::Gaming => {
            let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
            crate::vdisplay::game_mode_takes_input()
                && home.is_some_and(|home| crate::vdisplay::home_steam_pid(&home).is_some())
        }
        _ => true,
    }
}

/// Aims mouse and keyboard at the session a VR game runs in, as [`resolve_compositor`] does for
/// a stream with a display. Blocking. Steam starts the game, so a Steam in the host's managed
/// session outranks a live desktop beside it. After a hand-back of Game Mode this waits for the
/// session the hand-back brings back, for as long as the hand-back gives that session to start.
/// With no live session, input stays where it was. A pin leaves the input backend to the
/// operator. A seat's own host never reads the box's sessions.
///
/// The input backend, the stored session, its GPU and the socket file are host-wide. Once
/// `stopped` holds, the next session's connect may have set them: each write reads it first.
#[cfg(target_os = "linux")]
pub(crate) fn aim_vr_input(stopped: impl Fn() -> bool) {
    if stopped() {
        return;
    }
    if crate::native::plays_seat_mode() {
        let live = crate::seats::session_switch::aim_vr_input();
        tracing::info!(
            compositor = live.id(),
            "vr: input goes to the seat's session"
        );
        return;
    }
    if let Some(up_by) = crate::vdisplay::cancel_tv_restore_unless(&stopped) {
        while !stopped() && !session_takes_vr() && std::time::Instant::now() < up_by {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
    if stopped() {
        return;
    }
    crate::vdisplay::release_autologin_mask(live_session().kind);
    // The release can wait for a Steam that closes a game, so stop and session are read again.
    if stopped() {
        return;
    }
    let _ = crate::session_gpu::observe(&live_session());
    let active = live_session();
    let managed = steam_in_managed_session();
    if stopped() {
        return;
    }
    let mut compositor = store_live_session(&active, &stopped);
    if stopped() {
        return;
    }
    // The socket goes before the backend: a changed backend opens the one the file names.
    if managed {
        crate::vdisplay::point_injector_at_managed_session();
        compositor = crate::vdisplay::compositor_for_kind(crate::vdisplay::ActiveKind::Gaming);
    } else if active.kind == crate::vdisplay::ActiveKind::Gaming {
        crate::vdisplay::point_injector_at_game_mode();
    }
    if pf_host_config::config().compositor.is_some() || stopped() {
        return;
    }
    match compositor {
        Some(live) => {
            crate::inject::set_backend_id(crate::vdisplay::input_backend_id(live));
            tracing::info!(
                compositor = live.id(),
                "vr: input goes to the game's session"
            );
        }
        None => tracing::warn!("vr: no live graphical session, input not aimed"),
    }
}

/// What a launch's `own` gamescope comes to. An operator's compositor pin (`pinned`) outranks
/// it. A session that starts no title now (`starts` is false) keeps only a dedicated one.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub(crate) fn own_granted(own: OwnGamescope, pinned: bool, starts: bool) -> OwnGamescope {
    match own {
        _ if pinned => OwnGamescope::Never,
        OwnGamescope::NotWithSteam if !starts => OwnGamescope::Never,
        own => own,
    }
}

/// The operator's compositor pin outranks a gamescope of the launch's own. The console still
/// says which game session the operator chose, so only this line tells why there is none.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn say_pin_outranks_launch() {
    tracing::warn!(
        pin = pf_host_config::config()
            .compositor
            .as_deref()
            .unwrap_or("-"),
        "dedicated game session skipped: PUNKTFUNK_COMPOSITOR pins this host to a backend, so \
         the game launches into the pinned session. Unset it for dedicated sessions"
    );
}

/// Blocking session probes around [`pick_compositor`]. Call off the async
/// reactor (`spawn_blocking`). `own` says when the launch gets a gamescope of
/// its own. `isolation_capable` is false for a plane with no per-session
/// injector (GameStream): it always publishes the shared input backend, even
/// for a spawn [`session_is_isolated`] would isolate. `revive` is false on a
/// capture-loss rebuild: it starts no title, follows a live session and never
/// stands one up, so no managed takeover and no recovery hook mid-switch.
pub(crate) fn resolve_compositor(
    pref: CompositorPref,
    own: OwnGamescope,
    isolation_capable: bool,
    revive: bool,
) -> Result<(
    crate::vdisplay::Compositor,
    Option<crate::vdisplay::GamescopeRoute>,
)> {
    use crate::vdisplay::Compositor;
    // Windows and macOS have one display backend each, so skip the Linux
    // session-detection state machine.
    #[cfg(target_os = "windows")]
    {
        let _ = (pref, own, isolation_capable, revive);
        Ok((Compositor::Windows, None))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (pref, own, isolation_capable, revive);
        Ok((Compositor::MacOs, None))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        // An operator pin outranks the live session, a dedicated launch and the input backend.
        let overridden = pf_host_config::config().compositor.is_some();
        let isolated = |c: Compositor, route: Option<&crate::vdisplay::GamescopeRoute>| {
            isolation_capable && session_is_isolated(c, route)
        };
        let (active, detected) = follow_live_session(revive);
        // Dedicated launch (`design/gamemode-and-dedicated-sessions.md`): force
        // a headless gamescope spawn at the client's mode. Env was already
        // retargeted above; pin the backend + input to the spawn. An operator
        // compositor pin still outranks — and must say so, not veto silently.
        let granted = own_granted(own, overridden, revive);
        if own == OwnGamescope::Always {
            if overridden {
                say_pin_outranks_launch();
            } else {
                let route =
                    crate::vdisplay::resolve_gamescope_route(Compositor::Gamescope, granted);
                // Isolated input goes to its own pinned injector. Do not
                // retarget the shared last-write-wins slot — that steals
                // input from a concurrent shared-desktop viewer.
                if !isolated(Compositor::Gamescope, route.as_ref()) {
                    crate::inject::set_backend_id(crate::vdisplay::input_backend_id(
                        Compositor::Gamescope,
                    ));
                }
                tracing::info!(
                    ?route,
                    "dedicated game session — routing to a headless gamescope spawn at the client \
                     mode"
                );
                return Ok((Compositor::Gamescope, route));
            }
        }
        let available = crate::vdisplay::available();
        let gamescope = available.iter().any(|c| !c.needs_live_session());
        let chosen = match pick_compositor(pref, &available, detected) {
            Some(c) => c,
            // No live session, but managed gamescope infra exists: its path
            // stands the session up from nothing. Skip under an operator pin —
            // `PUNKTFUNK_COMPOSITOR` keeps its exact meaning.
            None if revive && !overridden && crate::vdisplay::managed_session_available() => {
                tracing::info!(
                    "no live graphical session — managed gamescope infra present; routing to \
                     the managed takeover to revive the session"
                );
                Compositor::Gamescope
            }
            None => return Err(no_live_session(None, revive, gamescope)),
        };
        if pinned_at_a_dead_session(overridden, chosen, active.kind) {
            return Err(no_live_session(
                pf_host_config::config().compositor.as_deref(),
                revive,
                gamescope,
            ));
        }
        // Resolve the gamescope route on both paths, before input publish: a
        // pin skips the retarget below but still needs a route, and an
        // isolated spawn must not touch the shared injector.
        let route = crate::vdisplay::resolve_gamescope_route(chosen, granted);
        let shares = !matches!(route, None | Some(crate::vdisplay::GamescopeRoute::Spawn));
        if own == OwnGamescope::NotWithSteam && overridden && revive && shares {
            say_pin_outranks_launch();
        }
        // Publish input as a value, not `PUNKTFUNK_INPUT_BACKEND`. Skip on a
        // pin (operator knob stays in charge) and on isolated (own injector).
        if !overridden && !isolated(chosen, route.as_ref()) {
            crate::inject::set_backend_id(crate::vdisplay::input_backend_id(chosen));
        }
        let avail_ids: Vec<&str> = available.iter().map(|c| c.id()).collect();
        match Compositor::from_pref(pref) {
            Some(want) if want == chosen => {
                tracing::info!(
                    compositor = chosen.id(),
                    "honoring the requested compositor"
                )
            }
            Some(want) => tracing::warn!(
                requested = want.id(),
                chosen = chosen.id(),
                available = ?avail_ids,
                "requested compositor unavailable — falling back to auto-detect"
            ),
            None => tracing::info!(
                compositor = chosen.id(),
                "auto-detected compositor (client: auto)"
            ),
        }
        Ok((chosen, route))
    }
}

/// Live sessions, on either plane, that may stream a gamescope the host took over.
static LIVE_GAMESCOPE: AtomicUsize = AtomicUsize::new(0);

/// Whether any session holds a [`GamescopeHold`]: a held takeover is then streaming, not kept.
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux only"))]
pub(crate) fn gamescope_sessions_live() -> bool {
    LIVE_GAMESCOPE.load(Ordering::SeqCst) > 0
}

/// Whether a Steam title starts through the Steam of the host's managed Game Mode session.
/// Steam runs once per account: a gamescope spawned for the title closes that Steam and starts
/// another. Not beside another session, which may show the Game Mode session: the title would
/// start in its picture. `holds` says the asking session already has its [`GamescopeHold`].
#[cfg(target_os = "linux")]
pub(crate) fn game_mode_takes_steam_titles(holds: bool) -> bool {
    LIVE_GAMESCOPE.load(Ordering::SeqCst) <= usize::from(holds) && steam_in_managed_session()
}

/// One count in [`LIVE_GAMESCOPE`], taken before [`follow_live_session`] cancels a pending Game
/// Mode hand-back. The last hold dropped, on any path, schedules it again, and that session's
/// way of ending decides how soon.
pub(crate) struct GamescopeHold {
    life: Lifecycle,
    /// [`crate::vdisplay::slept`] when the session began.
    slept_at: std::time::Duration,
}

impl GamescopeHold {
    pub(crate) fn new(life: Lifecycle) -> Self {
        LIVE_GAMESCOPE.fetch_add(1, Ordering::SeqCst);
        GamescopeHold {
            life,
            slept_at: crate::vdisplay::slept(),
        }
    }
}

impl Drop for GamescopeHold {
    fn drop(&mut self) {
        // A `join` session still shows the owner's game after the owner leaves.
        if LIVE_GAMESCOPE.fetch_sub(1, Ordering::SeqCst) == 1 {
            crate::vdisplay::restore_managed_session(
                self.life.stopped_on_purpose(),
                crate::vdisplay::slept_since(self.slept_at),
            );
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::pick_compositor;
    use punktfunk_core::config::CompositorPref;

    /// The kind of session a connect finds live, in a test that runs in a process of its own.
    /// `None` reads the box.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    pub(crate) static LIVE: std::sync::Mutex<Option<crate::vdisplay::ActiveKind>> =
        std::sync::Mutex::new(None);

    /// How often the live session was read.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    pub(crate) static READS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    /// VR connects' aims that have ended.
    #[cfg(target_os = "linux")]
    pub(crate) static AIMS_ENDED: std::sync::atomic::AtomicU32 =
        std::sync::atomic::AtomicU32::new(0);

    /// Steam runs in the host's managed session, in a test that runs in a process of its own.
    #[cfg(target_os = "linux")]
    pub(crate) static STEAM_IN_MANAGED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn a_pin_at_a_dead_session_recovers_instead_of_retrying() {
        use super::pinned_at_a_dead_session as dead;
        use crate::vdisplay::{ActiveKind, Compositor::*};
        assert!(dead(true, Mutter, ActiveKind::None));
        assert!(dead(true, Kwin, ActiveKind::None));
        assert!(dead(true, Wlroots, ActiveKind::None));
        assert!(dead(true, Hyprland, ActiveKind::None));
        assert!(!dead(true, Mutter, ActiveKind::DesktopGnome));
        // Gamescope stands its own session up: pinning it on a headless box
        // is supported, not a dead session.
        assert!(!dead(true, Gamescope, ActiveKind::None));
        // Unpinned: the auto path already reaches `pick_compositor`'s `None`
        // arm via `compositor_for_kind(ActiveKind::None)`.
        assert!(!dead(false, Mutter, ActiveKind::None));
    }

    /// A launch keeps the gamescope it asks for, unless the operator pinned a compositor. A
    /// rebuild starts no title, so an app that Steam doesn't start asks for none there.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    #[test]
    fn an_operator_pin_outranks_a_launchs_own_gamescope() {
        use super::own_granted;
        use crate::vdisplay::OwnGamescope::*;
        for own in [Never, NotWithSteam, Always] {
            assert_eq!(own_granted(own, false, true), own, "a connect");
            assert_eq!(own_granted(own, true, true), Never, "{own:?} under a pin");
            assert_eq!(own_granted(own, true, false), Never, "{own:?} under a pin");
        }
        assert_eq!(own_granted(NotWithSteam, false, false), Never, "a rebuild");
        assert_eq!(own_granted(Always, false, false), Always, "a rebuild");
    }

    /// A desktop shows every app, so one that Steam doesn't start stays there. In Game Mode it
    /// goes where an operator's gamescope knob points, as every launch does.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_desktop_and_a_gamescope_knob_take_an_app_steam_does_not_start() {
        use crate::vdisplay::{ActiveKind, Compositor, GamescopeRoute, OwnGamescope};
        const TEST: &str = "a_desktop_and_a_gamescope_knob_take_an_app_steam_does_not_start";
        let home = tempfile::tempdir().expect("a home");
        let home = home.path().to_str().expect("a plain path");
        let vars = [
            ("HOME", home),
            ("XDG_RUNTIME_DIR", home),
            ("PUNKTFUNK_GAMESCOPE_ATTACH", "1"),
        ];
        if !crate::test_support::in_scratch_child_with(module_path!(), TEST, &vars) {
            return;
        }
        let route = |kind, own| {
            *LIVE.lock().unwrap() = Some(kind);
            super::resolve_compositor(CompositorPref::Auto, own, true, true).expect("a session")
        };
        let node = "auto".to_owned();
        let attach = Some(GamescopeRoute::Attach { node });
        for own in [OwnGamescope::Never, OwnGamescope::NotWithSteam] {
            let desktop = route(ActiveKind::DesktopKde, own);
            assert_eq!(desktop, (Compositor::Kwin, None), "{own:?}");
            let game_mode = route(ActiveKind::Gaming, own);
            assert_eq!(
                game_mode,
                (Compositor::Gamescope, attach.clone()),
                "{own:?}"
            );
        }
    }

    #[test]
    fn only_gamescope_survives_a_dead_session() {
        use crate::vdisplay::Compositor::*;
        assert!(!Gamescope.needs_live_session());
        for c in [Mutter, Kwin, Wlroots, Hyprland] {
            assert!(c.needs_live_session(), "{c:?} needs a live compositor");
        }
    }

    #[test]
    fn compositor_resolution_precedence() {
        use crate::vdisplay::Compositor::*;
        assert_eq!(
            pick_compositor(CompositorPref::Gamescope, &[Kwin, Gamescope], Some(Kwin)),
            Some(Gamescope)
        );
        assert_eq!(
            pick_compositor(CompositorPref::Mutter, &[Kwin, Gamescope], Some(Kwin)),
            Some(Kwin)
        );
        assert_eq!(
            pick_compositor(CompositorPref::Auto, &[Kwin, Gamescope], Some(Kwin)),
            Some(Kwin)
        );
        assert_eq!(
            pick_compositor(CompositorPref::Mutter, &[Gamescope], None),
            None
        );
        assert_eq!(
            pick_compositor(CompositorPref::Gamescope, &[Gamescope], None),
            Some(Gamescope)
        );
        // `Wlroots` pref is the family: resolve to whichever of sway/river
        // and Hyprland is the live session.
        assert_eq!(
            pick_compositor(
                CompositorPref::Hyprland,
                &[Hyprland, Gamescope],
                Some(Gamescope)
            ),
            Some(Hyprland)
        );
        assert_eq!(
            pick_compositor(CompositorPref::Windows, &[Kwin], Some(Kwin)),
            Some(Kwin)
        );
        assert_eq!(
            pick_compositor(CompositorPref::Wlroots, &[Hyprland], Some(Hyprland)),
            Some(Hyprland)
        );
        assert_eq!(
            pick_compositor(CompositorPref::Wlroots, &[Wlroots], Some(Wlroots)),
            Some(Wlroots)
        );
        assert_eq!(
            pick_compositor(CompositorPref::Wlroots, &[Hyprland], None),
            Some(Hyprland)
        );
    }

    /// Every Linux compositor routes input to a backend id the injector takes. The two crates
    /// cannot see each other, so only this test holds the pair together.
    #[cfg(target_os = "linux")]
    #[test]
    fn every_linux_compositor_names_an_input_backend_the_injector_knows() {
        for c in crate::vdisplay::Compositor::all() {
            let id = crate::vdisplay::input_backend_id(c);
            assert!(crate::inject::knows_backend_id(id), "{c:?} gives {id}");
        }
    }
}
