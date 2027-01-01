//! Headless gamescope virtual display: spawn or attach a nested compositor at the client's mode,
//! capture its PipeWire `Video/Source` node, inject through its EIS socket.
//!
//! Three routes, resolved per session by [`crate::resolve_gamescope_route`] and stored on
//! [`GamescopeDisplay`]. Never reread from the process env: a second connect would retarget
//! this instance between the decision and `create`. Dropping a spawned [`VirtualOutput`] kills
//! the process. Managed sessions live at host lifetime ([`Takeover`]); restore is this
//! module's job.
//!
//! Needs PipeWire + libei in gamescope, and a usable Vulkan device. Input: `inject/linux/libei.rs`.
//! Takeover: `design/gamemode-and-dedicated-sessions.md`.

use super::{AppKind, DisplayOwnership, Mode, VirtualDisplay, VirtualOutput};
use crate::gamescope_launch as launch;
use crate::topology_journal::TakeoverStep;
use anyhow::{anyhow, bail, ensure, Context, Result};
use punktfunk_core::quic::StartStage;
use std::process::Command;
use std::time::{Duration, Instant};

#[path = "gamescope/ahead.rs"]
mod ahead;
#[path = "gamescope/argv.rs"]
mod argv;
#[path = "gamescope/bind.rs"]
mod bind;
#[path = "gamescope/discovery.rs"]
mod discovery;
#[path = "gamescope/dropins.rs"]
mod dropins;
#[path = "gamescope/heads.rs"]
mod heads;
#[path = "gamescope/layout_sync.rs"]
mod layout_sync;
#[path = "gamescope/spawn.rs"]
mod spawn;
#[path = "gamescope/splash.rs"]
mod splash;
#[path = "gamescope/steam_launch.rs"]
mod steam_launch;
#[path = "gamescope/steam_start.rs"]
mod steam_start;
#[path = "gamescope/takeover.rs"]
mod takeover;
#[path = "gamescope/wsi.rs"]
mod wsi;
// One namespace across the split: the submodules `use super::*` and see each other through here.
pub(crate) use ahead::take_game_mode_ahead;
pub(crate) use argv::captured_pointer;
pub use argv::CapturedPointer;
pub(crate) use discovery::{
    display_presenting, foreign_gamescope_running, game_session_exited,
    gamescope_can_composite_cursor, gamescope_can_resize_game_mode, gamescope_can_resize_output,
    gamescope_captures_sdr10, gamescope_hdr_capable, gamescope_offers_tiled_capture,
    gamescope_offers_tiled_planar_capture, gamescope_planar_capture_in_vram,
    gamescope_resizes_under_a_stream, gamescope_runs_exact_rates, is_available, is_installed,
    release_left_on_screen, show_running_game, steam_appid_from_launch, steam_owns_desk,
    wait_for_steam_game_exit, xwayland_cursor_targets, SteamGameWatch,
};
pub use discovery::{HdrContent, HeldOnScreen};
pub(crate) use heads::list_monitors;
pub(crate) use spawn::log_silent_spawn;
pub use spawn::{logs, GpuNeedsReset, NoVulkanDriver};
pub(crate) use splash::run as splash_run;
pub use steam_launch::SteamStillRunning;
pub(crate) use steam_launch::{
    app_kind, flatpak_with_args, home_steam_pid, is_steam_launch, launch_into_session,
};
#[cfg(test)]
pub(crate) use takeover::hold_box_session;
pub(crate) use takeover::{
    box_left_idled_session, box_session_waits, cancel_pending_restore, cancel_restore_unless,
    held_takeover, managed_viewers, preflight_takeover_privilege, release_autologin_mask,
    release_takeover, restore_takeover_now, restore_takeover_on_startup,
    schedule_restore_tv_session, start_restore_worker, takeover_privilege_verdict, HeldTakeover,
};
use {argv::*, bind::*, discovery::*, dropins::*, spawn::*, steam_launch::*, takeover::*, wsi::*};

/// Per-session gamescope driver. Route, launch command, HDR, and isolation live on this instance
/// — a concurrent connect must not retarget them through the process env.
///
/// Managed: host-manage `gamescope-session-plus` / SteamOS at the client's mode.
/// Attach: capture + inject an already-running gamescope; no lifecycle ownership.
/// Spawn: bare headless gamescope running [`VirtualDisplay::set_launch_command`].
///
/// Operator env (`PUNKTFUNK_GAMESCOPE_{MANAGED,ATTACH,NODE,SESSION}`) feeds
/// `routing::operator_gamescope` once; it is never republished here.
#[derive(Default)]
pub struct GamescopeDisplay {
    /// Whose display this is. Set by `set_client_identity` before `create`, so the
    /// per-device topology (`design/web-console-overhaul.md` §6.1) can be resolved here.
    client_fp: Option<[u8; 32]>,
    /// The session's topology ([`VirtualDisplay::set_topology`]).
    topology: Option<crate::policy::Topology>,

    /// Bare-spawn command. Not the process-global `PUNKTFUNK_GAMESCOPE_APP`.
    cmd: Option<String>,
    /// Set before `create`. Gamescope cannot enable HDR live, so this is part of the reuse key.
    hdr: bool,
    /// `None` falls through to bare spawn. Must not be read from the process env.
    route: Option<crate::GamescopeRoute>,
    /// Bare-spawn only (`design/gamescope-multiuser.md`). Managed/attach stay shared-plane.
    isolation: Option<crate::SessionIsolation>,
    /// Exclusive darken-hold release, picked up by [`VirtualDisplay::take_topology_restore`].
    pending_restore: Option<Box<dyn FnOnce() + Send>>,
    /// This acquire spawned gamescope, so `cmd` is already its primary child. A keep-alive reuse
    /// leaves it `false` and the session must launch into the live compositor instead.
    spawned_nested_launch: bool,
    /// The last bare spawn runs an app that is not Steam ([`VirtualDisplay::ends_with_app`]).
    ends_with_app: bool,
    /// [`VirtualDisplay::set_game_kept`].
    game_kept: bool,
    /// `mode_conflict: join` admitted this session.
    join_live: bool,
    /// Seat key of the last bare spawn (`gamescope-N`), which names it for a joiner.
    join_name: Option<String>,
    /// [`VirtualDisplay::set_start_report`]; a managed launch reports through it.
    start_report: Option<crate::StartReport>,
}

/// Mode, HDR and GPU the managed session runs with. gamescope can change neither HDR nor the
/// GPU live, so an HDR ask on a session lit in SDR launches it again, as another GPU does. The
/// mode is one it can be moved to ([`session_node_at`]).
struct SessionState {
    width: u32,
    height: u32,
    refresh_hz: u32,
    hdr: bool,
    /// The render node this launch was pinned to.
    gpu: Option<std::path::PathBuf>,
    /// How this launch's Steam starts. Its wait runs out by itself once Steam is up. `None`
    /// for a session the host did not launch.
    steam: Option<std::sync::Arc<steam_start::SteamStart>>,
}

impl SessionState {
    /// Whether the session runs at `mode` and serves a stream that asks for `hdr`.
    fn matches(&self, mode: Mode, hdr: bool) -> bool {
        self.width == mode.width
            && self.height == mode.height
            && self.refresh_hz == mode.refresh_hz
            && self.serves(hdr)
    }

    /// A session lit in HDR serves an SDR stream too: gamescope's capture takes the range each
    /// stream asks for, and maps HDR content down for an SDR one.
    fn serves(&self, hdr: bool) -> bool {
        self.hdr || !hdr
    }

    /// Whether a connect asking for `hdr`, pinned to `gpu`, keeps this session: `Some`, with
    /// whether it runs at `mode` already. `None` has to launch it again.
    fn keeps(&self, mode: Mode, hdr: bool, gpu: Option<&std::path::Path>) -> Option<bool> {
        (self.serves(hdr) && self.gpu.as_deref() == gpu).then(|| self.matches(mode, hdr))
    }

    fn set_mode(&mut self, mode: Mode) {
        (self.width, self.height, self.refresh_hz) = (mode.width, mode.height, mode.refresh_hz);
    }
}

const SESSION_UNIT: &str = "punktfunk-gamescope";
const SESSION_PLUS_BIN: &str = "/usr/share/gamescope-session-plus/gamescope-session-plus";

/// Game Mode's crash counters: a line per run that ends inside 60 s. [`SESSION_PLUS_BIN`]
/// re-bootstraps Steam and switches to desktop at five; SteamOS's `steam-short-session-tracker`
/// moves `~/.steam` aside at three. A run the host ends or restarts is never Steam failing.
const SHORT_SESSION_TRACKERS: [&str; 2] = [
    "/tmp/chimeraos-short-session-tracker",
    "/tmp/steamos-short-session-tracker",
];

fn forget_host_short_sessions() {
    for tracker in SHORT_SESSION_TRACKERS {
        let _ = std::fs::remove_file(tracker);
    }
}

/// `systemctl --user <verb> <unit>` on a Game Mode unit, as the host. Its stop counts a Steam under
/// 60 s old and its start acts on the count, so the counters are cleared on both sides.
fn host_session_verb(verb: &str, unit: &str) {
    forget_host_short_sessions();
    systemctl_user(&[verb, unit]);
    forget_host_short_sessions();
}

/// Steam's reboot / power-off requests, which [`SESSION_PLUS_BIN`] honours only after Steam exits.
/// A run the host kills first leaves them behind, and the box's next Game Mode exit would obey.
const POWER_SENTINELS: [&str; 2] = [
    "/tmp/steamos-reboot-sentinel",
    "/tmp/steamos-shutdown-sentinel",
];

/// SteamOS session launcher (not Bazzite session-plus). `gamescope-session.service` execs
/// gamescope with hardcoded panel args. PATH-shim to `--backend headless -W <client> …` so
/// Steam starts inside that headless compositor.
const STEAMOS_SESSION_BIN: &str = "/usr/lib/steamos/gamescope-session";
const STEAMOS_SESSION_TARGET: &str = "gamescope-session.target";
/// The unit under [`STEAMOS_SESSION_TARGET`] whose cgroup holds SteamOS's gamescope.
const STEAMOS_SESSION_UNIT: &str = "gamescope-session.service";
/// The unit under [`STEAMOS_SESSION_TARGET`] that runs SteamOS's Steam. The target upholds it:
/// stopped or exited, systemd starts it again at once.
const STEAMOS_STEAM_UNIT: &str = "steam-launcher.service";

impl GamescopeDisplay {
    pub fn new() -> Result<Self> {
        Ok(GamescopeDisplay::default())
    }
}

impl VirtualDisplay for GamescopeDisplay {
    /// The trait calls this before every `create`, which is what lets the per-device
    /// topology be resolved from inside it (§6.1).
    fn set_client_identity(&mut self, fingerprint: Option<[u8; 32]>) {
        self.client_fp = fingerprint;
    }

    fn set_topology(&mut self, topology: Option<crate::policy::Topology>) {
        self.topology = topology;
    }

    fn kind(&self) -> crate::DisplayKind {
        crate::DisplayKind::Own(crate::Compositor::Gamescope)
    }

    fn set_launch_command(&mut self, cmd: Option<String>) {
        self.cmd = cmd;
    }

    fn set_hdr(&mut self, on: bool) {
        self.hdr = on;
    }

    fn hdr(&self) -> bool {
        // Reuse key: a kept SDR spawn has no HDR flags; handing it to HDR would negotiate PQ over SDR.
        self.hdr
    }

    fn set_gamescope_route(&mut self, route: Option<crate::GamescopeRoute>) {
        self.route = route;
    }

    fn set_start_report(&mut self, report: Option<crate::StartReport>) {
        self.start_report = report;
    }

    fn set_session_isolation(&mut self, iso: Option<crate::SessionIsolation>) {
        self.isolation = iso;
    }

    fn isolation_key(&self) -> Option<String> {
        // Reuse key: a kept isolated spawn has this session's relay and Pulse env baked in.
        self.isolation.as_ref().map(crate::SessionIsolation::key)
    }

    fn take_topology_restore(&mut self) -> Option<Box<dyn FnOnce() + Send>> {
        // Every spawn is its own group; cross-session ordering is `panel_dpms`'s refcount, not the group float.
        self.pending_restore.take()
    }

    fn retopology(
        &mut self,
        held: Option<Box<dyn FnOnce() + Send>>,
    ) -> Option<Box<dyn FnOnce() + Send>> {
        match (self.exclusive(), held) {
            (true, None) => Some(darken_for_stream()),
            (true, held) => held,
            (false, held) => {
                held.into_iter().for_each(|restore| restore());
                None
            }
        }
    }

    /// A dead host's takeover step, from `topology_journal::reclaim`: adopted, not run here.
    /// Never reached through `apply`: the takeover hands the registry no seqs.
    fn undo(&mut self, undo: &crate::topology_journal::Undo) -> Result<()> {
        adopt(undo)
    }

    fn ownership(&self) -> DisplayOwnership {
        // Must agree with what `create` does with the same route — not [`crate::launch_is_nested`],
        // which is `false` for `None`. `None` falls through to bare spawn. A managed route that
        // degrades to attach reports `External`; neither is pooled.
        match self.route {
            Some(crate::GamescopeRoute::Managed { .. }) => DisplayOwnership::SessionManaged,
            Some(crate::GamescopeRoute::Attach { .. }) => DisplayOwnership::External,
            Some(crate::GamescopeRoute::Spawn) | None => DisplayOwnership::Spawned,
        }
    }

    fn nested_launch_started(&self) -> bool {
        self.spawned_nested_launch
    }

    fn ends_with_app(&self) -> bool {
        self.ends_with_app
    }

    fn set_game_kept(&mut self, on: bool) {
        self.game_kept = on;
    }

    fn launches(&self) -> Option<AppKind> {
        // Not `PUNKTFUNK_GAMESCOPE_APP`: a request with no launch goes back to what is kept.
        let cmd = self.cmd.as_deref().filter(|cmd| !cmd.trim().is_empty())?;
        (!self.game_kept).then(|| AppKind::of(cmd))
    }

    fn made_for(&self) -> AppKind {
        // As `spawn` decides it, for the same app.
        let app = resolved_spawn_app(self.cmd.as_deref());
        app.map_or(AppKind::Other, |app| AppKind::of(&app))
    }

    fn hold_through_create(&self) -> Option<std::sync::Arc<dyn Send + Sync>> {
        Some(DesktopSteamAway::held()?)
    }

    fn managed_range(&self, mode: Mode) -> Option<bool> {
        if !matches!(self.route, Some(crate::GamescopeRoute::Managed { .. })) {
            return None;
        }
        // Asked before the lock: the first ask runs `gamescope --version`.
        let moves = gamescope_can_resize_game_mode() && managed_viewers() == 0;
        let t = takeover();
        let session = t.managed.as_ref();
        Some(session.filter(|s| moves || s.matches(mode, s.hdr))?.hdr)
    }

    fn first_frame_wait(&self) -> Option<Duration> {
        // A bare spawn paints its splash at once; only a managed session waits on Steam.
        if !matches!(self.route, Some(crate::GamescopeRoute::Managed { .. })) {
            return None;
        }
        let steam = takeover().managed.as_ref()?.steam.clone()?;
        steam.first_frame_wait()
    }

    fn sole_instance(&self) -> bool {
        // Bare spawn only; managed/attach do not own the socket name. A second spawn is what
        // breaks the `gamescope-N` lock and Steam.
        self.ownership() == DisplayOwnership::Spawned
    }

    fn kept_display_alive(&mut self, node_id: u32, _output_name: Option<&str>) -> bool {
        // Nested gamescope dies with its game. `false` makes the registry recreate instead of a ~10 s
        // first-frame retry on a dead node.
        gamescope_node_present(node_id)
    }

    fn can_resize_kept(&self) -> bool {
        // Only a spawn of ours owns the seat whose atom we set.
        self.ownership() == DisplayOwnership::Spawned && gamescope_can_resize_output()
    }

    /// The glass is not a reuse key: a running gamescope takes another size.
    fn resize_kept(&mut self, seat: Option<&str>, screen: &crate::Screen) -> bool {
        if !self.can_resize_kept() {
            return false;
        }
        stop_unwatched_session();
        move_spawned(seat, screen)
    }

    fn rejoin_kept(&mut self, seat: Option<&str>, screen: &crate::Screen) {
        stop_unwatched_session();
        set_output_size(seat, screen.glass().picture);
    }

    fn resize_live(&mut self, seat: Option<&str>, screen: &crate::Screen) -> Option<u32> {
        match self.ownership() {
            // A kept Game Mode session beside the stream stays: only a connect stops it.
            DisplayOwnership::Spawned => {
                move_spawned(seat, screen).then(|| session_mhz(screen.mode()))
            }
            DisplayOwnership::SessionManaged => resize_streamed_session(screen),
            _ => None,
        }
    }

    fn set_join_live(&mut self, on: bool) {
        self.join_live = on;
    }

    fn join_live(&self) -> bool {
        self.join_live
    }

    fn last_join_name(&self) -> Option<crate::backend::JoinName> {
        self.join_name
            .clone()
            .map(|n| std::sync::Arc::new(std::sync::OnceLock::from(n)))
    }

    /// Gamescope publishes one PipeWire stream per spawn, so a joiner is its second consumer.
    fn join_cast(
        &mut self,
        _name: &str,
        node_id: u32,
    ) -> Result<Option<crate::backend::SessionCast>> {
        let cast = (node_id, None, Box::new(()) as Box<dyn Send>);
        Ok(Some(crate::backend::SessionCast::Live(cast)))
    }

    fn create(&mut self, screen: &crate::Screen) -> Result<VirtualOutput> {
        let (mode, mm) = (screen.mode(), screen.glass().picture);
        // Sampled once so managed hold, exclusive session-free, and spawn darken cannot disagree.
        let exclusive = self.exclusive();
        // This session's route — never the process env, or a second connect retargets this one.
        let route = self.route.clone();
        launch_tracked(|| match route {
            Some(crate::GamescopeRoute::Managed { client }) => {
                // A joiner shares the running session. Relaunching it at another mode or HDR
                // would end the owner's stream.
                if self.join_live && !managed_session_matches(mode, self.hdr) {
                    bail!(
                        "join the running gamescope session: it runs at another mode or HDR, \
                         and relaunching it would end the owner's stream"
                    );
                }
                let report = self.start_report.as_ref();
                let out = create_managed_session(&client, mode, self.hdr, mm, report, false)?;
                // A joiner looks at a session sized for its owner's screen.
                if !self.join_live {
                    takeover().owner = self.client_fp;
                    tell_box_session_size(mm);
                    ahead::remember_session();
                }
                // Idling autologin leaves the CRTC configured. The hold cannot ride
                // `pending_restore`: this route is `SessionManaged`, so the registry never picks
                // it up. Release is [`do_restore_tv_session`].
                managed_darken_acquire(exclusive);
                Ok(out)
            }
            Some(crate::GamescopeRoute::Attach { node }) => {
                let out = create_attach(&node, mode, self.hdr, mm)?;
                // A node the operator named is not ours to describe.
                if !self.join_live && attaches_box_session(&node) {
                    tell_box_session_size(mm);
                }
                Ok(out)
            }
            // No resolver on this path: bare spawn, the ladder default.
            Some(crate::GamescopeRoute::Spawn) | None => self.create_spawn(mode, mm, exclusive),
        })
    }
}

/// What a spawned display lives on: its gamescope, then its hold on the sink and mic the apps
/// inside have streams open on. In that order, so the apps end before the display does.
fn keepalive(proc: GamescopeProc, audio: Option<crate::DisplayAudio>) -> Box<dyn Send> {
    Box::new((proc, audio))
}

/// Hold the box's monitors dark for one spawned display, until the returned release runs.
fn darken_for_stream() -> Box<dyn FnOnce() + Send> {
    crate::panel_dpms::acquire_stream_darken();
    Box::new(crate::panel_dpms::release_stream_darken)
}

impl GamescopeDisplay {
    fn exclusive(&self) -> bool {
        crate::create_topology(self.topology, self.client_fp) == crate::policy::Topology::Exclusive
    }

    /// Bare headless gamescope at `mode`, running [`VirtualDisplay::set_launch_command`], told
    /// the picture is `mm` large on the client's glass. The output owns the process.
    /// `exclusive` is the topology `create` sampled. Our held managed session stops first
    /// ([`stop_unwatched_session`]), which also frees Steam's one instance.
    fn create_spawn(
        &mut self,
        mode: Mode,
        mm: Option<(u16, u16)>,
        exclusive: bool,
    ) -> Result<VirtualOutput> {
        // Diagnostic only: warns on known-deadlock-prone versions.
        check_gamescope_version();
        stop_unwatched_session();
        // Resolve once before the gate and hand the same answer to [`spawn`]. Gating on `self.cmd`
        // alone while spawn fell back to `PUNKTFUNK_GAMESCOPE_APP` would start Steam with no instance
        // free.
        let app = resolved_spawn_app(self.cmd.as_deref());
        let steam = app.as_deref().is_some_and(is_steam_launch);
        // A spawn with no app runs a placeholder; Steam outlives the games it runs.
        self.ends_with_app = app.is_some() && !steam;
        // The spawn's teardown drops it, or this function when nothing spawns.
        let mut desktop_steam = None;
        if steam {
            // No attach degrade here: a box without takeover privilege fails with the actionable error.
            stop_autologin_sessions(None, STEAM_SHUTDOWN_WAIT)
                .context("dedicated Steam launch needs the box's gaming session freed")?;
            idle_steamos_steam(None)
                .context("dedicated Steam launch needs SteamOS's Game Mode Steam freed")?;
            // A gamescope kept for another profile's game holds the instance too. It ends first,
            // so that any Steam left is the desktop's.
            end_kept_steam();
            // Desktop Steam holds the instance too; autologin stop cannot see it.
            let report = self.start_report.as_ref();
            desktop_steam = if free_desktop_steam(report)? {
                say(report, StartStage::StartingSteam);
                Some(DesktopSteamAway::begin())
            } else {
                DesktopSteamAway::held()
            };
        } else if free_box_session_for_exclusive(steam, exclusive) {
            // Best-effort: on Game Mode the autologin session is DRM master, so Exclusive needs it
            // gone. A refusal costs the dark screen, not the game.
            if let Err(why) = stop_autologin_sessions(None, STEAM_SHUTDOWN_WAIT) {
                tracing::warn!(
                    %why,
                    "exclusive topology: could not free the box's gaming session, so its own \
                     display keeps whatever it is showing for this stream"
                );
            }
        }
        let inst = SPAWN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let log = spawn_log_path(inst);
        // The apps' sink exists before they start: WirePlumber 0.4 leaves a stream pinned to a
        // sink that appears later on the box's output.
        let audio = self
            .isolation
            .as_ref()
            .and_then(|i| i.audio.as_ref())
            .map(crate::AudioHold::display_starts);
        // The rule the handshake chose the encoder's GPU by, so both land on one GPU.
        let gpu = pf_gpu::session::session_gpu(true);
        let child = spawn(
            gpu.as_ref(),
            mode,
            app,
            inst,
            self.hdr,
            mm,
            self.isolation.as_ref(),
        )?;
        let mut proc = GamescopeProc {
            child,
            desktop_steam,
            log: log.clone(),
            relay: self
                .isolation
                .as_ref()
                .map(|i| i.ei_relay.clone())
                .unwrap_or_else(ei_socket_file),
            steam_home: steam
                .then(|| std::env::var_os("HOME").map(std::path::PathBuf::from))
                .flatten(),
            steam_dir: steam.then(|| steam_runtime_dir(inst)),
            started: Instant::now(),
        };
        // A gamescope that exits ends the wait at once. Dropping `proc` logs the tail of
        // gamescope's own log; a box with no Vulkan driver or a GPU that refuses devices gets its
        // own error, which no retry follows.
        let Some(node_id) = wait_for_node(Duration::from_secs(15), &log, &mut proc.child) else {
            if NoVulkanDriver::ended(&log) {
                return Err(NoVulkanDriver.into());
            }
            if GpuNeedsReset::ended(&log) {
                return Err(GpuNeedsReset.into());
            }
            bail!(
                "gamescope published no PipeWire node within 15s (or exited first) — it may \
                 have failed to start, or headless capture may be unsupported on this \
                 GPU/driver; the tail of its log just above says which"
            );
        };
        tracing::info!(
            node_id,
            w = mode.width,
            h = mode.height,
            hz = mode.refresh_hz,
            "gamescope virtual output ready"
        );
        // After spawn succeeds, so a failed create never blanks the screen. Refcounted in
        // `panel_dpms`: every spawn is its own group, so a group-float would re-light when the
        // first of two concurrent spawns ends. What turns them off depends on the
        // desktop: a stand-in output on KWin, DPMS elsewhere.
        if exclusive {
            self.pending_restore = Some(darken_for_stream());
        }
        self.spawned_nested_launch = true;
        let pid = proc.child.id();
        // From the same log `wait_for_node` just read. `None` only if gamescope changed the line;
        // every discovery then falls back to unscoped.
        let seat = wayland_name_from_log(&log);
        proc.list(seat.clone());
        let mut out = VirtualOutput::owned(
            node_id,
            Some((mode.width, mode.height, mode.refresh_hz)),
            keepalive(proc, audio),
        );
        out.refresh_mhz = Some(session_mhz(mode));
        out.ownership = DisplayOwnership::Spawned;
        out.seat = seat;
        out.pid = Some(pid);
        out.gpu = gpu.map(|g| g.node().to_path_buf());
        self.join_name = out.seat.clone();
        tracing::info!(
            node_id,
            seat = out.seat.as_deref().unwrap_or("-"),
            "gamescope: seat key"
        );
        Ok(out)
    }
}

/// Whether an attach to `node` is to the box's own session, which the host may re-mode.
fn attaches_box_session(node: &str) -> bool {
    node.trim().eq_ignore_ascii_case("auto")
}

/// Tell the box's Game Mode session the size its picture has on the client's screen. A session
/// the host just launched has it from its flags; one reused at its mode does not. A session
/// on a real display keeps that display's size.
fn tell_box_session_size(mm: Option<(u16, u16)>) {
    set_output_size(seat_in(Scope::Box).as_deref(), mm);
}

/// Capture + inject an already-running gamescope; no lifecycle ownership. `auto` is the box's own
/// session, set to `mode` first and told `mm`, the client's screen size.
fn create_attach(
    node: &str,
    mode: Mode,
    hdr: bool,
    mm: Option<(u16, u16)>,
) -> Result<VirtualOutput> {
    let auto = attaches_box_session(node);
    let node_id: u32 = if auto {
        // Headless box: game-mode resolution is ours. Skip and the client gets the box default.
        ensure_box_gamescope_mode(mode, hdr, mm)?
    } else {
        node.parse()
            .context("PUNKTFUNK_GAMESCOPE_NODE must be a node id or 'auto'")?
    };
    Ok(attach_output(node_id, mode, auto))
}

/// The output of an attach to `node_id`. `own`: the node is the box's session, so a head it
/// lights sets the stream's mode; the client's `mode` stands only for a headless re-mode or an
/// operator-named node. Attach mirrors a gamescope that may be lighting the panel: darkening
/// it would darken the picture streamed, so Exclusive cannot be served on this route.
fn attach_output(node_id: u32, mode: Mode, own: bool) -> VirtualOutput {
    point_injector_at_eis(Scope::Box);
    let (w, h, hz) =
        own.then(heads::own_mode)
            .flatten()
            .unwrap_or((mode.width, mode.height, mode.refresh_hz));
    tracing::info!(
        node_id,
        w,
        h,
        hz,
        "gamescope: attaching to existing PipeWire node"
    );
    VirtualOutput {
        node_id,
        remote_fd: None,
        preferred_mode: Some((w, h, hz)),
        // Somebody else's gamescope: it runs the whole rate it was started at.
        refresh_mhz: Some(hz.saturating_mul(1000)),
        keepalive: Box::new(()),
        ownership: DisplayOwnership::External,
        reused_gen: None,
        pool_gen: None,
        expect_exact_dims: false,
        output_name: None, // EIS seat, not a wlr virtual pointer to aim by name
        input_output: None,
        seat: None,
        pid: None,
        gpu: None,
        deferred_cast: None,
    }
}

/// Report `stage`, which has no percent, through `report`.
fn say(report: Option<&crate::StartReport>, stage: StartStage) {
    if let Some(report) = report {
        report(punktfunk_core::quic::StartStatus {
            stage,
            percent: None,
        });
    }
}

/// Host-managed session at the client's mode, state in [`Takeover::managed`]. A live session on
/// this GPU that serves the HDR ask is reused, moved to the mode first when it runs at another
/// ([`session_node_at`]); anything else relaunches. A launch is told `mm`, the client's screen
/// size; another size alone never relaunches. `untaken_only` is the host's own start ahead of a
/// connect ([`ahead`]): it stands down once anything holds the box.
fn create_managed_session(
    client: &str,
    mode: Mode,
    hdr: bool,
    mm: Option<(u16, u16)>,
    report: Option<&crate::StartReport>,
    untaken_only: bool,
) -> Result<VirtualOutput> {
    // Not a bare clear: cancel also waits out a restore that already popped (`keep_alive=off` is
    // 0 s debounce).
    cancel_pending_restore();
    if steamos_session_present() {
        return create_managed_session_steamos(mode, hdr, mm, report, untaken_only);
    }
    // Gated on the idled takeover, not an adopted DM stop: live takeovers leave the DM up, and the
    // idle drop-in is what armed this. Skip and capture loss relaunches game mode over the booting
    // desktop.
    if takeover_idled() && session_select_requested() {
        // Consume an adopted DM stop exactly once; a live takeover has none.
        honor_session_select_switch(take_adopted_dm());
        return Err(anyhow!(
            "the user switched the box to the desktop session — the box's own game mode is handed \
             back; re-detection follows the desktop compositor as it comes up"
        ));
    }
    // While the selected desktop boots, a managed relaunch wins the race (gamescope+Steam start
    // faster than KWin). A live autologin unit supersedes: the user already switched back.
    let honor_pending = takeover()
        .switch_honored_at
        .is_some_and(|t| t.elapsed() < SWITCH_HONOR_GRACE);
    if honor_pending {
        if running_autologin_gamescope_unit().is_some() {
            takeover().switch_honored_at = None;
        } else {
            return Err(anyhow!(
                "waiting for the desktop session the user selected — refusing to relaunch game \
                 mode (re-detection follows the desktop once it's up)"
            ));
        }
    }
    // Never stop/relaunch here: post-capture-loss session detection can be stale.
    if crate::rebuild_probe_active() {
        // Not held across `pw-dump` / file write — that pins the restore worker.
        if managed_session_matches(mode, hdr) {
            if let Some(node_id) = find_gamescope_node(Scope::Unit(SESSION_UNIT)) {
                point_injector_at_eis(Scope::Unit(SESSION_UNIT));
                tracing::info!(
                    node_id,
                    "gamescope session: attach-only probe reusing live node"
                );
                return Ok(managed_output(node_id, mode));
            }
        }
        return Err(anyhow!(
            "gamescope session has no attachable live node — attach-only rebuild probe refuses \
             to stop/relaunch box sessions (re-detection follows the live session)"
        ));
    }
    // One takeover at a time, from the step that asks the box's Steam to quit: a second connect
    // re-tests after the first records. Not the takeover lock, which a launch held for ~90 s
    // would keep from the shutdown restore past `native.rs`'s `SHUTDOWN_RESTORE_GRACE`.
    let launching = Launching::begin();
    let _ahead = ahead::Start::begin(untaken_only)?;
    // Autologin holds Steam and renders the TV's native mode. No privilege to stop the DM →
    // degrade to attach rather than destabilize the seat.
    let steam_wait = if untaken_only {
        ahead::STEAM_WAIT
    } else {
        STEAM_SHUTDOWN_WAIT
    };
    if let Err(e) = stop_autologin_sessions(report, steam_wait) {
        // The host's own start has no stream to mirror the box's session for.
        if untaken_only {
            return Err(e);
        }
        // The attach route starts no session of ours.
        drop(launching);
        tracing::warn!(
            error = %format!("{e:#}"),
            "gamescope: managed takeover unavailable — degrading to ATTACH (mirroring the box's \
             own game-mode session)"
        );
        let node_id = ensure_box_gamescope_mode(mode, hdr, mm)?;
        return Ok(attach_output(node_id, mode, true));
    }
    // First, so that any Steam left is the desktop's.
    free_spawned_steam()?;
    // Desktop Steam also holds the instance; SESSION_UNIT's own Steam is exempt via cgroup.
    free_desktop_steam(report)?;
    // The rule the handshake chose the encoder's GPU by, so both land on one GPU.
    let gpu = pf_gpu::session::session_gpu(true);
    let pin = gpu.as_ref().map(|g| g.node());
    // Decide under the lock, act outside it.
    let kept = {
        let mut t = takeover();
        let kept = (t.managed.as_ref()).and_then(|s| s.keeps(mode, hdr, pin));
        // An HDR ask on an SDR session, or another GPU: drop the tracked session so a concurrent
        // restore does not read it as live.
        // During launch a session that stole nothing is invisible to `takeover_live`; holding the
        // guard instead pins shutdown restore. Failure arms a restore; success re-records.
        if kept.is_none() {
            t.managed = None;
        }
        kept
    };
    if let Some(at_mode) = kept {
        if let Some(node_id) = session_node_at(SESSION_UNIT, mode, mm, at_mode) {
            point_injector_at_eis(Scope::Unit(SESSION_UNIT));
            tracing::info!(
                node_id,
                w = mode.width,
                h = mode.height,
                hz = mode.refresh_hz,
                moved = !at_mode,
                "gamescope session: reusing the running session (no Steam restart)"
            );
            return Ok(managed_output(node_id, mode));
        }
        if at_mode {
            tracing::warn!("gamescope session: tracked session has no live node — relaunching");
        }
        takeover().managed = None;
    }
    takeover().owe_once(TakeoverStep::StopSession);
    if session_unit_running() {
        say(report, StartStage::ClosingSteam);
    }
    let steam = steam_start::SteamStart::watch(report.cloned());
    // Holding nothing: `launch_session` stops the old unit first, so discovery sees one node.
    let node_id = match launch_session(client, SESSION_UNIT, gpu.as_ref(), mode, hdr, mm) {
        Ok(id) => id,
        Err(e) => {
            if !session_unit_running() {
                takeover().settle(|s| matches!(s, TakeoverStep::StopSession));
            }
            // No session came up, and the old one was stopped first: hand the box back.
            hand_back_after_failed_launch();
            return Err(e);
        }
    };
    // Only a write from inside this session should read as a switch, not the one that led here.
    record_session_select_baseline();
    point_injector_at_eis(Scope::Unit(SESSION_UNIT));
    steam.launched();
    takeover().managed = Some(SessionState {
        width: mode.width,
        height: mode.height,
        refresh_hz: mode.refresh_hz,
        hdr,
        gpu: pin.map(Into::into),
        steam: Some(steam),
    });
    tracing::info!(
        node_id,
        w = mode.width,
        h = mode.height,
        hz = mode.refresh_hz,
        "gamescope session: launched gamescope-session-plus at the client's mode"
    );
    Ok(managed_output(node_id, mode))
}

/// The node of the running session in `unit`, once that session runs at `mode`. One at another
/// mode is moved there and recorded so, unless a stream shows it: its capture would change size
/// under it. `None` leaves the caller its relaunch.
fn session_node_at(unit: &str, mode: Mode, mm: Option<(u16, u16)>, at_mode: bool) -> Option<u32> {
    if !at_mode && (managed_viewers() > 0 || !move_session(unit, mode, mm)) {
        return None;
    }
    find_gamescope_node(Scope::Unit(unit))
}

/// Move the spawned gamescope on `seat` to `screen`'s mode. `false`: it stays at its mode.
fn move_spawned(seat: Option<&str>, screen: &crate::Screen) -> bool {
    // The size first, so Steam fits its interface to the new mode on the new screen.
    set_output_size(seat, screen.glass().picture);
    resize_kept_output(seat, screen.mode())
}

/// Move the running session in `unit` to `mode` on a screen of `mm`, and record it so.
/// `false`: it stays at its mode.
fn move_session(unit: &str, mode: Mode, mm: Option<(u16, u16)>) -> bool {
    if !gamescope_can_resize_game_mode() {
        return false;
    }
    let seat = seat_in(Scope::Unit(unit));
    // The size first, so Steam fits its interface to the new mode on the new screen.
    set_output_size(seat.as_deref(), mm);
    // Whole hertz, as the session's launch gives the rate.
    let whole = Mode {
        refresh_mhz: 0,
        ..mode
    };
    if !resize_kept_output(seat.as_deref(), whole) {
        tracing::warn!("gamescope session: the running session did not take the client's mode");
        return false;
    }
    if let Some(session) = takeover().managed.as_mut() {
        session.set_mode(mode);
    }
    true
}

/// [`VirtualDisplay::resize_live`] for the managed session: moved while one stream shows it and
/// no connect is launching or joining it. A managed route that fell back to an attach has no
/// session of ours to move.
fn resize_streamed_session(screen: &crate::Screen) -> Option<u32> {
    let _launching = Launching::try_begin()?;
    let lit = takeover().managed.as_ref()?.hdr;
    if managed_viewers() != 1 {
        return None;
    }
    let steamos = steamos_session_present();
    let unit = match steamos {
        true => STEAMOS_SESSION_UNIT,
        false => SESSION_UNIT,
    };
    let (mode, mm) = (screen.mode(), screen.glass().picture);
    if !move_session(unit, mode, mm) {
        return None;
    }
    if steamos {
        name_steamos_mode(pf_gpu::session::session_gpu(true).as_ref(), mode, lit, mm);
    }
    // The pointer's scale is the output's size.
    point_injector_at_eis(Scope::Unit(unit));
    Some(mode.refresh_hz.saturating_mul(1000))
}

/// Whether the tracked managed session runs at `mode` and serves an `hdr` ask, so a `join`
/// session can share it.
fn managed_session_matches(mode: Mode, hdr: bool) -> bool {
    takeover()
        .managed
        .as_ref()
        .is_some_and(|s| s.matches(mode, hdr))
}

/// Box-level session: restore is this module's (`schedule_restore_tv_session`), so
/// [`DisplayOwnership::SessionManaged`] — the registry does not pool it. Its keepalive counts
/// the session as a [`ManagedViewer`].
fn managed_output(node_id: u32, mode: Mode) -> VirtualOutput {
    VirtualOutput {
        node_id,
        remote_fd: None,
        preferred_mode: Some((mode.width, mode.height, mode.refresh_hz)),
        // The session's own launcher starts gamescope, with `-r` in whole hertz.
        refresh_mhz: Some(mode.refresh_hz.saturating_mul(1000)),
        keepalive: Box::new(ManagedViewer::new()),
        ownership: DisplayOwnership::SessionManaged,
        reused_gen: None,
        pool_gen: None,
        expect_exact_dims: false,
        output_name: None, // EIS seat, not a wlr virtual pointer to aim by name
        input_output: None,
        seat: None,
        pid: None,
        gpu: None,
        deferred_cast: None,
    }
}

/// SteamOS launcher present and Bazzite session-plus not: PATH-shim the Deck session, don't spawn
/// a separate unit.
pub(crate) fn steamos_session_present() -> bool {
    std::path::Path::new(STEAMOS_SESSION_BIN).exists()
        && !std::path::Path::new(SESSION_PLUS_BIN).exists()
}

/// Ladder defaults to managed only when this is true; otherwise bare-spawn, not a missing-script bail.
pub fn managed_session_available() -> bool {
    std::path::Path::new(SESSION_PLUS_BIN).exists()
        || std::path::Path::new(STEAMOS_SESSION_BIN).exists()
}

/// In-memory `systemctl is-active` budget. Callers must time out into the safe answer (assume
/// active / keep looping). 300 ms is a manager-state read, not a D-Bus spawn.
const UNIT_STATE_BUDGET: Duration = Duration::from_millis(300);

/// Enumeration / linger write: walks loaded units and may go through polkit.
const UNIT_QUERY_BUDGET: Duration = Duration::from_secs(5);

/// User-manager lifecycle verb. Stop jobs wait on teardown; unbounded they pin the stream thread.
const UNIT_VERB_BUDGET: Duration = Duration::from_secs(10);

/// System-bus DM verb / session-switch helper. A premature kill abandons a half-done takeover;
/// timeout falls through to the pkexec helper.
const DM_VERB_BUDGET: Duration = Duration::from_secs(30);

/// Status-blind `systemctl --user` (callers fire-and-forget) but not time-blind: a wedged manager
/// must not pin the stream thread.
pub(crate) fn systemctl_user(args: &[&str]) {
    let _ = crate::proc::status_within(
        Command::new("systemctl").arg("--user").args(args),
        UNIT_VERB_BUDGET,
    );
}

/// SteamOS's session deletes the oldest installed games on every start while home has under
/// 500 MiB free. A takeover starts it twice, so it needs this much headroom.
const STEAMOS_MIN_FREE_MIB: u64 = 600;

fn refuse_low_disk_restart() -> Result<()> {
    match home_free_mib() {
        Some(free) if free < STEAMOS_MIN_FREE_MIB => bail!(
            "refusing the SteamOS takeover: home has {free} MiB free, and its Game Mode deletes \
             installed games on start to get back to 500 MiB"
        ),
        _ => Ok(()),
    }
}

fn home_free_mib() -> Option<u64> {
    use std::os::unix::ffi::OsStringExt;
    let home = std::ffi::CString::new(std::env::var_os("HOME")?.into_vec()).ok()?;
    // SAFETY: all-zero is a valid `statvfs`; the call only writes through the out-pointer.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `home` is NUL-terminated and outlives the call; `st` is a live out-pointer.
    if unsafe { libc::statvfs(home.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some(st.f_bavail as u64 * st.f_frsize as u64 / (1024 * 1024))
}

/// SteamOS: PATH-shim + drop-in, restart `gamescope-session.target`. Restart kills any prior
/// gamescope, so discovery sees one node. A live session on this GPU that serves the HDR ask is
/// reused, moved to the mode first when it runs at another ([`session_node_at`]).
fn create_managed_session_steamos(
    mode: Mode,
    hdr: bool,
    mm: Option<(u16, u16)>,
    report: Option<&crate::StartReport>,
    untaken_only: bool,
) -> Result<VirtualOutput> {
    // One launch at a time, through the restart and the node wait: a second connect that
    // restarted the target meanwhile would kill this session and hand its own node to this wait.
    // The session-plus path takes the same guard.
    let _launching = Launching::begin();
    let _ahead = ahead::Start::begin(untaken_only)?;
    // The rule the handshake chose the encoder's GPU by, so both land on one GPU.
    let gpu = pf_gpu::session::session_gpu(true);
    let pin = gpu.as_ref().map(|g| g.node());
    let kept = (takeover().managed.as_ref()).and_then(|s| Some((s.keeps(mode, hdr, pin)?, s.hdr)));
    if let Some((at_mode, lit)) = kept {
        // Not under the lock: a move waits on the compositor.
        if let Some(node_id) = session_node_at(STEAMOS_SESSION_UNIT, mode, mm, at_mode) {
            if !at_mode {
                // The range the session is lit in, which an SDR ask does not name.
                name_steamos_mode(gpu.as_ref(), mode, lit, mm);
            }
            point_injector_at_eis(Scope::Unit(STEAMOS_SESSION_UNIT));
            tracing::info!(
                node_id,
                w = mode.width,
                h = mode.height,
                hz = mode.refresh_hz,
                moved = !at_mode,
                "gamescope (SteamOS): reusing the headless session (no Steam restart)"
            );
            return Ok(managed_output(node_id, mode));
        }
        // No live node, or the session stays at its mode: fall through to a clean restart.
        takeover().managed = None;
    }
    // Reuse may attach; restarting the target would steal the seat from a session the user switched to.
    if crate::rebuild_probe_active() {
        return Err(anyhow!(
            "gamescope has no live node and this is an attach-only rebuild probe — refusing to \
             restart {STEAMOS_SESSION_TARGET} (the box may be mid-switch to another session; \
             re-detection follows it)"
        ));
    }
    refuse_low_disk_restart()?;
    // Before the lock: a game's teardown may take it.
    free_spawned_steam()?;
    let mut t = takeover();
    let shim_dir = write_headless_shim()?;
    // Owed before the drop-in exists: a crash from here on still owes the box its panel.
    let owed_here = t.owe_once(TakeoverStep::RestoreSteamos);
    if let Err(e) = write_steamos_dropin(&shim_dir, gpu.as_ref(), mode, hdr, mm) {
        if owed_here {
            t.settle(|s| matches!(s, TakeoverStep::RestoreSteamos));
        }
        return Err(e);
    }
    end_steamos_steam_idle(&mut t);
    // A hand-back bumps this and ends the wait. Not held across the restart: its budget would
    // pin a shutdown hand-back past its grace.
    let launch_gen = t.generation;
    drop(t);
    say(report, StartStage::ClosingSteam);
    let steam = steam_start::SteamStart::watch(report.cloned());
    let node_id = relaunch_steamos_target(hdr, launch_gen)?;
    point_injector_at_eis(Scope::Unit(STEAMOS_SESSION_UNIT));
    steam.launched();
    takeover().managed = Some(SessionState {
        width: mode.width,
        height: mode.height,
        refresh_hz: mode.refresh_hz,
        hdr,
        gpu: pin.map(Into::into),
        steam: Some(steam),
    });
    tracing::info!(
        node_id,
        w = mode.width,
        h = mode.height,
        hz = mode.refresh_hz,
        "gamescope (SteamOS): took over gamescope-session.target headless at the client's mode"
    );
    Ok(managed_output(node_id, mode))
}

/// Name `mode` in the drop-in of a SteamOS session moved there, so the target's next start
/// comes up at it and not at the mode the session left.
fn name_steamos_mode(
    gpu: Option<&pf_gpu::session::SessionGpu>,
    mode: Mode,
    hdr: bool,
    mm: Option<(u16, u16)>,
) {
    let written =
        write_headless_shim().and_then(|shim| write_steamos_dropin(&shim, gpu, mode, hdr, mm));
    match written {
        Ok(()) => systemctl_user(&["daemon-reload"]),
        Err(e) => tracing::warn!(
            error = %format!("{e:#}"),
            "gamescope (SteamOS): the session's drop-in still names its old mode"
        ),
    }
}

/// The target restart's budget: Steam's clean stop, then the headless shim's wait for
/// gamescope's ready line (`HEADLESS_READY_SECS`). A restart past it is a failed launch.
const STEAMOS_RESTART_BUDGET: Duration = Duration::from_secs(60);

/// How long a restarted target has to publish its node.
const STEAMOS_NODE_WAIT: Duration = Duration::from_secs(30);

/// Restart [`STEAMOS_SESSION_TARGET`] onto the drop-in and wait for its node. Any failure hands
/// the box back: the target may already run headless.
fn relaunch_steamos_target(hdr: bool, launch_gen: u64) -> Result<u32> {
    systemctl_user(&["daemon-reload"]);
    // The restart's stop logs a line when Steam is under 60 s old; its start reads the count.
    forget_host_short_sessions();
    // Any gamescope that started before this is the previous session's.
    let restarted_at = crate::proc::uptime_ticks();
    let restarted = issue_verb_within(&["restart", STEAMOS_SESSION_TARGET], STEAMOS_RESTART_BUDGET);
    forget_host_short_sessions();
    let verb = match restarted {
        RestoreVerb::Done => launch::Verb::Done,
        RestoreVerb::StillRunning => launch::Verb::StillRunning,
        RestoreVerb::Failed(why) => {
            launch::Verb::Failed(format!("restart {STEAMOS_SESSION_TARGET}: {why}"))
        }
    };
    let out = await_steamos_node(&verb, restarted_at, hdr, launch_gen);
    if out.is_err() {
        hand_back_after_failed_launch();
    }
    out
}

/// Look at the restarted target until [`launch::step`] stops waiting. `restarted_at` is the
/// restart's instant in [`crate::proc::uptime_ticks`].
fn await_steamos_node(
    restarted: &launch::Verb,
    restarted_at: Option<u64>,
    hdr: bool,
    launch_gen: u64,
) -> Result<u32> {
    use launch::{Flags, Node, Verb, Verdict, Why};
    let scope = Scope::Unit(STEAMOS_SESSION_UNIT);
    let deadline = Instant::now() + STEAMOS_NODE_WAIT;
    loop {
        let verb = match restarted {
            Verb::Done if restore_generation() != launch_gen => Verb::Failed(format!(
                "the box was handed back while {STEAMOS_SESSION_TARGET} restarted"
            )),
            Verb::Done if unit_gone(STEAMOS_SESSION_UNIT) => Verb::Failed(format!(
                "{STEAMOS_SESSION_UNIT} exited after the restart — check \
                 `journalctl --user -u {STEAMOS_SESSION_UNIT}`"
            )),
            Verb::Done if Instant::now() >= deadline => Verb::TimedOut,
            v => v.clone(),
        };
        let found = matches!(verb, Verb::Done | Verb::TimedOut)
            .then(|| poll_managed_node(STEAMOS_SESSION_UNIT))
            .flatten();
        let node = found
            .as_ref()
            .map_or(Node::None, |n| Node::aged(n.started, restarted_at));
        // Only a younger node is checked: the check latches the flags off for the host's life.
        let checked = (node == Node::Younger).then(|| verify_managed_spawn_flags(hdr, scope));
        let flags = match &checked {
            None => Flags::Unverifiable,
            Some(Ok(())) => Flags::Present,
            Some(Err(_)) => Flags::Missing,
        };
        match (launch::step(&verb, node, flags), found, checked) {
            (Verdict::Use, Some(n), _) => return Ok(n.id),
            (Verdict::LatchLost, _, Some(Err(e))) => return Err(e),
            (Verdict::HandBack(Why::Failed(why)), ..) => bail!("{why}"),
            (Verdict::HandBack(Why::StillRunning), ..) => bail!(
                "restart {STEAMOS_SESSION_TARGET}: still running after {}s (Steam closing a \
                 game is the usual cause)",
                STEAMOS_RESTART_BUDGET.as_secs()
            ),
            (Verdict::HandBack(Why::NoNode), ..) => bail!(
                "SteamOS headless gamescope node did not appear within {}s after restarting \
                 {STEAMOS_SESSION_TARGET} — check `journalctl --user -u {STEAMOS_SESSION_UNIT}`",
                STEAMOS_NODE_WAIT.as_secs()
            ),
            _ => std::thread::sleep(Duration::from_millis(300)),
        }
    }
}

/// Attach at the client's resolution: reuse if the box session already matches; otherwise restart
/// the box's own autologin unit. Never spawn a competing one. Steam restarts only on a real change.
/// A unit that exits after the restart ends the wait, as the 45 s deadline does. Each restart is
/// the host's, so it never counts toward Game Mode's crash reset.
fn ensure_box_gamescope_mode(mode: Mode, hdr: bool, mm: Option<(u16, u16)>) -> Result<u32> {
    let target = (mode.width, mode.height);
    // Three-state: collapsing unknown with a known size would restart the box's session.
    let size = box_output_size(Scope::Box);
    if size == BoxOutputSize::Known(target) {
        if let Some(node) = find_gamescope_node(Scope::Box) {
            tracing::info!(
                w = mode.width,
                h = mode.height,
                node,
                "gamescope: box game-mode session already at the client's resolution — reusing"
            );
            return Ok(node);
        }
    }
    // Post-capture-loss detection can be stale; a restart would fight the session the user switched to.
    if crate::rebuild_probe_active() {
        if let Some(node) = find_gamescope_node(Scope::Box) {
            tracing::info!(
                node,
                "gamescope: attach-only rebuild probe — mirroring the live node at its own mode"
            );
            return Ok(node);
        }
        return Err(anyhow!(
            "no live gamescope node — attach-only rebuild probe refuses to restart the box's \
             session (re-detection follows the live session)"
        ));
    }
    // Physical display: mirror at its own mode. Guard the decision, not the node lookup — a
    // momentarily absent node must refuse, not fall through into `set-environment` + restart.
    if physical_display_connected() {
        let node = find_gamescope_node(Scope::Box).ok_or_else(|| {
            anyhow!(
                "the box drives a physical display, so its game-mode session is mirrored at its \
                 own mode — and it publishes no gamescope Video/Source node right now. Refusing to \
                 re-mode it to {}x{}: that would flip the screen someone is looking at and, on a \
                 DM-driven box, bounce the login session with it",
                mode.width,
                mode.height
            )
        })?;
        tracing::info!(
            node,
            client_w = mode.width,
            client_h = mode.height,
            "gamescope: box drives a physical display — attaching at its own mode (no re-mode)"
        );
        return Ok(node);
    }
    // Two gamescopes, different sizes: cannot say which the session unit owns. Restarting would
    // kill a nested per-title game that may already be at the client resolution. Mirror instead.
    if size == BoxOutputSize::Ambiguous {
        let node = find_gamescope_node(Scope::Box).ok_or_else(|| {
            anyhow!(
                "two gamescopes are running at different output sizes and neither publishes a \
                 Video/Source node right now — refusing to re-mode the box's session to {}x{} \
                 without knowing which one it is (re-detection follows the live session)",
                mode.width,
                mode.height
            )
        })?;
        tracing::warn!(
            node,
            client_w = mode.width,
            client_h = mode.height,
            "gamescope: two coexisting gamescopes disagree on the output size (a game nested in the \
             session is the usual cause) — attaching at the live node's own mode instead of \
             restarting the box's session under it"
        );
        return Ok(node);
    }
    let Some(unit) = running_autologin_gamescope_unit() else {
        return find_gamescope_node(Scope::Box).ok_or_else(|| {
            anyhow!(
                "no running gamescope Video/Source node — is the headless game mode up? \
                 (put the box into Steam Game Mode)"
            )
        });
    };
    tracing::info!(
        from = ?size,
        to_w = mode.width,
        to_h = mode.height,
        hz = mode.refresh_hz,
        %unit,
        "gamescope: relaunching the box game-mode session at the client's resolution"
    );
    // Manager keeps these for the rest of the login; restore owes [`unset_forced_session_screen_env`].
    // Owed before they are set: they outlive the process.
    takeover().owe_once(TakeoverStep::UnsetScreenEnv);
    systemctl_user(&[
        "set-environment",
        &format!("SCREEN_WIDTH={}", mode.width),
        &format!("SCREEN_HEIGHT={}", mode.height),
        &format!("CUSTOM_REFRESH_RATES={}", mode.refresh_hz.max(1)),
    ]);
    // Owed before it is written: an unowed drop-in outlives the takeover, and Game Mode then runs
    // our patched gamescope.
    let owed_here = takeover().owe_once(TakeoverStep::RemoveSessionDropin);
    let mut bound = match write_gamescope_bin_wrapper()
        .and_then(|w| write_session_plus_dropin(&w, mode, hdr, mm, WsiPlan::resolve()))
    {
        Ok(true) => {
            tracing::info!(
                bin = %gamescope_bin(),
                %unit,
                "gamescope: dropped in a bind over {DISTRO_GAMESCOPE_PATH} for the box's own \
                 session unit — a session script that hardcodes that path (Nobara) gets the \
                 patched build on this restart too"
            );
            true
        }
        Ok(false) => {
            // No bind to arm also removes; the takeover must follow or restore owes a gone drop-in.
            takeover().settle(|s| matches!(s, TakeoverStep::RemoveSessionDropin));
            false
        }
        Err(e) => {
            tracing::warn!(error = %e, "gamescope: box-session drop-in not written");
            if owed_here {
                takeover().settle(|s| matches!(s, TakeoverStep::RemoveSessionDropin));
            }
            false
        }
    };
    // Also reloads a removal: a drop-in systemd has not reloaded still applies at next start.
    systemctl_user(&["daemon-reload"]);
    host_session_verb("restart", &unit);
    let mut deadline = Instant::now() + Duration::from_secs(45);
    loop {
        if any_output_size_is(&scoped_argvs(Scope::Unit(&unit)), target) {
            if let Some(node) = find_gamescope_node(Scope::Unit(&unit)) {
                tracing::info!(
                    node,
                    w = mode.width,
                    h = mode.height,
                    "gamescope: box game-mode session relaunched at the client's resolution"
                );
                return Ok(node);
            }
        }
        let exited = unit_gone(&unit);
        if exited || Instant::now() >= deadline {
            // Bind killing the box's own session hands the seat to the desktop. One more try without it.
            if bound {
                note_bind_hazard(&unit);
                disarm_session_plus_dropin(); // also clears the flag: there is nothing left to undo
                host_session_verb("restart", &unit);
                bound = false;
                deadline = Instant::now() + Duration::from_secs(45);
                continue;
            }
            ensure!(
                !exited,
                "box game-mode session {unit} exited after its relaunch at {}x{} — check \
                 `journalctl --user -u {unit}`",
                mode.width,
                mode.height
            );
            bail!(
                "box game-mode session did not come up at {}x{} within 45s after relaunch \
                 (Steam may still be booting)",
                mode.width,
                mode.height
            );
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn running_autologin_gamescope_unit() -> Option<String> {
    let out = crate::proc::output_within(
        Command::new("systemctl").args([
            "--user",
            "list-units",
            "--type=service",
            "--state=running",
            "--no-legend",
            "--plain",
            "gamescope-session-plus@*.service",
        ]),
        UNIT_QUERY_BUDGET,
    )
    .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .find(|u| u.starts_with("gamescope-session-plus@") && u.ends_with(".service"))
        .map(|u| u.to_string())
}

/// Steam first, given `steam_wait` to quit ([`quit_steam_in`]) behind a paused session script.
/// Then SIGKILL, not SIGTERM: on NVIDIA, gamescope's SIGTERM shutdown can leave every later
/// `vkCreateDevice` failing until reboot, and SIGKILL does not. Then `stop` + `reset-failed` so
/// relaunch is clean. The run it ends is the host's, so Game Mode's crash counters forget it.
/// The shutdown restore has 20 s for all of it: only a takeover and a switch wait
/// [`STEAM_SHUTDOWN_WAIT`].
fn kill_unit(unit: &str, steam_wait: Duration) {
    pause_session_script(unit);
    quit_steam_in(unit, steam_wait);
    // All three budgeted: this runs on disconnect restore and on shutdown, where the whole
    // sequence has `SHUTDOWN_RESTORE_GRACE` (`native.rs`) before it gives up. Three unbounded
    // `systemctl` calls against a busy user manager spend that budget on their own.
    let _ = crate::proc::status_within(
        Command::new("systemctl").args(["--user", "kill", "--signal=SIGKILL", unit]),
        UNIT_VERB_BUDGET,
    );
    let _ = crate::proc::status_within(
        Command::new("systemctl").args(["--user", "stop", unit]),
        UNIT_VERB_BUDGET,
    );
    let _ = crate::proc::status_within(
        Command::new("systemctl").args(["--user", "reset-failed", unit]),
        UNIT_VERB_BUDGET,
    );
    forget_host_short_sessions();
}

/// Swap a display manager's Game Mode unit for the loaded idle drop-in, inside its login. The
/// login waits on the unit with `systemctl --wait start`, which returns once the unit is down
/// with no job queued; the display manager then logs into its default session, the desktop after
/// a one-off Game Mode. So nothing here may stop the unit outside a job: the session script is
/// paused before Steam quits, and one restart job (the drop-in's SIGKILL) replaces it.
/// `try-restart`, so a unit the box stopped meanwhile stays stopped. A host that dies in
/// between leaves the script paused: the units are owed before this runs, and the hand-back
/// restarts a paused one ([`takeover::runs_idle_placeholder`]).
fn idle_unit(unit: &str, steam_wait: Duration) {
    if !pause_session_script(unit) {
        tracing::warn!(
            unit,
            "gamescope: the box's session script did not pause — its login ends if Steam quits \
             before the restart"
        );
    }
    quit_steam_in(unit, steam_wait);
    host_session_verb("try-restart", unit);
}

/// [`idle_unit`] for [`STEAMOS_STEAM_UNIT`], under its loaded idle drop-in. Nothing is paused:
/// the unit's main process is the log reader Steam writes to while it quits. Once Steam quits,
/// the target starts the unit again onto `sleep`; the restart covers a Steam that did not quit.
fn idle_steamos_steam_unit() {
    quit_steam_in(STEAMOS_STEAM_UNIT, STEAM_SHUTDOWN_WAIT);
    host_session_verb("try-restart", STEAMOS_STEAM_UNIT);
}

/// Pause `unit`'s session script: `SIGSTOP` to the main process. Left running, it reacts to
/// Steam quitting: it SIGTERMs gamescope, counts a short run, and exits, which stops the unit
/// outside any job. `false` when systemd signalled nothing. The stop that follows ends a paused
/// script, and so does a hand-back's restart.
fn pause_session_script(unit: &str) -> bool {
    crate::proc::status_within(
        Command::new("systemctl").args([
            "--user",
            "kill",
            "--kill-who=main",
            "--signal=SIGSTOP",
            unit,
        ]),
        UNIT_VERB_BUDGET,
    )
    .is_ok_and(|s| s.success())
}

/// Ask the Steam in `unit` to quit and give it `wait`: a SIGKILL mid-write loses `config.vdf`
/// or `registry.vdf`, and a running game its save.
fn quit_steam_in(unit: &str, wait: Duration) {
    let Some(pid) = steam_pid_in_unit(unit) else {
        return;
    };
    if !shut_steam_down(pid, wait) {
        tracing::warn!(
            unit,
            pid,
            secs = wait.as_secs(),
            "gamescope: Steam did not quit when asked — killing its session anyway"
        );
    }
}

/// Point the libei injector at the EIS socket of the gamescope in `scope` (it reads the relay
/// file [`ei_socket_file`]). Best-effort — video still works without it (input just won't reach
/// the session). Shared by the attach, host-managed-session and VR paths.
fn point_injector_at_eis(scope: Scope<'_>) {
    match find_gamescope_eis_socket(scope) {
        Some(sock) => {
            // Line 2 is WxH: EIS advertises INT32_MAX, so the injector cannot learn geometry.
            // A gamescope that reports no size has it in its flags, and the hint is left out
            // unless every gamescope's flags agree.
            let size = current_gamescope_output_size(scope);
            let body = match size {
                Some((w, h)) => format!("{sock}\n{w}x{h}"),
                None => sock.clone(),
            };
            match std::fs::write(ei_socket_file(), body) {
                Ok(()) => {
                    tracing::info!(
                        socket = %sock,
                        output = ?size,
                        "gamescope: pointed injector at the session's EIS socket"
                    )
                }
                Err(e) => tracing::warn!(
                    error = %e,
                    "gamescope: EIS relay file not written — input may not reach the session"
                ),
            }
        }
        None => tracing::warn!(
            "gamescope: no connectable gamescope EIS socket found — input won't reach the session"
        ),
    }
    layout_sync::sync_session_keyboard_layout();
}

/// Whether the gamescope Game Mode runs in takes input and stays: its EIS socket answers, and
/// SteamOS is not about to stop it.
pub(crate) fn game_mode_takes_input() -> bool {
    find_gamescope_eis_socket(Scope::Box).is_some()
        && !(steamos_session_present() && steamos_session_stops(unit_state))
}

/// Whether SteamOS's session is being stopped, by its units' `state`. While Steam closes a game,
/// gamescope and Steam still answer. The target is down by then, or one of its units is
/// deactivating. An unknown state is no stop.
fn steamos_session_stops(state: impl Fn(&str) -> Option<String>) -> bool {
    let is = |unit, word| state(unit).as_deref() == Some(word);
    is(STEAMOS_SESSION_TARGET, "inactive")
        || [STEAMOS_SESSION_UNIT, STEAMOS_STEAM_UNIT]
            .into_iter()
            .any(|unit| is(unit, "deactivating"))
}

/// Whether the account's Steam runs in a gamescope this host spawned. One the host started on a
/// desktop is below the host too, outside every gamescope.
pub(crate) fn steam_in_spawned_gamescope() -> bool {
    spawned_steam_pid().and_then(live_spawn_of).is_some()
}

/// [`crate::steam_runs_beside`].
pub(crate) fn steam_runs_beside(seat: &str) -> bool {
    on_live_spawn(seat, |spawn| spawn.steam_launch.is_some()) == Some(true)
}

/// [`point_injector_at_eis`] for the gamescope Game Mode runs in.
pub(crate) fn point_injector_at_game_mode() {
    point_injector_at_eis(Scope::Box);
}

/// [`point_injector_at_eis`] for the gamescope of the host's managed session.
pub(crate) fn point_injector_at_managed_session() {
    point_injector_at_eis(Scope::Unit(SESSION_UNIT));
}

/// Whether the account's Steam runs in the host's managed session.
pub(crate) fn steam_in_managed_session() -> bool {
    steam_pid_in_unit(SESSION_UNIT).is_some()
}

/// A running gamescope that the account's Steam starts its games in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SteamSession(Scope<'static>);

/// The running gamescope a game that Steam starts now draws in: the host's managed session, one
/// this host spawned, or the box's own Game Mode. `None` when Steam starts its games on a desktop.
pub(crate) fn steam_session() -> Option<SteamSession> {
    if steam_in_managed_session() {
        return Some(SteamSession(Scope::Unit(SESSION_UNIT)));
    }
    if let Some(pid) = spawned_steam_pid().and_then(live_spawn_of) {
        return Some(SteamSession(Scope::Spawned(pid)));
    }
    let kind = crate::detect_active_session().kind;
    (kind == crate::ActiveKind::Gaming).then_some(SteamSession(Scope::Box))
}

impl SteamSession {
    #[cfg(test)]
    pub(crate) fn of_the_box() -> Self {
        SteamSession(Scope::Box)
    }

    /// The kind a session that attaches to a gamescope has. A mirrored gamescope head is captured
    /// under no gamescope rule, and this gamescope's reliable node needs them.
    pub(crate) fn kind(self) -> crate::DisplayKind {
        crate::DisplayKind::Own(crate::Compositor::Gamescope)
    }

    /// This gamescope's node as an output: attach only. It keeps its mode, and input stays where
    /// it points. `asked` stands for a size or rate that the running gamescope does not name.
    pub(crate) fn output(self, asked: Mode) -> Result<VirtualOutput> {
        let node_id = find_gamescope_node(self.0)
            .context("find the pipewire node of the running gamescope")?;
        let head = matches!(self.0, Scope::Box).then(heads::own_mode).flatten();
        let mode = head.unwrap_or_else(|| {
            let size = current_gamescope_output_size(self.0);
            let (w, h) = size.unwrap_or((asked.width, asked.height));
            (w, h, asked.refresh_hz)
        });
        let mut out = VirtualOutput::owned(node_id, Some(mode), Box::new(()));
        out.ownership = DisplayOwnership::External;
        Ok(out)
    }
}

/// Attach to the session's existing PipeWire node. Nothing is stopped or re-moded — Managed would
/// rebuild headless, which is wrong for a panel pin. `hw_cursor` is spawn-flag, not per-cast.
pub(crate) fn stream_existing_output(
    connector: &str,
    hw_cursor: bool,
) -> Result<crate::mirror::MirrorStream> {
    let node_id = find_gamescope_node(Scope::Box).ok_or_else(|| {
        anyhow!(
            "gamescope is driving {connector:?} but publishes no PipeWire Video/Source node — the \
             session may still be starting, or this gamescope was built without PipeWire support"
        )
    })?;
    // EIS advertises INT32_MAX; the output-size hint here is what scales client positions.
    point_injector_at_eis(Scope::Box);
    tracing::info!(
        connector,
        node_id,
        hw_cursor,
        "gamescope: mirroring the session's own head (attach — the gaming session is untouched)"
    );
    Ok(crate::mirror::MirrorStream {
        node_id,
        remote_fd: None,
        // No xdg portal in this path (gamescope publishes the node itself), and no pointer in
        // the node either way — nothing to report.
        cursor_mode: None,
        keepalive: Box::new(()),
        deferred: None,
    })
}

/// Transient `--user` unit at `mode`. Blocks until the PipeWire node appears; timeout stops the unit.
fn launch_session(
    client: &str,
    unit_name: &str,
    gpu: Option<&pf_gpu::session::SessionGpu>,
    mode: Mode,
    hdr: bool,
    mm: Option<(u16, u16)>,
) -> Result<u32> {
    if !std::path::Path::new(SESSION_PLUS_BIN).exists() {
        anyhow::bail!(
            "{SESSION_PLUS_BIN} is missing — the host-managed session needs gamescope-session-plus \
             (a Bazzite or SteamOS-like host)"
        );
    }
    let wrapper = write_gamescope_bin_wrapper()?;
    stop_session(unit_name); // clear any stale unit + relay so a relaunch is clean
                             // Headless `--nested-refresh` IS the output refresh. `CUSTOM_REFRESH_RATES` is the offered set,
                             // inert on stock gamescope; it cannot fix a wrong nested-refresh.
    let game = game_hz(mode.refresh_hz);
    let offered = refresh_rate_list(
        mode.refresh_hz.max(1),
        &pf_host_config::config().gamescope_refresh_rates,
    );
    // `mut`: the backstop drops the bind and relaunches; an armed bind can stop the session starting.
    let mut bind = arm_session_bind(&wrapper);
    let wsi = WsiPlan::resolve();
    if wsi == WsiPlan::DistroDisabled {
        tracing::warn!(
            "gamescope: this box's VkLayer_FROG_gamescope_wsi was built for a different gamescope \
             than the one we run, and no punktfunk layer is installed — disabling it for this \
             session (DISABLE_GAMESCOPE_WSI=1), because a mismatched layer kills every Vulkan \
             client. Install the punktfunk-gamescope package, which ships a matching layer"
        );
        // `hdr_args` never consults the layer plan — say so when we advertise HDR with no game HDR.
        if hdr {
            tracing::warn!(
                "gamescope: this session negotiated HDR, but with the WSI layer disabled no game \
                 can get an HDR10 swapchain. The stream stays HDR; a game told to render HDR \
                 renders into an SDR swapchain and looks washed out"
            );
        }
    }
    let launch_gen = restore_generation();
    let start_unit = |bind: Option<&SessionBind>| -> Result<()> {
        // A hand-back since this launch began stopped the unit on purpose; relaunching it would
        // start a second Steam beside the box's own.
        if restore_generation() != launch_gen {
            bail!("the box's own session was handed back while this launch ran");
        }
        // A relaunch follows our own failed run; its line must not count toward the box's reset.
        forget_host_short_sessions();
        let env = bind
            .map(SessionBind::run_args)
            .unwrap_or_default()
            .into_iter()
            .chain(wsi.setenv_args(hdr))
            .chain(xkb_setenv_args())
            .chain(discovery::reaper_path_env().map(|path| format!("--setenv=PATH={path}")))
            .chain(adapter_setenv(gpu))
            .collect();
        let flags = managed_flags(gpu, hdr, game, mm);
        let mut cmd = Command::new("systemd-run");
        cmd.args(session_unit_args(
            unit_name, client, mode, game, &offered, &wrapper, &flags, env,
        ));
        // Without `--wait`, seconds here means a wedged manager — unbounded would pin the connect.
        let status = crate::proc::status_within(&mut cmd, UNIT_VERB_BUDGET).context(
            "launch gamescope-session-plus via `systemd-run --user` (is the user systemd \
             manager up with XDG_RUNTIME_DIR + DBUS_SESSION_BUS_ADDRESS set?)",
        )?;
        if !status.success() {
            anyhow::bail!(
                "`systemd-run --user` did not start the gamescope session (exit {status})"
            );
        }
        Ok(())
    };
    start_unit(bind.as_ref())?;
    let mut deadline = Instant::now() + Duration::from_secs(45);
    loop {
        if let Some(id) = find_gamescope_node(Scope::Unit(unit_name)) {
            // Convention, not a guarantee. Stop on rejection so the retry relaunches.
            if let Err(e) = verify_managed_spawn_flags(hdr, Scope::Unit(unit_name)) {
                stop_session(unit_name);
                return Err(e);
            }
            warn_if_mode_lost(mode, game, Scope::Unit(unit_name));
            return Ok(id);
        }
        if Instant::now() >= deadline {
            stop_session(unit_name);
            // Bind can crash-loop gamescope until the short-session tracker rewrites Game Mode to
            // the desktop. Second 45 s without it: stock gamescope still starts.
            if bind.take().is_some() {
                note_bind_hazard(unit_name);
                start_unit(None)?;
                deadline = Instant::now() + Duration::from_secs(45);
                continue;
            }
            anyhow::bail!(
                "gamescope-session-plus '{client}' did not publish a Video/Source node within 45s \
                 (Steam failed to start? — `journalctl --user -u {unit_name}`)"
            );
        }
        // gamescope-session-plus SIGKILLs a gamescope that misses its 5 s ready read; the unit
        // has no Restart=, so don't wait on a corpse. Unknown and `deactivating` count as alive,
        // so a hiccup cannot start a relaunch storm.
        let alive = unit_state(unit_name).is_none_or(|s| {
            matches!(
                s.as_str(),
                "active" | "activating" | "reloading" | "deactivating"
            )
        });
        if !alive {
            tracing::warn!(
                unit = unit_name,
                "gamescope session: transient unit died (missed the wrapper's 5 s gamescope \
                 readiness window?) — relaunching"
            );
            // Cool down first: an instant relaunch misses the 5 s window again.
            std::thread::sleep(Duration::from_millis(1500));
            let _ = crate::proc::status_within(
                Command::new("systemctl").args(["--user", "reset-failed", unit_name]),
                UNIT_VERB_BUDGET,
            );
            start_unit(bind.as_ref())?;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// `systemd-run` argv for the managed session's transient unit. `env` is the part read from the box
/// (bind, WSI, XKB, `PATH`, GPU), in that order; `flags` is [`managed_flags`].
#[allow(clippy::too_many_arguments)] // one unit spec, one call site
fn session_unit_args(
    unit: &str,
    client: &str,
    mode: Mode,
    game: u32,
    offered: &str,
    wrapper: &std::path::Path,
    flags: &[String],
    env: Vec<String>,
) -> Vec<String> {
    let mut args = vec![
        "--user".to_string(),
        "--collect".to_string(),
        format!("--unit={unit}"),
    ];
    args.extend(env);
    args.extend([
        // Stale desktop DISPLAY/WAYLAND_DISPLAY in the manager env would abort gamescope.
        "--property=UnsetEnvironment=DISPLAY WAYLAND_DISPLAY".to_string(),
        "--setenv=BACKEND=headless".to_string(),
        format!("--setenv=SCREEN_WIDTH={}", mode.width),
        format!("--setenv=SCREEN_HEIGHT={}", mode.height),
        format!("--setenv=PF_HZ={game}"),
        // Unquoted: wrapper word-splits. Empty for stock-gamescope SDR.
        format!("--setenv=PF_HDR_ARGS={}", flags.join(" ")),
        format!("--setenv=GAMESCOPE_BIN={}", wrapper.display()),
        "--setenv=DRM_MODE=cvt".to_string(),
        format!("--setenv=CUSTOM_REFRESH_RATES={offered}"),
        "--".to_string(),
        SESSION_PLUS_BIN.to_string(),
        client.to_string(),
    ]);
    args
}

/// `systemctl --user is-active`'s word for `unit`; `None` when the manager did not answer in
/// budget. Each caller picks how an unknown state and `deactivating` read.
fn unit_state(unit: &str) -> Option<String> {
    let out = crate::proc::output_within(
        Command::new("systemctl").args(["--user", "is-active", unit]),
        UNIT_STATE_BUDGET,
    )
    .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A restart job passes through `inactive` between its stop and its start, so a stopped unit
/// counts as gone only when it reads stopped again this much later.
const UNIT_GONE_CONFIRM: Duration = Duration::from_millis(500);

/// `unit` is `inactive` or `failed`, and stays so across [`UNIT_GONE_CONFIRM`]. An unknown state
/// is alive: a wait that reads it keeps waiting.
fn unit_gone(unit: &str) -> bool {
    let stopped = || unit_state(unit).is_some_and(|s| matches!(s.as_str(), "inactive" | "failed"));
    stopped() && {
        std::thread::sleep(UNIT_GONE_CONFIRM);
        stopped()
    }
}

fn stop_session(unit_name: &str) {
    stop_session_within(unit_name, STEAM_STOP_WAIT);
}

/// [`stop_session`], with `steam_wait` for Steam to quit ([`kill_unit`]).
fn stop_session_within(unit_name: &str, steam_wait: Duration) {
    kill_unit(unit_name, steam_wait);
    let _ = std::fs::remove_file(ei_socket_file());
    for sentinel in POWER_SENTINELS {
        let _ = std::fs::remove_file(sentinel);
    }
}

/// The stored session's `$XDG_RUNTIME_DIR`, not world-writable `/tmp` (the fallback only when it
/// has none): a second local user must not plant a rogue EIS path. Reader also rejects a symlink.
pub fn ei_socket_file() -> std::path::PathBuf {
    // The shared `pf_paths::gamescope_ei_socket_file` contract: the libei injector reads it
    // from the same stored session.
    pf_paths::gamescope_ei_socket_file(pf_host_config::session::runtime_dir().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A SteamOS session whose restart waits for Steam reads as stopping, whichever unit systemd
    /// stops first. One that is up, or that nothing is known of, does not.
    #[test]
    fn a_steamos_session_on_its_way_down_is_no_session() {
        let stops = |target: &str, session: &str, steam: &str| {
            steamos_session_stops(|unit| {
                let state = match unit {
                    STEAMOS_SESSION_TARGET => target,
                    STEAMOS_SESSION_UNIT => session,
                    STEAMOS_STEAM_UNIT => steam,
                    _ => panic!("{unit}"),
                };
                Some(state.to_owned())
            })
        };
        assert!(stops("inactive", "active", "deactivating"));
        assert!(stops("inactive", "active", "active"));
        assert!(stops("active", "deactivating", "active"));
        assert!(stops("active", "active", "deactivating"));
        assert!(!stops("active", "active", "active"));
        assert!(!stops("active", "active", "activating"));
        assert!(!stops("", "", ""));
        assert!(!steamos_session_stops(|_| None));
    }

    /// A session's audio nodes that write down what the displays tell them: `starts` and `ends`
    /// in `$HOME`, and whether `pid` was alive at the end.
    struct Nodes(std::sync::atomic::AtomicU32);

    impl crate::AudioNodes for Nodes {
        fn display_starts(&self) {
            crate::fake::note_home("audio", "starts");
        }
        fn display_ends(&self) {
            let pid = self.0.load(std::sync::atomic::Ordering::SeqCst);
            let line = format!("ends, gamescope alive: {}", crate::proc::pid_alive(pid));
            crate::fake::note_home("audio", &line);
        }
    }

    /// A fake gamescope for `test`'s [`crate::fake::in_child`]: its directory and its path. It
    /// writes its arguments to `$HOME/gamescope-args`, one a line, then runs `body`.
    fn fake_gamescope(test: &str, body: &str) -> (std::path::PathBuf, String) {
        use std::os::unix::fs::PermissionsExt;
        let fake = std::env::temp_dir().join(format!("pf-gamescope-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&fake).expect("fake bin dir");
        let bin = fake.join("gamescope");
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = --version ] && exit 0\n\
             printf '%s\\n' \"$@\" > \"$HOME/gamescope-args\"\n{body}"
        );
        std::fs::write(&bin, script).expect("fake gamescope");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let bin = bin.to_str().expect("a UTF-8 path").to_string();
        (fake, bin)
    }

    /// The Steam tile's gamescope runs without `--steam`, and its splash seeds no app list. Big
    /// Picture's has the flag and the list.
    #[test]
    fn the_steam_tile_spawns_without_steam_mode() {
        let name = "the_steam_tile_spawns_without_steam_mode";
        let (fake, bin) = fake_gamescope(name, "");
        let env = [("PUNKTFUNK_GAMESCOPE_BIN", bin.as_str())];
        crate::fake::in_child(module_path!(), name, &env, || {
            let spawned = |app: &str| {
                let mode = Mode {
                    width: 1280,
                    height: 720,
                    refresh_hz: 60,
                    refresh_mhz: 0,
                };
                let mut child = spawn(None, mode, Some(app.into()), 7, false, None, None)
                    .expect("the fake starts");
                child.wait().expect("the fake ends");
                let args = crate::fake::home_lines("gamescope-args");
                let steam_mode = args.iter().any(|a| a == "--steam");
                let no_list = args.iter().any(|a| a.contains(splash::NO_APP_LIST));
                (steam_mode, no_list, args.last().cloned())
            };
            let window = "steam -silent steam://open/main";
            let tile = spawned("steam steam://open/main");
            assert_eq!(tile, (false, true, Some(window.into())));
            let (steam_mode, no_list, _) = spawned("steam -gamepadui");
            assert_eq!((steam_mode, no_list), (true, false));
        });
        let _ = std::fs::remove_dir_all(&fake);
    }

    /// Each launch names its kind, unless a game runs in the kept gamescope. A request that
    /// launches nothing names none, and its gamescope runs no Steam. A new gamescope is made for
    /// its launch, whatever was kept.
    #[test]
    fn a_launch_names_the_kind_of_its_app() {
        let asks = |cmd: Option<&str>, game_kept| {
            let mut display = GamescopeDisplay::default();
            display.set_launch_command(cmd.map(Into::into));
            display.set_game_kept(game_kept);
            (display.launches(), display.made_for())
        };
        for (app, kind) in [
            ("steam steam://rungameid/570", AppKind::SteamMode),
            ("steam -gamepadui", AppKind::SteamMode),
            ("steam", AppKind::SteamMode),
            ("steam steam://open/main", AppKind::SteamWindow),
            ("vkcube", AppKind::Other),
            ("'retroarch' '-L' 'snes9x' '/roms/a b.sfc'", AppKind::Other),
        ] {
            assert_eq!(asks(Some(app), false), (Some(kind), kind), "{app}");
            assert_eq!(asks(Some(app), true), (None, kind), "{app}");
        }
        for nothing in [Some(" "), None] {
            let asked = asks(nothing, false);
            assert_eq!(asked, (None, AppKind::Other), "{nothing:?}");
        }
    }

    /// A display's sink exists before its gamescope starts, and the display holds it until its
    /// gamescope has ended. The fake gamescope publishes its node only once the sink was made,
    /// and writes down what it was pinned to.
    #[test]
    fn a_spawned_display_makes_its_sink_first_and_ends_after_its_gamescope() {
        let name = "a_spawned_display_makes_its_sink_first_and_ends_after_its_gamescope";
        let (fake, bin) = fake_gamescope(
            name,
            "env > \"$HOME/gamescope-env\"\n\
             echo \"Running compositor on wayland display 'pf-test-spawned'\"\n\
             grep -q starts \"$HOME/audio\" && echo 'stream available on node ID: 42'\n\
             exec sleep 60\n",
        );
        let env = [("PUNKTFUNK_GAMESCOPE_BIN", bin.as_str())];
        crate::fake::in_child(module_path!(), name, &env, || {
            let nodes = std::sync::Arc::new(Nodes(Default::default()));
            let mut iso = crate::SessionIsolation::new(
                "feed0003".into(),
                Some("punktfunk-speaker-iso-feed0003".into()),
                Some("punktfunk-mic-feed0003".into()),
            );
            iso.audio = Some(crate::AudioHold::new(nodes.clone()));
            let mut display = GamescopeDisplay {
                isolation: Some(iso),
                ..Default::default()
            };
            let mode = Mode {
                width: 1280,
                height: 720,
                refresh_hz: 60,
                refresh_mhz: 0,
            };
            let out = display
                .create_spawn(mode, None, false)
                .expect("the fake publishes a node");
            let pid = out.pid.expect("a spawned display has a pid");
            assert_eq!(on_live_spawn("pf-test-spawned", |s| s.pid), Some(pid));
            nodes.0.store(pid, std::sync::atomic::Ordering::SeqCst);
            let env = crate::fake::home_lines("gamescope-env");
            assert!(env.contains(&"PULSE_SINK=punktfunk-speaker-iso-feed0003".to_string()));
            let args = crate::fake::home_lines("gamescope-args").join(" ");
            assert!(
                !format!("{env:?} {args}").contains("PIPEWIRE_NODE"),
                "{args}"
            );
            drop(display);
            assert_eq!(
                crate::fake::home_lines("audio"),
                ["starts"],
                "held with the display"
            );
            drop(out);
            assert_eq!(
                crate::fake::home_lines("audio"),
                ["starts", "ends, gamescope alive: false"]
            );
        });
        let _ = std::fs::remove_dir_all(&fake);
    }

    /// The desktop's Steam made way for a gamescope that is kept now. A Steam launch replaces that
    /// gamescope, and the desktop's Steam starts again when the new one ends or fails to start.
    /// Another app's launch starts it at once. The desktop, its Steam and `systemctl` are fakes.
    #[test]
    fn the_desktops_steam_stays_away_while_a_kept_gamescope_is_replaced() {
        let name = "the_desktops_steam_stays_away_while_a_kept_gamescope_is_replaced";
        let (gamescope, bin) = fake_gamescope(
            name,
            "[ -e \"$HOME/broken\" ] && exit 1\n\
             echo 'stream available on node ID: 42'\nexec sleep 60\n",
        );
        let (systemctl, path) = fake_systemctl(name);
        let (steam, _) = crate::fake::fake_tool(
            name,
            "steam",
            "[ \"$1\" = -shutdown ] || { read -r _; exit; }\nkill \"$(cat \"$HOME/.steam/steam.pid\")\"\n",
        );
        std::fs::copy(steam.join("steam"), steam.join("sway")).unwrap();
        let path = format!("{}:{path}", steam.display());
        let env = [
            ("PUNKTFUNK_GAMESCOPE_BIN", bin.as_str()),
            ("PATH", &path),
            ("PUNKTFUNK_MONITOR_LINGER_MS", "60000"),
        ];
        crate::fake::in_child(module_path!(), name, &env, || {
            let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"));
            let pipe = steam_pipe(&home);
            std::fs::write(home.join("systemctl-exit"), "0").unwrap();
            std::fs::write(
                home.join("systemctl-show"),
                "LoadState=loaded\nActiveState=inactive\nExecMainStartTimestampMonotonic=99\n",
            )
            .unwrap();
            // The write end: each fake process reads until it closes.
            let mut open = std::fs::OpenOptions::new();
            let _writer = open.read(true).write(true).open(&pipe).unwrap();
            let idle = std::fs::File::open(&pipe).unwrap();
            let mut desktop = Command::new("sway")
                .stdin(idle.try_clone().unwrap())
                .spawn()
                .unwrap();
            let start = |cmd: &str, hdr| {
                let mut display: Box<dyn VirtualDisplay> = Box::new(GamescopeDisplay {
                    cmd: Some(cmd.into()),
                    hdr,
                    ..Default::default()
                });
                let mode = Mode {
                    width: 1280,
                    height: 720,
                    refresh_hz: 60,
                    refresh_mhz: 0,
                };
                let quit = std::sync::Arc::<std::sync::atomic::AtomicBool>::default();
                crate::registry::acquire(&mut display, mode, None, Default::default(), quit, None)
            };
            let given_back = || {
                (crate::fake::home_lines("systemctl-calls").iter())
                    .filter(|l| **l == "--user start --no-block app-steam@autostart.service")
                    .count()
            };
            for (round, (next, broken)) in [
                ("steam -gamepadui", false),
                ("steam -gamepadui", true),
                ("vkcube", false),
            ]
            .into_iter()
            .enumerate()
            {
                // The shell exits at once, so its child is nobody's descendant here.
                let out = Command::new("sh")
                    .args(["-c", "exec 3<&0; steam <&3 >/dev/null 2>&1 & echo $!"])
                    .stdin(idle.try_clone().unwrap())
                    .output()
                    .unwrap();
                std::fs::write(home.join(".steam/steam.pid"), out.stdout).unwrap();
                let until = Instant::now() + Duration::from_secs(5);
                while home_steam_pid(&home).is_none() {
                    assert!(Instant::now() < until, "no desktop Steam");
                    std::thread::sleep(Duration::from_millis(10));
                }
                drop(start("steam steam://open/main", false).expect("the Steam tile"));
                assert_eq!(
                    home_steam_pid(&home),
                    None,
                    "the desktop's Steam was asked to quit"
                );
                assert_eq!(given_back(), round, "kept");

                if broken {
                    std::fs::write(home.join("broken"), "").unwrap();
                }
                let shown = start(next, next == "vkcube");
                assert_eq!(shown.is_err(), broken, "{next}");
                let away = next != "vkcube" && !broken;
                let case = format!("{next}, broken: {broken}");
                assert_eq!(given_back(), round + usize::from(!away), "{case}");
                drop(shown);
                crate::registry::release(None);
                assert_eq!(given_back(), round + 1, "{case}, ended");
                let _ = std::fs::remove_file(home.join("broken"));
            }
            desktop.kill().unwrap();
            desktop.wait().unwrap();
        });
        for dir in [gamescope, systemctl, steam] {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Another GPU pick relaunches Game Mode, and so does an HDR ask on a session lit in SDR. A
    /// session lit in HDR is kept for an SDR ask. A joiner shares the session on whatever GPU it
    /// runs.
    #[test]
    fn a_managed_session_is_kept_only_on_its_gpu() {
        let amd = std::path::Path::new("/dev/dri/renderD128");
        let nvidia = std::path::Path::new("/dev/dri/renderD129");
        let mode = Mode {
            width: 5120,
            height: 1440,
            refresh_hz: 240,
            refresh_mhz: 0,
        };
        let state = SessionState {
            width: 5120,
            height: 1440,
            refresh_hz: 240,
            hdr: false,
            gpu: Some(amd.into()),
            steam: None,
        };
        assert_eq!(state.keeps(mode, false, Some(amd)), Some(true));
        assert_eq!(state.keeps(mode, false, Some(nvidia)), None);
        assert_eq!(state.keeps(mode, true, Some(amd)), None);
        let other = Mode {
            refresh_hz: 60,
            ..mode
        };
        assert_eq!(
            state.keeps(other, false, Some(amd)),
            Some(false),
            "only the mode"
        );
        assert!(state.matches(mode, false));
        let lit = SessionState { hdr: true, ..state };
        assert_eq!(lit.keeps(mode, false, Some(amd)), Some(true));
        assert_eq!(lit.keeps(mode, true, Some(amd)), Some(true));
    }

    /// A managed session is taken over in the range it runs in, at its own mode only, and only by
    /// a session on the managed route.
    #[test]
    fn a_managed_session_names_the_range_it_is_lit_in() {
        let name = "a_managed_session_names_the_range_it_is_lit_in";
        crate::fake::in_child(module_path!(), name, &[], || {
            let mode = |refresh_hz| Mode {
                width: 1280,
                height: 800,
                refresh_hz,
                refresh_mhz: 0,
            };
            let range = |route, mode| {
                let kept = crate::registry::kept_compositor(
                    crate::Compositor::Gamescope,
                    Some(route),
                    None,
                    mode,
                );
                kept.map(|k| (k.hdr, k.pid))
            };
            let managed = || crate::GamescopeRoute::Managed {
                client: "steam".into(),
            };
            assert_eq!(range(managed(), mode(90)), None, "no session runs");
            for hdr in [false, true] {
                takeover().managed = Some(SessionState {
                    width: 1280,
                    height: 800,
                    refresh_hz: 90,
                    hdr,
                    gpu: None,
                    steam: None,
                });
                assert_eq!(range(managed(), mode(90)), Some((hdr, None)));
                assert_eq!(range(managed(), mode(60)), None, "a new mode relaunches it");
                assert_eq!(range(crate::GamescopeRoute::Spawn, mode(90)), None);
            }
        });
    }

    /// A managed session whose gamescope takes a new mode names its range at any mode, until a
    /// stream shows it.
    #[test]
    fn a_session_that_takes_a_new_mode_names_its_range_at_any_mode() {
        let name = "a_session_that_takes_a_new_mode_names_its_range_at_any_mode";
        let (fake, bin) = fake_gamescope(name, "");
        std::fs::write(
            &bin,
            "#!/bin/sh\necho 'gamescope version 3.17.3+pfhdr47 (gcc)'\n",
        )
        .unwrap();
        let env = [("PUNKTFUNK_GAMESCOPE_BIN", bin.as_str())];
        crate::fake::in_child(module_path!(), name, &env, || {
            let range = |refresh_hz| {
                let mode = Mode {
                    width: 1280,
                    height: 800,
                    refresh_hz,
                    refresh_mhz: 0,
                };
                let client = "steam".into();
                let route = crate::GamescopeRoute::Managed { client };
                let gamescope = crate::Compositor::Gamescope;
                crate::registry::kept_compositor(gamescope, Some(route), None, mode).map(|k| k.hdr)
            };
            takeover().managed = Some(SessionState {
                width: 1280,
                height: 800,
                refresh_hz: 90,
                hdr: true,
                gpu: None,
                steam: None,
            });
            assert_eq!(range(60), Some(true));
            let viewer = ManagedViewer::new();
            assert_eq!(range(60), None, "a stream shows it");
            assert_eq!(range(90), Some(true));
            drop(viewer);
        });
        let _ = std::fs::remove_dir_all(fake);
    }

    /// A managed start needs the Steam that a launch started beside a gamescope: it ends that
    /// gamescope when it is kept, and is refused while it streams.
    #[test]
    fn a_managed_start_frees_the_steam_beside_a_kept_gamescope() {
        let name = "a_managed_start_frees_the_steam_beside_a_kept_gamescope";
        let (steam, _) = crate::fake::fake_tool(name, "steam", "read -r _\n");
        let (units, path) = fake_systemctl(name);
        let path = format!("{}:{path}", steam.display());
        let env = [
            ("PATH", path.as_str()),
            ("PUNKTFUNK_MONITOR_LINGER_MS", "60000"),
        ];
        crate::fake::in_child(module_path!(), name, &env, || {
            let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"));
            std::fs::create_dir(home.join(".steam")).unwrap();
            std::fs::write(home.join("systemctl-exit"), "0").unwrap();
            let spawn = GamescopeProc {
                child: Command::new("sleep").arg("60").spawn().unwrap(),
                log: home.join("log"),
                relay: home.join("relay"),
                steam_home: None,
                steam_dir: None,
                desktop_steam: None,
                started: Instant::now(),
            };
            spawn.list(Some("pf-test-managed".into()));
            let mut steam = Command::new("steam")
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            on_live_spawn("pf-test-managed", |s| s.starts_steam(steam.id())).unwrap();
            std::fs::write(home.join(".steam/steam.pid"), steam.id().to_string()).unwrap();
            let until = Instant::now() + Duration::from_secs(5);
            while spawned_steam_pid().is_none() {
                assert!(Instant::now() < until, "no Steam at {}", steam.id());
                std::thread::sleep(Duration::from_millis(10));
            }

            let mode = Mode {
                width: 1280,
                height: 800,
                refresh_hz: 60,
                refresh_mhz: 0,
            };
            let fake = crate::fake::FakeDisplay::new("gamescope");
            fake.script(|s| s.pid = Some(spawn.child.id()));
            let streams = crate::registry::acquire(
                &mut fake.boxed(),
                mode,
                None,
                crate::Glass::default(),
                std::sync::Arc::<std::sync::atomic::AtomicBool>::default(),
                None,
            );
            let start = || {
                let made = create_managed_session("steam", mode, false, None, None, false);
                format!("{:#}", made.err().expect("Steam is still there"))
            };
            // This Steam outlives its pool entry, so the second start is refused as well.
            let ended = crate::fake::Call::KeepaliveDropped(1);
            assert!(start().starts_with("start Game Mode"));
            assert!(!fake.calls().contains(&ended), "it streams");
            drop(streams);
            assert!(start().starts_with("start Game Mode"));
            assert!(fake.calls().contains(&ended), "it was kept");
            drop(spawn);
            steam.wait().unwrap();
        });
        for dir in [steam, units] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// `home`'s `.steam` with the pipe a Steam reads requests from.
    pub(super) fn steam_pipe(home: &std::path::Path) -> std::path::PathBuf {
        let pipe = home.join(".steam/steam.pipe");
        std::fs::create_dir(home.join(".steam")).unwrap();
        assert!(Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success());
        pipe
    }

    /// A fake `systemctl` for `test`'s [`crate::fake::in_child`]: its directory, and the `PATH`
    /// that puts it first. `systemctl --user <verb>` appends its arguments to
    /// `$HOME/systemctl-calls`, prints `$HOME/systemctl-<verb>` and exits with the code in
    /// `$HOME/systemctl-exit`, 1 when there is none.
    pub(super) fn fake_systemctl(test: &str) -> (std::path::PathBuf, String) {
        use std::os::unix::fs::PermissionsExt;
        let fake = std::env::temp_dir().join(format!("pf-systemctl-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&fake).expect("fake bin dir");
        let systemctl = fake.join("systemctl");
        let body = "#!/bin/sh\necho \"$*\" >> \"$HOME/systemctl-calls\"\n\
                    cat \"$HOME/systemctl-$2\" 2>/dev/null\n\
                    exit \"$(cat \"$HOME/systemctl-exit\" 2>/dev/null || echo 1)\"\n";
        std::fs::write(&systemctl, body).expect("write the fake");
        std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755))
            .expect("chmod the fake");
        let path = format!(
            "{}:{}",
            fake.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        (fake, path)
    }

    /// Idling a display manager's Game Mode unit never stops it outside a job, or its login's
    /// `systemctl --wait start` returns and the DM logs into its default session. `try-restart`
    /// leaves a unit the box stopped meanwhile stopped.
    #[test]
    fn idling_a_dm_unit_pauses_its_script_then_restarts_it_in_one_job() {
        let name = "idling_a_dm_unit_pauses_its_script_then_restarts_it_in_one_job";
        let (fake, path) = fake_systemctl(name);
        crate::fake::in_child(module_path!(), name, &[("PATH", &path)], || {
            const UNIT: &str = "gamescope-session-plus@ogui-steam.service";
            idle_unit(UNIT, STEAM_SHUTDOWN_WAIT);
            assert_eq!(
                crate::fake::home_lines("systemctl-calls"),
                [
                    format!("--user kill --kill-who=main --signal=SIGSTOP {UNIT}"),
                    format!("--user try-restart {UNIT}"),
                ]
            );
        });
        let _ = std::fs::remove_dir_all(&fake);
    }

    /// The session script is paused before anything else of a kill: running, it SIGTERMs
    /// gamescope the moment Steam quits, ahead of the SIGKILL.
    #[test]
    fn a_kill_pauses_the_session_script_first() {
        let name = "a_kill_pauses_the_session_script_first";
        let (fake, path) = fake_systemctl(name);
        crate::fake::in_child(module_path!(), name, &[("PATH", &path)], || {
            kill_unit(SESSION_UNIT, STEAM_STOP_WAIT);
            assert_eq!(
                crate::fake::home_lines("systemctl-calls"),
                [
                    format!("--user kill --kill-who=main --signal=SIGSTOP {SESSION_UNIT}"),
                    format!("--user kill --signal=SIGKILL {SESSION_UNIT}"),
                    format!("--user stop {SESSION_UNIT}"),
                    format!("--user reset-failed {SESSION_UNIT}"),
                ]
            );
        });
        let _ = std::fs::remove_dir_all(&fake);
    }

    /// A restart systemd refuses hands the box back at once with systemd's word, and no node
    /// wait. `systemctl` is a fake on the child's PATH that exits 1.
    #[test]
    fn a_refused_restart_hands_the_box_back_at_once() {
        let name = "a_refused_restart_hands_the_box_back_at_once";
        let (fake, path) = fake_systemctl(name);
        crate::fake::in_child(module_path!(), name, &[("PATH", &path)], || {
            takeover().owe_once(TakeoverStep::RestoreSteamos);
            let started = Instant::now();
            let err = relaunch_steamos_target(false, restore_generation())
                .expect_err("a refused restart is a failed launch");
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "{:?}",
                started.elapsed()
            );
            assert_eq!(
                format!("{err:#}"),
                "restart gamescope-session.target: systemctl exited with exit status: 1"
            );
            let due = held_takeover().and_then(|h| h.restore_in);
            assert!(due.is_some_and(|d| d <= Duration::from_secs(5)), "{due:?}");
        });
        let _ = std::fs::remove_dir_all(&fake);
    }

    /// A session unit that dies after a restart systemd accepted ends the node wait at once, and
    /// the box goes back. The fake `systemctl` restarts fine and reports the unit `failed`.
    #[test]
    fn a_unit_that_dies_after_the_restart_ends_the_wait() {
        let name = "a_unit_that_dies_after_the_restart_ends_the_wait";
        let (fake, path) = fake_systemctl(name);
        crate::fake::in_child(module_path!(), name, &[("PATH", &path)], || {
            let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"));
            std::fs::write(home.join("systemctl-exit"), "0").unwrap();
            std::fs::write(home.join("systemctl-is-active"), "failed\n").unwrap();
            takeover().owe_once(TakeoverStep::RestoreSteamos);
            let started = Instant::now();
            let err = relaunch_steamos_target(false, restore_generation())
                .expect_err("a dead unit publishes no node");
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "{:?}",
                started.elapsed()
            );
            assert!(
                format!("{err:#}").starts_with("gamescope-session.service exited"),
                "{err:#}"
            );
            let due = held_takeover().and_then(|h| h.restore_in);
            assert!(due.is_some_and(|d| d <= Duration::from_secs(5)), "{due:?}");
        });
        let _ = std::fs::remove_dir_all(&fake);
    }

    #[test]
    fn the_managed_session_unit_argv_keeps_its_shape() {
        let args = session_unit_args(
            "punktfunk-gamescope",
            "steam",
            Mode {
                width: 2560,
                height: 1440,
                refresh_hz: 120,
                refresh_mhz: 0,
            },
            60,
            "60,120",
            std::path::Path::new("/run/user/1000/gamescope-bin"),
            &["--hdr-enabled".to_string(), "--adaptive-sync".to_string()],
            vec![
                "--property=BindReadOnlyPaths=/w:/usr/bin/gamescope".to_string(),
                "--setenv=XKB_DEFAULT_LAYOUT=de".to_string(),
            ],
        );
        assert_eq!(
            args,
            [
                "--user",
                "--collect",
                "--unit=punktfunk-gamescope",
                "--property=BindReadOnlyPaths=/w:/usr/bin/gamescope",
                "--setenv=XKB_DEFAULT_LAYOUT=de",
                "--property=UnsetEnvironment=DISPLAY WAYLAND_DISPLAY",
                "--setenv=BACKEND=headless",
                "--setenv=SCREEN_WIDTH=2560",
                "--setenv=SCREEN_HEIGHT=1440",
                "--setenv=PF_HZ=60",
                "--setenv=PF_HDR_ARGS=--hdr-enabled --adaptive-sync",
                "--setenv=GAMESCOPE_BIN=/run/user/1000/gamescope-bin",
                "--setenv=DRM_MODE=cvt",
                "--setenv=CUSTOM_REFRESH_RATES=60,120",
                "--",
                SESSION_PLUS_BIN,
                "steam",
            ]
        );
    }
}
