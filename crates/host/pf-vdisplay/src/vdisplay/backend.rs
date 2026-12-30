//! Compositor-backend contract for virtual outputs.
//!
//! [`DisplayOwnership`] is who may pool or tear an output down. [`VirtualOutput`] is the created
//! capture target plus the RAII keepalive that releases the compositor resource. [`VirtualDisplay`]
//! is the boxed trait `super::open` returns; per-backend `impl`s and the factory stay in `super`.
//! [`SessionParams`] is what a session sets on one before `create`.
//!
//! Pin a backend by name (`"kwin"`, `"mutter"`, `"wlroots"`, `"gamescope"`). Evidence:
//! `design/gamemode-and-dedicated-sessions.md`, `design/display-management.md`.

use super::*;

/// What the arrangement pass knows of how a compositor places its outputs: columns of the
/// compositor's row ([`Compositor::placing`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placing {
    /// The pass places its outputs. Without it the compositor arranges its own, or there is
    /// one output.
    pub places: bool,
    /// An output with no place of its own drifts when another moves, so before a move the pass
    /// places each other output where it is.
    pub holds_others: bool,
    /// The compositor brings a new output back where it last had it among the same set of
    /// outputs.
    pub brings_back: bool,
    /// Places and sizes are pixels at any scale: a screen still to build takes its mode.
    pub in_pixels: bool,
    /// The display at the origin is the primary one, so the pass never shifts a group off it.
    pub origin_is_primary: bool,
}

/// Who owns the session an output lives in, and so who may pool or tear it down. The registry
/// keep-alives [`Self::Owned`] and [`Self::Spawned`]; [`Self::External`] and
/// [`Self::SessionManaged`] pass through because their lifecycle lives elsewhere (gamescope
/// attach / session-plus). See `design/gamemode-and-dedicated-sessions.md`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisplayOwnership {
    /// An output on the desktop's compositor (KWin, Mutter, wlroots, Hyprland, niri, Umbriel,
    /// Windows). Displays of one backend share a group and its restore, and die with the
    /// desktop's session epoch.
    /// Default: a silent backend is owned.
    #[default]
    Owned,
    /// A compositor spawned for this display alone (gamescope bare spawn). Pooled like
    /// [`Self::Owned`], but a group of its own, alive while its child is, and ended with it.
    Spawned,
    /// Mirrored foreign display: no keep-alive, topology, or reuse (gamescope attach).
    External,
    /// Gamescope-module session (`gamescope-session-plus` / SteamOS). Registry pass-through;
    /// restore stays in the gamescope module.
    SessionManaged,
}

impl DisplayOwnership {
    /// The registry keeps it alive between sessions.
    pub fn pooled(self) -> bool {
        matches!(self, Self::Owned | Self::Spawned)
    }
}

/// The kind of an app, which decides how gamescope has to run to show it. With `--steam`,
/// gamescope shows only the apps that Steam lists. Without it, gamescope shows the newest window.
/// A running gamescope can't switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppKind {
    /// An app that Steam doesn't start: Steam never lists it, so `--steam` hides it.
    Other,
    /// Steam's desktop window, which runs without `--steam`.
    SteamWindow,
    /// Big Picture or a Steam game, which runs with `--steam`.
    SteamMode,
}

impl AppKind {
    /// The kind of the app that the shell command `cmd` starts.
    pub fn of(cmd: &str) -> AppKind {
        #[cfg(target_os = "linux")]
        return gamescope::app_kind(cmd);
        #[cfg(not(target_os = "linux"))]
        {
            let _ = cmd;
            AppKind::Other
        }
    }

    /// Whether an app of this kind can start in a kept gamescope made for a `kept` one. Steam
    /// needs one made for the same kind. Any other app needs one without `--steam`.
    pub(crate) fn starts_in(self, kept: AppKind) -> bool {
        match self {
            AppKind::Other => kept != AppKind::SteamMode,
            AppKind::SteamWindow | AppKind::SteamMode => kept == self,
        }
    }
}

/// Isolation identity for an independent gamescope bare-spawn (`design/gamescope-multiuser.md`).
/// Private planes instead of host-lifetime shared ones. Carried on the backend like
/// [`GamescopeRoute`] (`VirtualDisplay::set_session_isolation`); only the spawn path consumes it.
///
/// `id` is stable per client (cert-fingerprint prefix). A kept spawn's env is baked in, so the
/// registry may hand it back only to the same `isolation_key`.
///
/// Defined on every platform: the host's `SessionContext` carries it beside `compositor`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionIsolation {
    /// Cert-fingerprint prefix (lowercase hex) or `anon<seq>`.
    pub id: String,
    /// This session's `LIBEI_SOCKET` relay (`pf_paths::gamescope_ei_socket_file_for`);
    /// the pinned injector reads it, the spawn wrapper writes it.
    pub ei_relay: std::path::PathBuf,
    /// Nested apps' `PULSE_SINK` `node.name`. A session that captures the box's output names one
    /// too, and has no node behind it.
    pub sink: Option<String>,
    /// Nested apps' `PULSE_SOURCE` `node.name`.
    pub mic_source: Option<String>,
    /// Keeps the nodes `sink` and `mic_source` name. A spawned display announces itself before
    /// its apps start and holds the nodes until it ends, since the apps have streams open on them.
    pub audio: Option<AudioHold>,
}

/// The owner of an isolated session's audio nodes. A spawned display tells it when its apps
/// start and when they have ended.
pub trait AudioNodes: Send + Sync {
    /// The display's apps are about to start: the sink they are pinned to is made first. Blocks
    /// on PipeWire, and logs a failure.
    fn display_starts(&self);
    /// That display has ended. Runs under the admission table's lock, so it must not block.
    fn display_ends(&self);
}

/// Shares an isolated session's [`AudioNodes`]. The nodes go with the last clone, a drop that
/// must not block either.
#[derive(Clone)]
pub struct AudioHold(std::sync::Arc<dyn AudioNodes>);

impl AudioHold {
    pub fn new(owner: std::sync::Arc<dyn AudioNodes>) -> AudioHold {
        AudioHold(owner)
    }

    /// Announce a display whose apps play into these nodes. The guard keeps the nodes and ends
    /// the display when it drops.
    pub fn display_starts(&self) -> DisplayAudio {
        self.0.display_starts();
        DisplayAudio(self.clone())
    }
}

/// A running display's hold on its session's audio nodes. See [`AudioHold::display_starts`].
pub struct DisplayAudio(AudioHold);

impl Drop for DisplayAudio {
    fn drop(&mut self) {
        self.0 .0.display_ends();
    }
}

impl std::fmt::Debug for AudioHold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AudioHold")
    }
}

/// Two holds are equal when they keep the same nodes.
impl PartialEq for AudioHold {
    fn eq(&self, other: &AudioHold) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for AudioHold {}

#[cfg(target_os = "linux")]
impl SessionIsolation {
    /// Build the identity. The relay sits in the stored session's runtime dir, where the pinned
    /// injector looks for it.
    pub fn new(id: String, sink: Option<String>, mic_source: Option<String>) -> SessionIsolation {
        let runtime = pf_host_config::session::runtime_dir();
        let ei_relay = pf_paths::gamescope_ei_socket_file_for(runtime.as_deref(), &id);
        SessionIsolation {
            id,
            ei_relay,
            sink,
            mic_source,
            audio: None,
        }
    }

    /// The registry's reuse key. A kept spawn has this id's planes baked into its env, so only
    /// a session asking for them may be handed it back.
    pub fn key(&self) -> String {
        self.id.clone()
    }
}

/// Capture target plus RAII keepalive; drop releases the compositor resource.
///
/// `dead_code` allowed: constructors sit behind per-OS `cfg`, so this type looks unused here.
#[allow(dead_code)]
pub struct VirtualOutput {
    pub node_id: u32,
    /// PipeWire fd of a sandboxed remote node (Mutter RemoteDesktop+ScreenCast). `None` = default
    /// daemon (KWin `zkde_screencast`); connect there directly.
    #[cfg(target_os = "linux")]
    pub remote_fd: Option<OwnedFd>,
    /// `(width, height, refresh_hz)` for PipeWire format negotiation. KWin/gamescope already
    /// created at this size; Mutter sizes the virtual monitor FROM the negotiation.
    pub preferred_mode: Option<(u32, u32, u32)>,
    /// The rate the display runs, in millihertz, where the backend knows it: read back off the
    /// compositor, or a mirrored head's own. `None` leaves `preferred_mode`'s whole hertz and
    /// the mode the display was asked for.
    pub refresh_mhz: Option<u32>,
    /// DXGI adapter LUID + GDI output name; host `capture::capture_virtual_output` duplicates this.
    #[cfg(target_os = "windows")]
    pub win_capture: Option<pf_frame::dxgi::WinCaptureTarget>,
    /// The `CGDirectDisplayID` host `capture::capture_virtual_output` opens on macOS.
    #[cfg(target_os = "macos")]
    pub cg_display: Option<u32>,
    /// Holds the compositor resource (and its connection/thread) until drop.
    pub keepalive: Box<dyn Send>,
    /// Registry pools only [`DisplayOwnership::pooled`] outputs (`Owned`, `Spawned`); the rest
    /// pass through to the capturer.
    pub ownership: DisplayOwnership,
    /// Generation when [`registry::acquire`](crate::registry::acquire) reused a kept display, so a
    /// first-frame failure can [`registry::mark_failed`](crate::registry::mark_failed) instead of
    /// retrying the same dead node. `None` on a fresh create or a non-poolable output.
    #[cfg(target_os = "linux")]
    pub reused_gen: Option<u64>,
    /// Generation of this display (fresh or reused, unlike `reused_gen`): the Linux pool's, the
    /// Windows monitor's or the macOS live entry's, which a joiner's output shares with its
    /// owner's. [`registry::snapshot`](crate::registry::snapshot) lists the display under it. A
    /// mid-stream mode switch [`registry::retire`](crate::registry::retire)s the superseded one;
    /// [`registry::shared`](crate::registry::shared) counts its holders. `None` for an output
    /// none of them tracks.
    pub pool_gen: Option<u64>,
    /// Created at a sacrificial size so KWin rebuilds its format offer (refresh cap only updates
    /// on a size change while recording). Capturer holds frames until renegotiation to
    /// `preferred_mode`. See kwin `create`.
    #[cfg(target_os = "linux")]
    pub expect_exact_dims: bool,
    /// Compositor `wl_output.name` (Hyprland `PF-<slot>` or `PF-<pid>-<n>`, sway `HEADLESS-N`, a
    /// mirrored connector)
    /// for direct capture and absolute input (`pf_inject::set_stream_output`). Protocol-stable
    /// across clients. `None` when capture must not open the head by name (KWin, see
    /// [`input_output`](Self::input_output); Mutter libei-by-region; gamescope owns the seat).
    /// Carried only: this crate must not depend on pf-inject.
    #[cfg(target_os = "linux")]
    pub output_name: Option<String>,
    /// `wl_output.name` absolute input aims at when `output_name` is `None`: KWin's
    /// `Virtual-<name>`. Without it KWin lands on whichever head matches the client's size.
    #[cfg(target_os = "linux")]
    pub input_output: Option<String>,
    /// This gamescope instance's `GAMESCOPE_WAYLAND_DISPLAY` (`gamescope-N`) — the seat key every
    /// `/proc` discovery filters on, so a launch, an exit watch and a cursor source stay on the
    /// seat that owns them. Kept across reuse. `None` for every other backend.
    #[cfg(target_os = "linux")]
    pub seat: Option<String>,
    /// The compositor process we spawned for this display (gamescope bare spawn). The display
    /// dies with it, so a kept one is reused only while it lives. `None` for every other backend.
    #[cfg(target_os = "linux")]
    pub pid: Option<u32>,
    /// The render node of the GPU the host pinned this compositor to (gamescope bare spawn).
    /// Kept across reuse. `None` for a compositor the host did not start.
    #[cfg(target_os = "linux")]
    pub gpu: Option<std::path::PathBuf>,
    /// The cast the capture starts when it cannot read `output_name` directly. `None`
    /// wherever the node is already live, or there is none to start.
    #[cfg(target_os = "linux")]
    pub deferred_cast: Option<DeferredCast>,
}

/// PipeWire node, optional remote fd, and the RAII that closes ScreenCast.
#[cfg(target_os = "linux")]
pub type SessionCastParts = (u32, Option<OwnedFd>, Box<dyn Send>);

/// A ScreenCast that starts only when the capture asks for it. Hyprland's and sway's portals
/// are steered through a key in the user's own config, which only this start writes.
#[cfg(target_os = "linux")]
pub type DeferredCast = Box<dyn FnOnce() -> Result<SessionCastParts> + Send>;

/// The cast a session gets on an output: running now, or started on the capture's request.
#[cfg(target_os = "linux")]
pub enum SessionCast {
    Live(SessionCastParts),
    Deferred(DeferredCast),
}

/// Compositor name a `mode_conflict: join` session casts
/// ([`VirtualDisplay::join_cast`]). Set once, possibly after `create` returns: Mutter
/// names its monitor on the session thread.
pub type JoinName = std::sync::Arc<std::sync::OnceLock<String>>;

impl VirtualOutput {
    /// Registry-owned output. Caller fills the platform fields (`remote_fd`, `win_capture`, …).
    pub fn owned(
        node_id: u32,
        preferred_mode: Option<(u32, u32, u32)>,
        keepalive: Box<dyn Send>,
    ) -> VirtualOutput {
        VirtualOutput {
            node_id,
            #[cfg(target_os = "linux")]
            remote_fd: None,
            preferred_mode,
            refresh_mhz: None,
            #[cfg(target_os = "windows")]
            win_capture: None,
            #[cfg(target_os = "macos")]
            cg_display: None,
            keepalive,
            ownership: DisplayOwnership::Owned,
            #[cfg(target_os = "linux")]
            reused_gen: None,
            pool_gen: None,
            #[cfg(target_os = "linux")]
            expect_exact_dims: false,
            #[cfg(target_os = "linux")]
            output_name: None,
            #[cfg(target_os = "linux")]
            input_output: None,
            #[cfg(target_os = "linux")]
            seat: None,
            #[cfg(target_os = "linux")]
            pid: None,
            #[cfg(target_os = "linux")]
            gpu: None,
            #[cfg(target_os = "linux")]
            deferred_cast: None,
        }
    }
}

/// Where a display says what it waits on before its first picture
/// ([`VirtualDisplay::set_start_report`]). Called from any thread, latest first.
pub type StartReport = std::sync::Arc<dyn Fn(punktfunk_core::quic::StartStatus) + Send + Sync>;

/// One session's display request: the screen it wants and every per-session
/// [`VirtualDisplay`] setter, in one value. No `Default`, so an open site that forgets a field
/// does not compile. [`Self::apply`] hands the setters to a backend before its `create`.
#[derive(Clone)]
pub struct SessionParams {
    /// The screen this session wants, settled once with the device's access. Each open checks
    /// it is still free and falls back to the device's own screen. `None` resolves by
    /// `client_fp`. The opener reads it; no backend does.
    pub screen: Option<crate::policy::DisplayTarget>,
    /// [`VirtualDisplay::set_topology`]: the topology this session's own screen opens under,
    /// settled once with the device's access and the first-session rule. `None` reads the
    /// device's by `client_fp` at create.
    pub topology: Option<crate::policy::Topology>,
    /// [`VirtualDisplay::set_client_identity`]: per-device topology, KWin slot, Mutter scale.
    pub client_fp: Option<[u8; 32]>,
    /// The device whose further screen this is, and the client's index for the screen, when
    /// `client_fp` is a screen's derived identity. `None` for a device's first screen.
    pub screen_of: Option<([u8; 32], u8)>,
    /// [`VirtualDisplay::set_client_hdr`].
    pub client_hdr: Option<pf_frame::HdrMeta>,
    /// The size the picture has on the client's glass, in millimetres. The acquire hands it on
    /// in the [`Screen`](crate::Screen) it builds ([`Self::glass`]).
    pub display_mm: Option<(u16, u16)>,
    /// The size of the whole monitor the picture is on, in millimetres ([`Self::glass`]).
    pub monitor_mm: Option<(u16, u16)>,
    /// [`VirtualDisplay::set_hdr`]: the session's HDR verdict, not its depth.
    pub hdr: bool,
    /// [`VirtualDisplay::set_hw_cursor`].
    pub hw_cursor: bool,
    /// [`VirtualDisplay::set_join_live`].
    pub join_live: bool,
    /// [`VirtualDisplay::set_quit_flag`].
    pub quit: crate::QuitFlag,
    /// [`VirtualDisplay::set_launch_command`]. `None` on a rebuild: it must not start the game again.
    pub launch: Option<String>,
    /// [`VirtualDisplay::set_game_kept`].
    pub game_kept: bool,
    /// [`VirtualDisplay::set_gamescope_route`].
    pub route: Option<crate::GamescopeRoute>,
    /// [`VirtualDisplay::set_session_isolation`].
    pub isolation: Option<SessionIsolation>,
    /// [`VirtualDisplay::set_start_report`]. A rebuild keeps the session's; the client shows a
    /// report only before its first picture.
    pub start_report: Option<StartReport>,
}

impl SessionParams {
    /// Hand every field but the glass to `vd`'s setter, and record whose further screen this is.
    /// Call it before `vd`'s next acquire, which takes the glass. A join asked of a display that
    /// can't be shared still goes to the setter: the session gets a display of its own, and the
    /// log says so once.
    pub fn apply(&self, vd: &mut dyn VirtualDisplay) {
        if let (Some(screen), Some((device, index))) = (self.client_fp, self.screen_of) {
            crate::identity::remember_screen_of(screen, device, index);
        }
        if self.join_live && !vd.kind().shares() && first_time("join", vd.kind()) {
            tracing::warn!(
                backend = vd.name(),
                cause = "the compositor can't share a live display",
                "live display not joined"
            );
        }
        vd.set_client_identity(self.client_fp);
        vd.set_topology(self.topology);
        vd.set_join_live(self.join_live);
        vd.set_client_hdr(self.client_hdr);
        vd.set_hdr(self.hdr);
        vd.set_hw_cursor(self.hw_cursor);
        vd.set_quit_flag(self.quit.clone());
        vd.set_launch_command(self.launch.clone());
        vd.set_game_kept(self.game_kept);
        vd.set_gamescope_route(self.route.clone());
        vd.set_session_isolation(self.isolation.clone());
        vd.set_start_report(self.start_report.clone());
    }

    /// The glass the client shows this session's picture on.
    pub fn glass(&self) -> crate::Glass {
        crate::Glass {
            picture: self.display_mm,
            monitor: self.monitor_mm,
        }
    }
}

/// Whether `line` is new for `kind` in this process. A "can't" is said once per backend: a
/// rebuild hands the same params to `apply` again.
pub(crate) fn first_time(line: &'static str, kind: DisplayKind) -> bool {
    static SAID: std::sync::Mutex<Vec<(&'static str, DisplayKind)>> =
        std::sync::Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    let new = !said.contains(&(line, kind));
    if new {
        said.push((line, kind));
    }
    new
}

/// The interface a desk reports local input through, for [`VirtualDisplay::idle_watch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleWatch {
    /// `ext-idle-notify-v1` on the compositor's Wayland socket.
    Wayland,
    /// `org.gnome.Mutter.IdleMonitor` on the session bus.
    Mutter,
    /// A test's own watch.
    #[cfg(test)]
    Test,
}

/// Per-compositor virtual-output backend. [`create`](Self::create) is RAII (drop the keepalive).
/// Setters are instance-local, not process env, so concurrent sessions cannot stomp.
pub trait VirtualDisplay: Send {
    /// What this display is: its compositor's own virtual display, or a mirror of one of its
    /// heads. The capture's per-producer contracts key on the kind's compositor.
    fn kind(&self) -> DisplayKind;
    /// Its picture is another's: the capture of it gives way to any other capture of the same
    /// PipeWire node, and no absolute input is aimed at it. Default `false`.
    fn gives_way(&self) -> bool {
        false
    }
    /// The next [`create`](Self::create) would show another source than the last one did: a room
    /// screen's game moved to another monitor. Default `false`.
    fn source_moved(&self) -> bool {
        false
    }
    /// The name it goes by ([`DisplayKind::name`]): a registry key, a journal and a log field.
    fn name(&self) -> &'static str {
        self.kind().name()
    }
    /// Create a virtual output for `screen`, at its mode. Teardown is RAII: drop the returned
    /// [`VirtualOutput`]'s `keepalive`.
    fn create(&mut self, screen: &crate::Screen) -> Result<VirtualOutput>;
    /// Let the registry take a successful create's session-scoped cast. niri then returns
    /// the named output without its cast; direct callers keep the cast on their
    /// [`VirtualOutput`].
    #[cfg(target_os = "linux")]
    fn set_session_cast_handoff(&mut self, _enabled: bool) {}
    /// Session-scoped cast for a named output the registry is lingering. niri casts by
    /// name; Hyprland and sway defer theirs to the capture. Default `None` (the pooled node
    /// is already live).
    #[cfg(target_os = "linux")]
    fn session_cast_for(&mut self, _name: &str) -> Result<Option<SessionCast>> {
        let _ = _name;
        Ok(None)
    }
    /// A second capture of the live output `name` (PipeWire `node_id`), for a session that
    /// shares it (`mode_conflict: join`). It runs beside the owner's, so neither ends the other.
    /// Default `None`: this backend cannot share, and the registry creates instead.
    #[cfg(target_os = "linux")]
    fn join_cast(&mut self, _name: &str, _node_id: u32) -> Result<Option<SessionCast>> {
        let _ = (_name, _node_id);
        Ok(None)
    }
    /// What [`join_cast`](Self::join_cast) needs to find the last `create`'s output, when that
    /// is not [`VirtualOutput::output_name`]. Default `None`.
    #[cfg(target_os = "linux")]
    fn last_join_name(&self) -> Option<JoinName> {
        None
    }
    /// Nested launch command. Instance-local, not env: concurrent sessions must not stomp.
    /// Default no-op; only gamescope spawn uses it.
    fn set_launch_command(&mut self, _cmd: Option<String>) {}
    /// Resolved gamescope sub-mode ([`resolve_gamescope_route`](crate::resolve_gamescope_route)).
    /// Instance-local: env (`PUNKTFUNK_GAMESCOPE_NODE`/`_SESSION`) races concurrent sessions.
    /// Default no-op.
    fn set_gamescope_route(&mut self, _route: Option<crate::GamescopeRoute>) {}
    /// [`SessionIsolation`] for an independent gamescope spawn (`design/gamescope-multiuser.md`).
    /// Instance-local. Default no-op; only gamescope bare-spawn isolates.
    fn set_session_isolation(&mut self, _iso: Option<SessionIsolation>) {}
    /// Where `create` and what it starts report what the session waits on before its first
    /// picture. Only a managed gamescope session reports. Default: ignored.
    fn set_start_report(&mut self, _report: Option<StartReport>) {}
    /// Isolation identity baked into the next `create`. Registry reuse key: a kept spawn's env
    /// (relay, audio) is process-baked, so it may only return to the same identity. `None` matches
    /// only other `None`.
    fn isolation_key(&self) -> Option<String> {
        None
    }
    /// Client cert fingerprint for a stable virtual-monitor identity across reconnects (DPI, etc.).
    /// Windows: EDID serial. KWin: per-slot output name. Mutter: host-side persistence (virtual
    /// monitors cannot carry identity). `None` = anonymous → auto slot. Default no-op.
    fn set_client_identity(&mut self, _fingerprint: Option<[u8; 32]>) {}
    /// The topology the next [`create`](Self::create) applies ([`SessionParams::topology`]).
    /// `None` reads [`crate::effective_topology`] there. Default no-op: a backend that applies
    /// no topology.
    fn set_topology(&mut self, _topology: Option<crate::policy::Topology>) {}
    /// The topology the next [`create`](Self::create) applies ([`crate::create_topology`]).
    /// Registry reuse key: a kept display made under another one is retired, not reused.
    /// Default `None`: a backend that applies none, whose kept displays any session may take.
    fn topology(&self) -> Option<crate::policy::Topology> {
        None
    }
    /// `mode_conflict: join` admitted this session: share a live display of the same mode
    /// instead of creating one. Honored by a backend with a [`join_cast`](Self::join_cast).
    /// Default no-op.
    fn set_join_live(&mut self, _on: bool) {}
    /// The [`set_join_live`](Self::set_join_live) request. Default `false`.
    fn join_live(&self) -> bool {
        false
    }
    /// The session's quit flag. The last lease drop tears the display down at once where the
    /// quit stops it ([`QuitFlag::stops`](crate::QuitFlag::stops)), and applies the keep-alive
    /// otherwise. Default no-op: only Windows pf-vdisplay needs it, whose leases live in
    /// `VirtualDisplayManager`. Linux takes the flag through `registry::acquire`.
    fn set_quit_flag(&mut self, _quit: crate::QuitFlag) {}
    /// Client panel HDR volume (`Hello::display_hdr`) for the virtual output's EDID (CTA-861.3).
    /// Host apps then tone-map to the panel the stream lands on. `None` = unknown/SDR → default
    /// EDID. Default no-op: Windows pf-vdisplay mints per-monitor EDIDs from it and Hyprland
    /// writes it into its HDR monitor rule.
    fn set_client_hdr(&mut self, _hdr: Option<pf_frame::HdrMeta>) {}
    /// Stream negotiated HDR (10-bit BT.2020/PQ, `bit_depth >= 10` in Welcome). Distinct from
    /// [`set_client_hdr`](Self::set_client_hdr) (panel volume for EDID). Default no-op; gamescope
    /// adds `--hdr-enabled --hdr-debug-force-support` so nested WSI surfaces are HDR and capture
    /// is 10-bit PQ.
    fn set_hdr(&mut self, _on: bool) {}
    /// Current HDR request. Registry reuse key: an SDR-spawned display cannot serve HDR (no HDR
    /// WSI surfaces; PQ over an SDR composite) nor vice versa.
    fn hdr(&self) -> bool {
        false
    }
    /// Out-of-band cursor channel: compositor stops embedding the pointer; capture surfaces
    /// shape/position separately. Off = embedded (no host cursor work) — Moonlight / GameStream /
    /// legacy. Default no-op (gamescope has no cursor either way).
    fn set_hw_cursor(&mut self, _on: bool) {}
    /// Current out-of-band-cursor request. Registry reuse key: an embedded-pointer display has no
    /// cursor metadata; a cursor-channel display would miss the pointer in frames.
    fn hw_cursor(&self) -> bool {
        false
    }
    /// ScreenCast cursor mode this backend's capture gets — the answer to
    /// [`set_hw_cursor`](Self::set_hw_cursor), which is only a request.
    ///
    /// wlr (xdph, xdpw) advertises `Hidden|Embedded`, so a metadata request is served `Embedded`:
    /// the pointer is painted into frames and `SPA_META_Cursor` never arrives. Reading "no overlay"
    /// as "pointer is off the recorded view" is noise there (true on Mutter). See
    /// [`PortalCursorMode::delivers_metadata`](crate::PortalCursorMode::delivers_metadata).
    ///
    /// `None` (default) means nothing goes through xdg ScreenCast: KWin/Mutter/gamescope/Windows
    /// use their own protocols. sway, Hyprland, niri, Umbriel and mango report `Embedded` from
    /// the start: direct capture paints the pointer, and no cast they fall back to carries
    /// metadata. [`mirror`](crate::open_mirror) reports its stream's once `create` ran.
    fn last_portal_cursor_mode(&self) -> Option<crate::PortalCursorMode> {
        None
    }
    /// Identity slot of the last [`create`](Self::create) (`Some` = per-client policy, `None` =
    /// shared/anonymous); before one, the slot it will resolve, where the identity map holds it.
    /// Registry keys group arrangement, `/display/state`, a reused display's slot and the
    /// same-client retire on it. Every compositor backend reports a real slot; the default
    /// `None` is gamescope's auto-row.
    fn last_identity_slot(&self) -> Option<u32> {
        None
    }
    /// The identity [`set_client_identity`](Self::set_client_identity) last set. The registry
    /// keeps it on each display it hands out, to tell which client screen the display shows
    /// under any identity policy. Default `None`: the arrangement pass places none of its own.
    fn client_identity(&self) -> Option<[u8; 32]> {
        None
    }
    /// How the arrangement pass places this display's outputs: its kind's row. A test double
    /// answers by its script.
    fn placing(&self) -> Placing {
        self.kind().placing()
    }
    /// Move each named head to its `(x, y)` in desktop units, in this order. The registry calls
    /// it where [`placing`](Self::placing) says it [places](Placing::places). A name may be a
    /// monitor of the player's, held where it is; a backend that cannot move one leaves it.
    /// Default: refuses, naming the backend, so a pass no backend ran is not taken for one that
    /// did.
    fn place_heads(&mut self, _moves: &[(String, i32, i32)]) -> Result<()> {
        anyhow::bail!("{} places no heads", self.name())
    }
    /// Where each named head sits once a pass is done, moved or not, for a backend that
    /// re-issues its heads' places later. Default: nothing to keep.
    fn note_places(&mut self, _places: &[(String, i32, i32)]) {}
    /// No session streams this backend's desktop group any more: its displays linger, are
    /// pinned, or are gone. Default: nothing to end.
    fn group_idle(&mut self) {}
    /// Topology restore this [`create`](Self::create) prepared, for the one backend that does not
    /// journal it (gamescope's darken hold). Registry lifts it into the group so it runs once,
    /// when the last display in the group tears down. Called after `create`; the backend must not
    /// also run it. Default `None`.
    fn take_topology_restore(&mut self) -> Option<Box<dyn FnOnce() + Send>> {
        None
    }
    /// This session takes back a display that was left to its game, whose own
    /// [restore](Self::take_topology_restore) is `held`, or is spent because the monitors came back
    /// on. Put the monitors under this session's topology and return the restore that now holds.
    fn retopology(
        &mut self,
        held: Option<Box<dyn FnOnce() + Send>>,
    ) -> Option<Box<dyn FnOnce() + Send>> {
        held
    }
    /// Journal seqs of the [`Undo`](crate::topology_journal::Undo)s this [`create`](Self::create)
    /// pushed for the desk it changed. The registry keeps them with the display group and runs
    /// them, newest first, when the group empties. Taken once; default none.
    fn take_undo_seqs(&mut self) -> Vec<u64> {
        Vec::new()
    }
    /// Take back one desk change this backend journaled. `Ok`: the change was made, or is moot;
    /// the journal then re-reads [`heads`](Self::heads) to see it took. `Err`: what is still
    /// wrong, with the hand command. Default: this backend journals nothing.
    fn undo(&mut self, undo: &crate::topology_journal::Undo) -> Result<()> {
        anyhow::bail!("no undo in {} for {undo:?}", self.name())
    }
    /// Power off the heads `names`, which were asleep before the stream and are enabled again.
    /// Only a backend that records a head as asleep is asked. Default: nothing to do.
    fn sleep_heads(&mut self, _names: &[String]) -> Result<()> {
        Ok(())
    }
    /// Power on the heads `names` that [`sleep_heads`](Self::sleep_heads) powered off. Asked
    /// only of a backend that names an [`idle_watch`](Self::idle_watch).
    fn wake_heads(&mut self, _names: &[String]) -> Result<()> {
        Ok(())
    }
    /// How the host learns of local input on a desk whose compositor leaves a head dark that
    /// a client powered off: the host then wakes the head itself. `None`: the compositor wakes
    /// it. Read when the heads go back to sleep, so it follows the compositor's live options.
    fn idle_watch(&self) -> Option<IdleWatch> {
        None
    }
    /// Every head the compositor lists, disabled ones included: what the journal reads back
    /// after an undo. Default: this backend lists none.
    fn heads(&self) -> Result<Vec<crate::monitors::PhysicalMonitor>> {
        anyhow::bail!("{} lists no heads", self.name())
    }
    /// Switch head `name` off, confirmed by read-back: a config reload lit a monitor that
    /// `topology: exclusive` switched off. Default: this backend switches none off.
    fn disable_head(&mut self, name: &str) -> Result<()> {
        anyhow::bail!("{} switches no head off ({name})", self.name())
    }
    /// Set each named head's scale: a config reload put the default back. Default: refuses,
    /// naming the backend.
    fn scale_heads(&mut self, _scales: &[(String, f64)]) -> Result<()> {
        anyhow::bail!("{} scales no heads", self.name())
    }
    /// Whether this [`create`](Self::create) is the first display in its group. Mutter exclusive
    /// `ApplyMonitorsConfig` applies only on first; a later sibling extends, because a fresh
    /// sole-monitor config would disable the first virtual. Registry sets this before `create`.
    /// Default no-op: KWin sees siblings by output name.
    fn set_first_in_group(&mut self, _first: bool) {}
    /// Who owns the session the current request's [`create`](Self::create) yields. The registry
    /// asks *before* reuse lookup, so a gamescope managed/attach acquire never reuses a kept bare
    /// spawn (same backend name), and before create, for the group the display joins. It asserts
    /// in debug builds that `create` agrees on [`pooled`](DisplayOwnership::pooled). Gamescope:
    /// `Spawned` for `Spawn` and for no route (`create`'s `None` arm is bare spawn). Mirror:
    /// `External`. See `design/gamemode-and-dedicated-sessions.md`.
    fn ownership(&self) -> DisplayOwnership {
        DisplayOwnership::Owned
    }
    /// Did this acquire start the nested launch command itself, as the compositor's primary
    /// child? `false` after a keep-alive reuse — nothing was spawned, so the session must launch
    /// into the live compositor or the game never starts. Only gamescope's bare spawn nests.
    fn nested_launch_started(&self) -> bool {
        false
    }
    /// How much longer this display may show nothing because the app that paints it is still
    /// starting: a managed gamescope session's Steam, through an update too. A first-frame wait
    /// shorter than this fails on a display that is fine, and a failed try costs no attempt
    /// while this is `Some`. Default `None`.
    fn first_frame_wait(&self) -> Option<std::time::Duration> {
        None
    }
    /// The compositor the last [`create`](Self::create) started runs an app other than Steam and
    /// ends with it: while it lives, so does the app. Default `false`.
    fn ends_with_app(&self) -> bool {
        false
    }
    /// A game runs in the compositor kept for this session: the acquire takes that one over, with
    /// or without gamescope's `--steam`. Default no-op.
    fn set_game_kept(&mut self, _on: bool) {}
    /// The app this request starts in a kept gamescope. The registry retires a kept one that the
    /// app can't start in ([`AppKind::starts_in`]). `None`, the default, takes every kept one.
    fn launches(&self) -> Option<AppKind> {
        None
    }
    /// The app that the last [`create`](Self::create) started its gamescope around. `Other`, the
    /// default, for one started around no app and for any other compositor.
    fn made_for(&self) -> AppKind {
        AppKind::Other
    }
    /// A guard the pool holds from before the first teardown of an acquire until its create is
    /// over. On gamescope it keeps the desktop's Steam from starting in between. Default none.
    fn hold_through_create(&self) -> Option<std::sync::Arc<dyn Send + Sync>> {
        None
    }
    /// Whether the managed session this request reuses at `mode` is lit in HDR: one that runs at
    /// `mode`, or that its compositor can move there. `None` (the default) where the host
    /// manages no session, or `mode` starts it again.
    fn managed_range(&self, _mode: Mode) -> Option<bool> {
        None
    }
    /// At most one live display of this backend may share an isolation identity. Registry retires
    /// an incompatible kept one rather than letting a second exist. Gamescope spawn: `true` — a
    /// second compositor loses the `gamescope-N` lock, and Steam's single instance then hands the
    /// URL to the older one and exits, killing the new spawn's primary child. Default `false`.
    fn sole_instance(&self) -> bool {
        false
    }
    /// Is this kept display, `node_id` on the head `output_name`, still live? Registry checks
    /// before reuse; `false` tears it down and creates fresh. Default `true` —
    /// [`mark_failed`](crate::registry::mark_failed) is the backstop if it dies between this
    /// check and first frame. gamescope checks its node (a nested session dies with the game);
    /// Hyprland and sway check the compositor still lists the head. KWin/Mutter nodes die with
    /// the compositor, already reaped by session-epoch.
    fn kept_display_alive(&mut self, _node_id: u32, _output_name: Option<&str>) -> bool {
        true
    }
    /// May the registry hand this acquire a kept display that already matched every generic
    /// reuse key (backend, isolation, shape, epoch, and the mode unless
    /// [`can_resize_kept`](Self::can_resize_kept))? `identity_slot` and `output_name` are the
    /// kept display's. Default `true`; KWin, Mutter, wlroots, Hyprland, niri and Umbriel answer
    /// through `identity::may_reuse`, the last three also refusing a head with no name.
    fn accepts_kept(&self, _identity_slot: Option<u32>, _output_name: Option<&str>) -> bool {
        true
    }
    /// May a kept display of this backend be moved to another mode in place? Gates the reuse
    /// probe, which must not offer a candidate [`resize_kept`](Self::resize_kept) would refuse.
    /// Default `false` — every other backend retires a kept display it cannot serve at the mode.
    fn can_resize_kept(&self) -> bool {
        false
    }
    /// Move the kept display on `seat` to `screen`'s mode, blocking until the compositor
    /// reports it. `false` (the default, and any refusal or timeout) leaves the caller its
    /// retire-and-spawn.
    fn resize_kept(&mut self, _seat: Option<&str>, _screen: &crate::Screen) -> bool {
        false
    }
    /// The kept display on `seat` goes to this session as `screen`, at the mode it already
    /// has. Default no-op; gamescope tells it the size of `screen`'s picture on the glass.
    fn rejoin_kept(&mut self, _seat: Option<&str>, _screen: &crate::Screen) {}
    /// Move the display this session streams to `screen`'s mode, its capture stopped, and
    /// block until the compositor reports it. The rate it runs then, in millihertz. `None`
    /// (the default, and any refusal or timeout) leaves it at its mode. `seat` is the pooled
    /// display's; one the pool does not hold has none.
    fn resize_live(&mut self, _seat: Option<&str>, _screen: &crate::Screen) -> Option<u32> {
        None
    }
}

/// Whether the session's `topology`, else `client_fp`'s ([`crate::create_topology`]), darkens
/// the desk here. `primary` logs and answers `false`: Wayland has no primary output, only a
/// focused one, and the streamed head already holds focus.
pub(crate) fn exclusive_wanted(
    tag: &str,
    topology: Option<crate::policy::Topology>,
    client_fp: Option<[u8; 32]>,
) -> bool {
    use crate::policy::Topology;
    match crate::create_topology(topology, client_fp) {
        Topology::Extend | Topology::Auto => false,
        Topology::Primary => {
            tracing::info!(
                "{tag}: `topology: primary` has no equivalent here — Wayland has no primary \
                 output, only a focused one, which the streamed head already holds. Treating it \
                 as `extend`; use `exclusive` to disable the operator's heads."
            );
            false
        }
        Topology::Exclusive => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{in_child, logged, Call, FakeDisplay};
    use std::sync::{atomic::AtomicBool, Arc};

    fn joining() -> SessionParams {
        SessionParams {
            screen: None,
            topology: None,
            client_fp: None,
            screen_of: None,
            client_hdr: None,
            display_mm: None,
            monitor_mm: None,
            hdr: false,
            hw_cursor: false,
            join_live: true,
            quit: Arc::new(AtomicBool::new(false)).into(),
            launch: None,
            game_kept: false,
            route: None,
            isolation: None,
            start_report: None,
        }
    }

    /// A join asked of a compositor that can't share is said once per backend. The setter is
    /// still handed it, so the session's outcome is what it was: a display of its own.
    #[test]
    fn a_join_a_compositor_cannot_share_is_said_once() {
        in_child(
            module_path!(),
            "a_join_a_compositor_cannot_share_is_said_once",
            &[],
            || {
                let params = joining();
                let mango = FakeDisplay::new("mango");
                let ((), said) = logged(|| {
                    params.apply(&mut *mango.boxed());
                    params.apply(&mut *mango.boxed());
                });
                assert_eq!(said.matches("live display not joined").count(), 1, "{said}");
                assert!(said.contains("WARN"), "{said}");
                assert!(said.contains(r#"backend="mango""#), "{said}");
                assert!(said.contains("can't share a live display"), "{said}");
                assert_eq!(
                    mango
                        .take_calls()
                        .iter()
                        .filter(|c| **c == Call::SetJoinLive(true))
                        .count(),
                    2,
                    "the setter is handed the join each time"
                );
                assert!(!mango.boxed().join_live(), "it opens a display of its own");

                let ((), said) = logged(|| params.apply(&mut *FakeDisplay::new("umbriel").boxed()));
                assert_eq!(said.matches("live display not joined").count(), 1, "{said}");
                assert!(said.contains(r#"backend="umbriel""#), "{said}");

                let ((), said) = logged(|| params.apply(&mut *FakeDisplay::new("kwin").boxed()));
                assert!(
                    said.is_empty(),
                    "a compositor that shares says nothing: {said}"
                );
                let alone = SessionParams {
                    join_live: false,
                    ..joining()
                };
                let ((), said) = logged(|| alone.apply(&mut *FakeDisplay::new("niri").boxed()));
                assert!(said.is_empty(), "no join asked, nothing said: {said}");
            },
        );
    }

    /// A backend that leaves head placing and scaling to the trait refuses both by its name,
    /// so the registry logs a pass that reaches it as not run.
    #[test]
    fn a_backend_that_places_no_heads_refuses_by_name() {
        struct Bare;
        impl VirtualDisplay for Bare {
            fn kind(&self) -> DisplayKind {
                DisplayKind::Own(crate::Compositor::Mango)
            }
            fn create(&mut self, _screen: &crate::Screen) -> Result<VirtualOutput> {
                anyhow::bail!("not made")
            }
        }
        let placed = Bare.place_heads(&[("PF-1".into(), 0, 0)]);
        assert_eq!(placed.unwrap_err().to_string(), "mango places no heads");
        let scaled = Bare.scale_heads(&[("PF-1".into(), 1.5)]);
        assert_eq!(scaled.unwrap_err().to_string(), "mango scales no heads");
    }
}
