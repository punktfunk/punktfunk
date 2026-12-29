//! Host-lifetime virtual-display registry (`design/display-management.md`).
//!
//! Owns display lifecycle so a display can outlive the session that created it
//! (keep-alive) and the management API can list and release kept displays.
//!
//! Windows: [`super::manager::VirtualDisplayManager`] already leases one IddCx
//! monitor; [`acquire`] is `vd.create`, [`snapshot`]/[`release`] read it.
//!
//! Linux: a per-session pool driven by [`super::lifecycle`]. Capture on the
//! default PipeWire daemon (`remote_fd == None`) stays alive with the keepalive;
//! reconnect re-attaches to the same `node_id`. Hyprland, sway and niri linger the
//! named head and give each session its own cast of it by name. A `mode_conflict: join`
//! session holds a live display with its own cast (`VirtualDisplay::join_cast`).
//!
//! [`acquire`] returns a `VirtualOutput` whose `keepalive` is a generation-stamped
//! `DisplayLease`. Dropping it releases the registry refcount; the lifecycle
//! machine decides linger vs teardown.

use anyhow::Result;

#[derive(Clone, Debug)]
pub struct DisplayInfo {
    /// Generation stamp used as the `/display/release` slot argument.
    pub slot: u64,
    pub backend: String,
    pub mode: (u32, u32, u32),
    /// `"active"` | `"lingering"` | `"pinned"`.
    pub state: String,
    /// Milliseconds until linger teardown. `None` when active or pinned.
    pub expires_in_ms: Option<u64>,
    pub sessions: u32,
    /// Cert-fp prefix / peer, when the owner tracks one.
    pub client: Option<String>,
    /// Shared-desktop group. Linux: one per backend session. Windows: always `1`.
    pub group: u32,
    /// Ordinal within the group, acquire order, 0-based.
    pub display_index: u32,
    /// Desktop-space top-left. Auto-row, or the console's manual arrangement.
    pub position: (i32, i32),
    /// The compositor's scale for it: its desktop extent is `mode` over this.
    pub scale: f64,
    /// Persistent-config / manual-layout key. `None` = shared/anonymous.
    pub identity_slot: Option<u32>,
    /// `"extend"` | `"primary"` | `"exclusive"`.
    pub topology: String,
}

/// Live display set for `/display/state`.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub displays: Vec<DisplayInfo>,
}

/// Snapshot topology string. `effective_topology` resolves `Auto`; the arm is defensive.
///
/// The HOST's answer, not any one device's: this is the snapshot `/display/state` serves,
/// and a per-device topology belongs on that device's row rather than on the whole list.
pub fn topology_str() -> String {
    use super::policy::Topology;
    match super::effective_topology(None) {
        Topology::Extend => "extend",
        Topology::Primary => "primary",
        Topology::Exclusive => "exclusive",
        Topology::Auto => "auto",
    }
    .to_string()
}

/// Lease a virtual display: reuse a matching kept output or create one. The
/// returned [`VirtualOutput`](super::VirtualOutput) holds the session capture
/// and a registry lease; the registry retains the compositor output.
///
/// The [`Screen`](super::Screen) the backend is handed is built here: `mode`, made for `who`
/// (a device, or a further screen's own identity; `None` for nobody's), on `glass`.
///
/// Windows calls `vd.create` through [`manager`](super::manager). Linux uses
/// the pool below and splits Hyprland's ScreenCast from its named output.
///
/// `quit` is the session's quit flag. Where it stops the display
/// ([`QuitFlag::stops`](super::QuitFlag::stops)), the lease drop tears down now and skips the
/// linger. A network drop leaves it unraised.
///
/// `supersedes` is the pool generation this acquire replaces (create-before-drop
/// on a mode switch). Without it the predecessor still counts as a live sibling
/// and Primary/Exclusive becomes Extend. `None` everywhere else.
///
/// Each backend reports its own pair: `Created` for a display it made, one `Released` at its
/// teardown. Linux's pool emits as it takes the entry (`pool_created`), so a create whose cast
/// then fails still pairs; the Windows manager emits as a commit adds or drops a state row.
pub fn acquire(
    vd: &mut Box<dyn super::VirtualDisplay>,
    mode: super::Mode,
    who: Option<[u8; 32]>,
    glass: super::Glass,
    quit: impl Into<super::QuitFlag>,
    supersedes: Option<u64>,
) -> Result<super::VirtualOutput> {
    let quit = quit.into();
    let screen = super::Screen::resolve(vd.kind(), mode, who, glass);
    #[cfg(target_os = "linux")]
    {
        linux::acquire(vd, &screen, quit, supersedes, false)
    }
    #[cfg(not(target_os = "linux"))]
    {
        // Windows reads quit off the backend (`VirtualDisplay::set_quit_flag`). Set here too,
        // so a caller that never set it (GameStream's Quit App) still skips linger.
        // Supersede is Linux-pool-only; the manager resizes in place.
        let _ = supersedes;
        vd.set_quit_flag(quit);
        vd.create(&screen)
    }
}

/// Move the display of `generation`, which a session streams, to `mode` in place, for the
/// screen [`acquire`] would resolve. The caller stopped its capture: the compositor's capture
/// node changes size here. `None` for the generation is a display the pool does not hold.
///
/// Answers the rate it runs then, in millihertz. `None` leaves it at its mode: another session
/// is on it, or the backend moves no display under a stream
/// ([`resize_live`](super::VirtualDisplay::resize_live)).
#[cfg(target_os = "linux")]
pub fn resize_live(
    vd: &mut dyn super::VirtualDisplay,
    generation: Option<u64>,
    mode: super::Mode,
    who: Option<[u8; 32]>,
    glass: super::Glass,
) -> Option<u32> {
    let screen = super::Screen::resolve(vd.kind(), mode, who, glass);
    linux::resize_live(vd, &screen, generation)
}

/// Pre-warm a display for a seat and keep it until a session claims it
/// (`design/steam-seats-warm-launch-implementation-plan.md` WP-S2).
///
/// Same create path as [`acquire`], so the entry carries the reuse key a session then asks for.
/// A parked display outlives the operator's `keep_alive`, does not count against `max_displays`
/// at admission, and is the first thing a create at the cap evicts.
///
/// `false` when this seat holds a display a pre-warm must not take — a live session's, another
/// colourimetry or cursor mode, or another mode on a backend that cannot be resized — and
/// nothing was warmed.
#[cfg(target_os = "linux")]
pub fn park(vd: &mut Box<dyn super::VirtualDisplay>, mode: super::Mode) -> Result<bool> {
    // A fresh compositor reports `Created` from the pool; adopting a kept display was
    // counted at its create.
    Ok(linux::park(vd, mode)?.is_some())
}

/// Arrange a display's desktop again, after its client moved one of its screens
/// ([`crate::client_screens::note`]). On Linux that is the pool's group of display `generation`,
/// none when the pool holds no generation for it, and a compositor that places its own outputs
/// is left alone. Windows' manager runs the pass inside its own transition; macOS runs it over
/// every live virtual display.
pub fn arrange(vd: &mut dyn super::VirtualDisplay, generation: Option<u64>) {
    #[cfg(target_os = "linux")]
    if let Some(generation) = generation {
        linux::arrange_again(vd, generation);
    }
    #[cfg(target_os = "windows")]
    super::manager::arrange(false);
    #[cfg(target_os = "macos")]
    crate::macos::arrange_live(None);
    #[cfg(not(target_os = "linux"))]
    let _ = (vd, generation);
}

/// The compositor of `backend` reloaded its config: the reaper puts its desktop group back as
/// the last pass left it, and switches off again what `topology: exclusive` switched off.
#[cfg(target_os = "linux")]
pub(crate) fn reloaded(backend: &'static str) {
    linux::reloaded(backend);
}

/// Arrange every desktop group again, after the operator changed the layout: a saved place
/// applies to the screens already up. `fresh` places each display as if it had just connected,
/// dropping places made by hand. On macOS a layout does nothing.
pub fn arrange_all(fresh: bool) {
    #[cfg(target_os = "linux")]
    linux::arrange_all(fresh);
    #[cfg(target_os = "windows")]
    super::manager::arrange(fresh);
    #[cfg(target_os = "macos")]
    let _ = fresh;
}

/// Isolation keys of the seats parked right now ([`park`]).
#[cfg(target_os = "linux")]
pub fn parked_isolations() -> Vec<String> {
    linux::parked_isolations()
}

/// A compositor the host started itself that a disconnect left running, as an acquire finds it.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeptCompositor {
    /// It is lit in HDR. A running gamescope can't change that.
    pub hdr: bool,
    /// Its process. `None` for the box's managed session, which systemd runs.
    pub pid: Option<u32>,
    /// It was started around an app other than Steam, and lives as long as that app.
    pub ends_with_app: bool,
}

/// The kept compositor an acquire at `mode` on `route` for `isolation` takes over once it asks
/// for the range that compositor is lit in. An acquire that asks for the other range, or whose
/// Steam launch can't run in it, ends it with every app inside. `None` where none is kept, another
/// reuse key ends it anyway, or its apps outlive the display (a desktop's).
#[cfg(target_os = "linux")]
pub fn kept_compositor(
    compositor: super::Compositor,
    route: Option<super::GamescopeRoute>,
    isolation: Option<String>,
    mode: super::Mode,
) -> Option<KeptCompositor> {
    let mut vd = super::backend(compositor).ok()?;
    vd.set_gamescope_route(route);
    linux::kept_compositor(&*vd, &isolation, mode)
}

/// Whether a display made for `isolation` still runs, so its apps may have streams open on that
/// identity's audio nodes. A kept gamescope whose game quit stays in the pool, dead.
#[cfg(target_os = "linux")]
pub fn isolation_lives(isolation: &str) -> bool {
    linux::isolation_lives(isolation)
}

/// A seat in Game Mode keeps its own gamescope through a disconnect, whatever `keep_alive`
/// says, as the box's Game Mode keeps Steam. Set by the seat host's mode switch.
#[cfg(target_os = "linux")]
static SEAT_GAME_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "linux")]
pub fn set_seat_game_mode(on: bool) {
    SEAT_GAME_MODE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether this host serves a seat that is in Game Mode.
#[cfg(target_os = "linux")]
pub(crate) fn seat_game_mode() -> bool {
    SEAT_GAME_MODE.load(std::sync::atomic::Ordering::Relaxed)
}

/// The switch to the desktop: tear down the Game Mode display a disconnect left kept.
#[cfg(target_os = "linux")]
pub fn release_seat_game_mode() -> usize {
    linux::release_seat_game_mode()
}

/// Cheap lock-read of the host's managed virtual displays.
pub fn snapshot() -> Snapshot {
    #[cfg(target_os = "windows")]
    {
        // One shared-desktop group. `identity_slot` is None for anonymous slot 0.
        let displays = super::manager::snapshot()
            .into_iter()
            .enumerate()
            .map(|(idx, i)| DisplayInfo {
                slot: i.generation,
                backend: i.backend.to_string(),
                mode: i.mode,
                state: i.state.to_string(),
                expires_in_ms: i.expires_in_ms,
                sessions: i.sessions,
                client: None,
                group: 1,
                display_index: idx as u32,
                position: i.position,
                scale: 1.0,
                identity_slot: (i.slot_id != 0).then_some(i.slot_id),
                topology: topology_str(),
            })
            .collect();
        Snapshot { displays }
    }
    #[cfg(target_os = "linux")]
    {
        Snapshot {
            displays: linux::snapshot(),
        }
    }
    #[cfg(target_os = "macos")]
    {
        Snapshot {
            displays: crate::macos::snapshot(),
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        Snapshot::default()
    }
}

/// `/display/release`: force-release kept (lingering/pinned) displays. `slot`
/// selects one by [`DisplayInfo::slot`]; `None` releases every kept display.
/// Active displays are refused. Returns the count released; the backend's teardown
/// reports the `Released` ([`acquire`]).
pub fn release(slot: Option<u64>) -> usize {
    #[cfg(target_os = "windows")]
    {
        super::manager::force_release(slot)
    }
    #[cfg(target_os = "linux")]
    {
        linux::force_release(slot)
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = slot;
        0
    }
}

/// Release the displays kept for `device` that keep the host's monitor `connector` off, which
/// lights it again ([`crate::lifecycle::frees_monitor`]). `false` when nothing was released: a
/// session uses one of them, or the host did not turn that monitor off. Blocks for the teardown.
/// On KWin it lights the one monitor a game stream has off, whoever plays. Elsewhere `false`: no
/// record says which monitors a display turned off.
pub fn relight(connector: &str, device: Option<[u8; 32]>) -> bool {
    #[cfg(target_os = "windows")]
    {
        super::manager::relight(connector, device)
    }
    #[cfg(target_os = "linux")]
    {
        let _ = device;
        crate::panel_dpms::enable_held(connector).unwrap_or_else(|e| {
            tracing::error!(connector, error = %format!("{e:#}"), "monitor did not light again");
            false
        })
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = (connector, device);
        false
    }
}

/// The desk's main monitor while a game stream has every monitor off on KWin. [`relight`] turns
/// it on.
pub fn main_monitor_off() -> Option<String> {
    #[cfg(target_os = "linux")]
    return crate::panel_dpms::held_main();
    #[cfg(not(target_os = "linux"))]
    None
}

/// Host stopping: run every display's topology restore and drop every output, active ones
/// included. Windows keeps its own manager. Returns the count torn down.
pub fn teardown_all() -> usize {
    #[cfg(target_os = "linux")]
    {
        linux::teardown_all()
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

/// Tear down a reused-but-dead pool entry by generation. The pipeline builder
/// calls this when the first frame fails on a REUSED [`acquire`] so the next
/// acquire creates fresh. No-op off Linux, if already gone (the later
/// stale-generation lease drop no-ops too), or while another session holds it.
pub fn mark_failed(generation: u64) {
    #[cfg(target_os = "linux")]
    linux::mark_failed(generation);
    #[cfg(not(target_os = "linux"))]
    let _ = generation;
}

/// Force-release a superseded kept display by generation. A mode-switch lease drop looks
/// like a disconnect, so linger/forever would keep stale-mode monitors. Called
/// once the new pipeline is up. Active entries are refused; already-gone is a
/// no-op. No-op off Linux (Windows resizes in place).
pub fn retire(generation: u64) {
    #[cfg(target_os = "linux")]
    linux::retire(generation);
    #[cfg(not(target_os = "linux"))]
    let _ = generation;
}

/// Tear down the kept displays whose compositor's pid `ends` picks, logged with `why`. An active
/// one is left alone. Blocks for the teardown.
#[cfg(target_os = "linux")]
pub fn retire_kept_compositor(why: &'static str, ends: impl Fn(u32) -> bool) {
    linux::retire_kept_compositor(why, ends);
}

/// A hold on the display of `generation` beside its owner's, for a second picture of it, and the
/// name its compositor has for it. Creates nothing: `None` once that display is not in use. When
/// the last hold is this one the display ends at once, unless a game is left running in it.
#[cfg(target_os = "linux")]
pub(crate) fn hold(generation: u64) -> Option<(crate::VirtualOutput, String)> {
    linux::hold(generation)
}

/// `out` with a cast of its own in place of the owner's.
#[cfg(target_os = "linux")]
pub(crate) fn with_cast(
    out: crate::VirtualOutput,
    cast: crate::backend::SessionCast,
) -> crate::VirtualOutput {
    linux::with_cast(out, cast)
}

/// Another session holds the display of `generation` ([`crate::VirtualOutput::pool_gen`]): a
/// `join` session shares it, or it shares its owner's. Read under the pool lock on Linux and off
/// the manager's last commit on Windows. `false` for a generation neither tracks, and elsewhere.
pub fn shared(generation: u64) -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::shared(generation)
    }
    #[cfg(target_os = "windows")]
    {
        super::manager::shared(generation)
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = generation;
        false
    }
}

/// Seat key of the pooled display with this `pool_gen` ([`crate::VirtualOutput::seat`]).
///
/// The session already carries its pool generation, so this hands the seat to the launch, the
/// exit watch and the cursor source without threading it through the pipeline. `None` for a
/// non-poolable output — discovery then falls back to unscoped.
#[cfg(target_os = "linux")]
pub fn seat_for(pool_gen: u64) -> Option<String> {
    linux::seat_for(pool_gen)
}

/// Whether the pooled display with this `pool_gen` is a gamescope with `--steam`
/// ([`super::VirtualDisplay::steam_mode`]). `true` for a display the pool doesn't hold.
#[cfg(target_os = "linux")]
pub fn steam_mode_for(pool_gen: u64) -> bool {
    linux::steam_mode_for(pool_gen)
}

/// The compositor process of the pooled display with this `pool_gen`
/// ([`crate::VirtualOutput::pid`]). A nested launch's whole tree descends from it, so a scan can
/// tell this seat's game from another seat's copy of the same title. `None` where we spawned none.
#[cfg(target_os = "linux")]
pub fn compositor_pid_for(pool_gen: u64) -> Option<u32> {
    linux::compositor_pid_for(pool_gen)
}

/// A gamescope this host spawned is kept for the game left running in it, or a session is still
/// letting go of one. The box's own session waits for it: both want Steam and the panel.
#[cfg(target_os = "linux")]
pub(crate) fn holds_game() -> bool {
    linux::holds_game()
}

/// Reap every kept display of `backend` whose compositor is gone
/// (`design/gamemode-and-dedicated-sessions.md`). Called from the session-switch
/// watcher. No-op off Linux.
pub fn invalidate_backend(backend: &str) {
    #[cfg(target_os = "linux")]
    linux::invalidate_backend(backend);
    #[cfg(not(target_os = "linux"))]
    let _ = backend;
}

/// Identity slots driving a pooled display — eviction guard for
/// [`identity::live_slot_ids`](crate::identity). Lingering/pinned count: the
/// output still exists. Linux-only.
#[cfg(target_os = "linux")]
pub(crate) fn live_identity_slots() -> std::collections::BTreeSet<u32> {
    linux::live_identity_slots()
}

/// Identity slots of the pooled displays, live or kept, in a group one of whose members was made
/// `exclusive`: the group keeps the host's monitors off until it empties
/// ([`crate::monitors_off_by`]).
#[cfg(target_os = "linux")]
pub(crate) fn dark_slots() -> Vec<Option<u32>> {
    linux::dark_slots()
}

/// Linux displays [`admission`](crate::admission) counts against `max_displays` for `req`: live
/// and pinned, less the pinned ones `req` owns, which its create reuses or retires. A lingering
/// display is left out: [`acquire`] reuses it or evicts it, so it never holds a new session out.
#[cfg(target_os = "linux")]
pub(crate) fn budget_display_count(req: Option<[u8; 32]>) -> u32 {
    linux::budget_display_count(req)
}

// The arrangement pass every system's holder of displays feeds.
pub(crate) use crate::arrangement::pass;

/// Pure pool rules (entry, group, reuse, expiry, snapshot). No OS API — `mod
/// linux` owns the global and the backend calls — so the sweep is unit-tested
/// on every host this crate builds on.
///
/// Off Linux nothing calls it; the `dead_code` allow is cfg-gated so a truly
/// dead helper still fails on Linux.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod pool {
    use std::time::{Duration, Instant};

    use super::DisplayInfo;
    use crate::lifecycle;
    use crate::policy::{Layout, Linger};
    use crate::{DisplayOwnership, Mode};

    /// One pooled display. The backend keepalive lives here so the compositor
    /// output (and its PipeWire `node_id`) outlives the session.
    pub(super) struct Entry {
        pub(super) life: lifecycle::State,
        /// Backend keepalive. Never read: holding it is the behaviour; `Drop`
        /// releases the compositor output. Deleting the field as unused would
        /// tear every pooled display down at create.
        #[allow(dead_code)]
        pub(super) keepalive: Box<dyn Send>,
        pub(super) node_id: u32,
        pub(super) preferred_mode: Option<(u32, u32, u32)>,
        /// [`VirtualOutput::refresh_mhz`] as the backend reported it at create.
        pub(super) refresh_mhz: Option<u32>,
        /// Compositor output name ([`VirtualOutput::output_name`]). Kept across
        /// reuse so the reused head answers with the same name as a fresh create.
        pub(super) output_name: Option<String>,
        /// [`VirtualOutput::input_output`], kept across reuse like `output_name`.
        pub(super) input_output: Option<String>,
        /// What a `mode_conflict: join` session casts to share this display
        /// (`VirtualDisplay::join_cast`). Unset until the backend knows it.
        pub(super) join_name: Option<crate::backend::JoinName>,
        pub(super) mode: Mode,
        /// The compositor's scale for the output at create ([`DisplayInfo::scale`]).
        pub(super) scale: f64,
        pub(super) backend: &'static str,
        /// Identity slot at create (`None` = anonymous). Kept across reuse; keys
        /// group arrangement and `/display/state`.
        pub(super) identity_slot: Option<u32>,
        /// The identity of the session that last took it ([`VirtualDisplay::client_identity`]):
        /// the client screen it shows, under any identity policy.
        pub(super) client: Option<[u8; 32]>,
        /// Topology at create ([`crate::VirtualDisplay::topology`]). Reuse requires an exact
        /// match; a kept display a claimant would take under another one is retired instead.
        pub(super) topology: Option<crate::policy::Topology>,
        /// Per-group topology restore: re-enable physicals that `exclusive`
        /// disabled. At most one entry per group holds it; teardown hands it to
        /// a sibling, and it runs only when the last member drops.
        pub(super) topology_restore: Option<Restore>,
        /// Journal seqs of the undos this display's create pushed
        /// ([`crate::topology_journal`]). A hand-off appends, so the group keeps every
        /// member's; they run, newest first, when the last member drops.
        pub(super) undo_seqs: Vec<u64>,
        /// Who owns its session: `Owned` (an output on the desktop's compositor) or
        /// `Spawned` (a compositor of its own), the two the pool keeps.
        pub(super) ownership: DisplayOwnership,
        /// Isolation identity at create (`design/gamescope-multiuser.md`). Reuse
        /// requires an exact match (EIS path + Pulse sinks baked into env).
        /// `None` = not isolated.
        pub(super) isolation: Option<String>,
        /// Session epoch at create. Reuse requires a match; linger reaps a
        /// stale-epoch entry (compositor replaced under it).
        pub(super) epoch: u64,
        /// `DisplayLease` releases only if this still matches; a stale lease
        /// (reused + re-stamped) is a no-op.
        pub(super) generation: u64,
        /// The generation this entry was created at, kept across reuse: its place in the
        /// group's row, which is where the compositor still has the output.
        pub(super) ordinal: u64,
        /// Where the last arrangement pass left the output, in desktop units. `None` before a
        /// pass, and on a desktop whose compositor places its own: the row then says.
        pub(super) place: Option<(i32, i32)>,
        /// Cursor mode at create (metadata-pointer vs compositor-embedded).
        /// Reuse requires an exact match or the pointer is missing or unforwardable.
        pub(super) hw_cursor: bool,
        /// Seat key at create ([`crate::VirtualOutput::seat`]). Kept across reuse: the reuse path
        /// is exactly the one that launches into a live compositor, so losing it there is what
        /// would deliver a launch to another seat.
        pub(super) seat: Option<String>,
        /// Our child compositor at create ([`crate::VirtualOutput::pid`]). Reuse requires it
        /// alive. Its unreaped `Child` in `keepalive` pins the pid, so it cannot be recycled.
        pub(super) pid: Option<u32>,
        /// The GPU the host pinned the compositor to at create ([`crate::VirtualOutput::gpu`]).
        /// Kept across reuse, so the capture still compares it with the encoder's.
        pub(super) gpu: Option<std::path::PathBuf>,
        /// Colourimetry at create (HDR vs SDR). Reuse requires an exact match:
        /// a kept SDR gamescope has no `--hdr-enabled`, and the reverse would
        /// negotiate 8-bit off a PQ composite.
        pub(super) hdr: bool,
        /// [`crate::VirtualDisplay::ends_with_app`] at create.
        pub(super) ends_with_app: bool,
        /// [`crate::VirtualDisplay::steam_mode`] at create. A running gamescope can't change it:
        /// a launch that needs it the other way retires a kept one.
        pub(super) steam_mode: Option<bool>,
        /// The last release left a game running in it.
        pub(super) for_game: Option<ForGame>,
        /// Pre-warmed for a seat, with no session yet ([`super::park`]). It outlives the
        /// operator's keep-alive policy, counts as spare capacity rather than a held display,
        /// and is evicted first. Cleared the moment a session claims it.
        pub(super) parked: bool,
    }

    /// A spawned compositor is the only virtual output that offers HDR. Its teardown ends the
    /// compositor a failed offer latched against, so the next spawn tries HDR again.
    impl Drop for Entry {
        fn drop(&mut self) {
            #[cfg(target_os = "linux")]
            if self.ownership == DisplayOwnership::Spawned {
                pf_frame::hdr::clear_virtual_output_hdr_latch();
            }
        }
    }

    pub(super) type Restore = Box<dyn FnOnce() + Send>;

    /// Kept generations of `backend` sharing `isolation`: what a sole-instance acquire must
    /// retire before it creates, so the backend never runs two. Active entries are never
    /// selected — a live session keeps its own compositor and this acquire creates beside it.
    pub(super) fn kept_to_retire(
        entries: &[Entry],
        backend: &str,
        isolation: &Option<String>,
    ) -> Vec<u64> {
        entries
            .iter()
            .filter(|e| {
                e.backend == backend
                    && e.isolation == *isolation
                    && matches!(
                        e.life,
                        lifecycle::State::Lingering { .. } | lifecycle::State::Pinned
                    )
            })
            .map(|e| e.generation)
            .collect()
    }

    /// Displays that count against `max_displays` at admission: everything but Lingering,
    /// parked, the ones kept for a game, and the pinned ones whose identity slot `own` says is
    /// the requester's. Lingering and parked are spare capacity — [`super::linux::acquire`] reuses
    /// one or evicts it — and the requester's own pinned display is the one its create reuses or
    /// retires. A gamescope kept for a game has no slot to tell its owner by, and each isolation
    /// keeps one at most.
    pub(super) fn budget_count(entries: &[Entry], own: impl Fn(Option<u32>) -> bool) -> u32 {
        entries
            .iter()
            .filter(|e| {
                !e.parked
                    && match e.life {
                        lifecycle::State::Lingering { .. } => false,
                        lifecycle::State::Pinned => e.for_game.is_none() && !own(e.identity_slot),
                        lifecycle::State::Idle | lifecycle::State::Active { .. } => true,
                    }
            })
            .count() as u32
    }

    /// Kept display a create evicts so the pool stays within `max`: a parked seat first — it has
    /// no session behind it — else the lingering one nearest expiry. `None` below the cap.
    /// `supersedes` does not count; its successor replaces it.
    pub(super) fn kept_to_evict(
        entries: &[Entry],
        max: u32,
        supersedes: Option<u64>,
    ) -> Option<u64> {
        let counted = entries
            .iter()
            .filter(|e| Some(e.generation) != supersedes)
            .count() as u32;
        if counted < max {
            return None;
        }
        let kept = |e: &Entry| {
            matches!(
                e.life,
                lifecycle::State::Lingering { .. } | lifecycle::State::Pinned
            )
        };
        entries
            .iter()
            .find(|e| e.parked && kept(e))
            .map(|e| e.generation)
            .or_else(|| {
                entries
                    .iter()
                    .filter_map(|e| match e.life {
                        lifecycle::State::Lingering { until } => Some((until, e.generation)),
                        _ => None,
                    })
                    .min()
                    .map(|(_, generation)| generation)
            })
    }

    /// The create slot a display's seat owns: one create at a time per backend and isolation.
    /// `None` for a shared-plane backend, which has no seat to collide on and never waits.
    pub(super) fn slot_key(backend: &str, isolation: &Option<String>) -> Option<String> {
        Some(format!("{backend}#{}", isolation.as_deref()?))
    }

    /// What a create does about its [`slot_key`] ([`super::linux::create_slot`]).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Slot {
        /// Free, or not a seat at all: create now.
        Free,
        /// This thread holds it already. A pre-warm takes the slot across its own seat check and
        /// the acquire beneath it is that same create, not a second one.
        Mine,
        /// Another thread is standing this seat up: wait, then reuse what it publishes.
        Wait,
    }

    pub(super) fn slot_state(
        busy: &[(String, std::thread::ThreadId)],
        key: &str,
        me: std::thread::ThreadId,
    ) -> Slot {
        match busy.iter().find(|(k, _)| k == key) {
            Some((_, holder)) if *holder == me => Slot::Mine,
            Some(_) => Slot::Wait,
            None => Slot::Free,
        }
    }

    /// Live display a `mode_conflict: join` session shares: Active, same backend, size and
    /// whole rate, isolation, colourimetry and epoch, and its join name known. A joiner asks
    /// in whole hertz and streams at the entry's own exact rate. The first match is the
    /// oldest, which is the session admission named. The cursor mode rides each session's
    /// own cast, so it is not a key.
    pub(super) fn join_target(
        entries: &[Entry],
        backend: &str,
        mode: Mode,
        isolation: &Option<String>,
        hdr: bool,
        cur_epoch: u64,
    ) -> Option<usize> {
        entries.iter().position(|e| {
            matches!(e.life, lifecycle::State::Active { .. })
                && e.backend == backend
                && (e.mode.width, e.mode.height, e.mode.refresh_hz)
                    == (mode.width, mode.height, mode.refresh_hz)
                && e.isolation == *isolation
                && e.hdr == hdr
                && epoch_matches(e.ownership, e.epoch, cur_epoch)
                && e.join_name.as_ref().is_some_and(|n| n.get().is_some())
        })
    }

    /// More than one session holds the display of `generation`. Joins do not re-stamp it, so
    /// owner and joiners name the same entry.
    pub(super) fn shared(entries: &[Entry], generation: u64) -> bool {
        (entries.iter()).any(|e| e.generation == generation && e.life.refs() > 1)
    }

    /// Display group: one per desktop compositor backend. A spawned compositor is a group of
    /// its own — never auto-rowed or restore-grouped with another.
    pub(super) fn group_key(backend: &str, ownership: DisplayOwnership, generation: u64) -> String {
        if ownership == DisplayOwnership::Spawned {
            format!("{backend}#{generation}")
        } else {
            backend.to_string()
        }
    }

    impl Entry {
        pub(super) fn group(&self) -> String {
            group_key(self.backend, self.ownership, self.generation)
        }

        /// The rate this display runs, in millihertz: what its backend reported, else the
        /// mode it was last set to.
        pub(super) fn rate_mhz(&self) -> u32 {
            self.refresh_mhz.unwrap_or(self.mode.millihz())
        }
    }

    /// Group membership for restore hand-off, first-in-group, and layout.
    ///
    /// `supersedes` is the display a mode switch is replacing (create-before-drop).
    /// It is still Active but leaving; counting it would make the newcomer defer
    /// topology and auto-row one width to the right on every resize.
    ///
    /// Lifecycle is ignored: a lingering/pinned entry still occupies desktop
    /// space. Only first-in-group adds a liveness term (live sessions, not outputs).
    pub(super) fn in_group(e: &Entry, group: &str, supersedes: Option<u64>) -> bool {
        Some(e.generation) != supersedes && e.group() == group
    }

    /// Move a departing display's topology restore onto a same-[group](in_group)
    /// sibling, or return it if the group is empty so the caller runs it
    /// before dropping the keepalive (the compositor must not see zero outputs).
    ///
    /// `group` is the departing display's [`Entry::group`]: keyed on backend alone, a
    /// spawned compositor's restore would float onto another client's spawn.
    pub(super) fn hand_off_restore(
        remaining: &mut [Entry],
        group: &str,
        restore: Option<Restore>,
    ) -> Option<Restore> {
        let action = restore?;
        // At most one restore per group, so any surviving sibling has `None`.
        match heir(remaining, group) {
            Some(sibling) => {
                sibling.topology_restore = Some(action);
                None
            }
            None => Some(action), // group empty: caller runs it now
        }
    }

    /// The member that inherits what a departing display held: any sibling of its
    /// [group](in_group) still in `remaining`, or none when the group is empty.
    fn heir<'a>(remaining: &'a mut [Entry], group: &str) -> Option<&'a mut Entry> {
        remaining.iter_mut().find(|e| in_group(e, group, None))
    }

    /// Move a departing display's journal seqs onto a same-[group](in_group) sibling, or
    /// return them if the group is empty so the caller runs them before dropping the
    /// keepalive. Appends, unlike [`hand_off_restore`]: every member's undo survives.
    pub(super) fn hand_off_undo(remaining: &mut [Entry], group: &str, seqs: Vec<u64>) -> Vec<u64> {
        if seqs.is_empty() {
            return seqs;
        }
        match heir(remaining, group) {
            Some(sibling) => {
                sibling.undo_seqs.extend(seqs);
                Vec::new()
            }
            None => seqs,
        }
    }

    /// Whether this entry's session epoch still matches for reuse/expiry.
    /// Epoch tracks the desktop compositor; a stale-epoch kept output is a
    /// corpse. A spawned compositor is exempt: its node lives with its child, unrelated
    /// to the desktop compositor. Liveness is `kept_display_alive` + `mark_failed`.
    pub(super) fn epoch_matches(
        ownership: DisplayOwnership,
        entry_epoch: u64,
        cur_epoch: u64,
    ) -> bool {
        ownership == DisplayOwnership::Spawned || entry_epoch == cur_epoch
    }

    /// Keys a kept display must match for an acquire to take it, beside its lifecycle and
    /// whatever the backend itself says. `resizable` drops the mode from the set: a display the
    /// host can move to another mode under a live compositor is not *at* a mode, it is *set to*
    /// one. Colourimetry and cursor mode stay keys — both are baked before the display exists.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn reuse_keys_match(
        e: &Entry,
        backend: &str,
        mode: Mode,
        isolation: &Option<String>,
        hw_cursor: bool,
        hdr: bool,
        cur_epoch: u64,
        resizable: bool,
    ) -> bool {
        e.backend == backend
            && (e.mode == mode || resizable)
            && e.isolation == *isolation
            && e.hw_cursor == hw_cursor
            && e.hdr == hdr
            && epoch_matches(e.ownership, e.epoch, cur_epoch)
    }

    /// Whether a kept display's GPU pin is still where a new spawn would pin. One on another GPU
    /// is left for the create below to retire, so the game moves to the session GPU.
    pub(super) fn pin_current(e: &Entry) -> bool {
        #[cfg(target_os = "linux")]
        return e.gpu.as_deref().is_none_or(|pinned| {
            pf_gpu::session::session_gpu(true).is_some_and(|now| now.node() == pinned)
        });
        #[cfg(not(target_os = "linux"))]
        {
            let _ = e;
            true
        }
    }

    /// What an acquire does with the kept display it picked.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Kept {
        Reuse,
        /// Sound, just not at this mode: leave it kept and let the create below retire it.
        Spawn,
        /// Its compositor is gone. Drop it and hand its topology restore on.
        Dead,
    }

    /// `resized` is the compositor's own answer to a mode it was asked to take; a refusal or a
    /// timeout is `false`, and then this is the retire-and-spawn of a mode mismatch.
    pub(super) fn kept_verdict(alive: bool, resized: bool) -> Kept {
        match (alive, resized) {
            (false, _) => Kept::Dead,
            (true, false) => Kept::Spawn,
            (true, true) => Kept::Reuse,
        }
    }

    /// One display a seat already holds, as a pre-warm reads it: live session, (HDR, hardware
    /// cursor), mode.
    pub(super) type Held = (bool, (bool, bool), Mode);

    /// The mode a pre-warm parks this seat at, or `None` to leave the seat alone.
    ///
    /// A live session's compositor is never taken: a second spawn fights its socket lock and its
    /// Steam. Another colourimetry or cursor mode would be retired, trading a warm Steam for a
    /// colder one. A kept one at another mode is the seat's warm Steam already once the mode can
    /// be changed under it, so it is adopted where it stands instead.
    pub(super) fn park_mode_for(
        held: &[Held],
        shape: (bool, bool),
        mode: Mode,
        resizable: bool,
    ) -> Option<Mode> {
        if held
            .iter()
            .any(|(live, kept_shape, _)| *live || *kept_shape != shape)
        {
            return None;
        }
        match held.iter().find(|(_, _, kept)| *kept != mode) {
            Some(_) if !resizable => None,
            Some((_, _, kept)) => Some(*kept),
            None => Some(mode),
        }
    }

    /// Entries taken out of the pool, and the topology restores of the groups they emptied.
    /// The caller runs the restores, then drops the entries, both outside the pool lock.
    pub(super) struct Drained {
        pub(super) entries: Vec<Entry>,
        pub(super) restores: Vec<Restore>,
        /// Each emptied group's journal seqs, by backend.
        pub(super) undos: Vec<(&'static str, Vec<u64>)>,
    }

    /// Remove every entry `pred` selects. Each removal [hands its restore
    /// off](hand_off_restore) to a sibling still in the pool, so this stays one in-place pass:
    /// the heir is picked from what remains at that removal.
    pub(super) fn drain_where(
        entries: &mut Vec<Entry>,
        mut pred: impl FnMut(&mut Entry) -> bool,
    ) -> Drained {
        let mut out = Drained {
            entries: Vec::new(),
            restores: Vec::new(),
            undos: Vec::new(),
        };
        let mut i = 0;
        while i < entries.len() {
            if pred(&mut entries[i]) {
                let mut e = entries.remove(i);
                let group = e.group();
                if let Some(r) = hand_off_restore(entries, &group, e.topology_restore.take()) {
                    out.restores.push(r);
                }
                let seqs = hand_off_undo(entries, &group, std::mem::take(&mut e.undo_seqs));
                if !seqs.is_empty() {
                    out.undos.push((e.backend, seqs));
                }
                out.entries.push(e);
            } else {
                i += 1;
            }
        }
        out
    }

    /// Take entries past their linger deadline, and kept (non-Active) desktop displays whose
    /// epoch is stale: the compositor was replaced, so the node id is a corpse. A spawned
    /// compositor is exempt (`epoch_matches`); Active stays for its session's rebuild.
    pub(super) fn take_expired(entries: &mut Vec<Entry>, now: Instant, cur_epoch: u64) -> Drained {
        drain_where(entries, |e| {
            let dead_epoch = !epoch_matches(e.ownership, e.epoch, cur_epoch)
                && !matches!(e.life, lifecycle::State::Active { .. });
            e.life.poll_expiry(now) || dead_epoch
        })
    }

    /// Least time a display left to its game stays without one. A launcher that hands over to its
    /// game, and the record of a game that starts itself again, are back within this.
    pub(super) const HANDOVER: Duration = Duration::from_secs(10);

    /// How long a display released with `linger` stays once the game left running in it is over.
    /// `Forever` waits for no game.
    pub(super) fn game_window(linger: Linger) -> Option<Duration> {
        match linger {
            Linger::Immediate => Some(HANDOVER),
            Linger::For(window) => Some(window.max(HANDOVER)),
            Linger::Forever => None,
        }
    }

    /// A display left to its game.
    pub(super) struct ForGame {
        /// How long it stays once that game is over ([`game_window`]).
        pub(super) window: Duration,
        /// When the monitors its exclusive topology darkened come back on.
        pub(super) relight: Instant,
        /// The device that left it may still play here. Once it may not, the display closes.
        pub(super) access: lifecycle::Access,
    }

    /// Whether `e` is kept for a game, or was until that game ended.
    pub(super) fn kept_for_game(e: &Entry) -> bool {
        let kept = matches!(
            e.life,
            lifecycle::State::Pinned | lifecycle::State::Lingering { .. }
        );
        kept && e.for_game.is_some()
    }

    /// Apply a look at the displays kept for a game ([`lifecycle::State::follow_game`]). `looked`
    /// pairs generations with whether a game runs, so a display a session took since is left alone.
    pub(super) fn keep_for_game(entries: &mut [Entry], now: Instant, looked: &[(u64, bool)]) {
        for e in entries {
            let game = looked.iter().find(|l| l.0 == e.generation).map(|l| l.1);
            if let (Some(left), Some(runs)) = (&e.for_game, game) {
                e.life.follow_game(runs, now + left.window);
            }
        }
    }

    /// Linger a release applies. A parked seat has no owner yet, so it outlives a `keep_alive`
    /// that may be Off — the budget, `/display/release`, a dead compositor or the host stopping
    /// are what end it.
    pub(super) fn release_linger(parked: bool, force_immediate: bool, policy: Linger) -> Linger {
        if parked {
            Linger::Forever
        } else {
            lifecycle::effective_linger(force_immediate, policy)
        }
    }

    /// A seat's own Game Mode display, which a release keeps like a parked one: its spawned
    /// gamescope while the seat is in Game Mode. A light seat's is isolated and keeps the
    /// console's rules.
    pub(super) fn is_seat_game_mode(e: &Entry, seat_game_mode: bool) -> bool {
        seat_game_mode && e.ownership == DisplayOwnership::Spawned && e.isolation.is_none()
    }

    /// Flattened live/kept row so group/layout math runs outside the pool lock.
    pub(super) struct Row {
        pub(super) generation: u64,
        /// [`Entry::ordinal`]: the row order.
        pub(super) ordinal: u64,
        pub(super) backend: &'static str,
        pub(super) ownership: DisplayOwnership,
        pub(super) mode: Mode,
        pub(super) scale: f64,
        pub(super) identity_slot: Option<u32>,
        pub(super) state: &'static str,
        pub(super) expires_in_ms: Option<u64>,
        pub(super) sessions: u32,
        /// [`Entry::place`].
        pub(super) place: Option<(i32, i32)>,
    }

    /// Assign stable group ids: known keys keep their id, new ones take `next`,
    /// gone keys are dropped. Do not use sorted-list index — a `gamescope#N`
    /// key sorts ahead of `"kwin"` and would renumber the desktop. Prune live
    /// keys or per-spawn ids accumulate for the process lifetime.
    pub(super) fn assign_group_ids(
        known: &mut std::collections::BTreeMap<String, u32>,
        next: &mut u32,
        keys: &[String],
    ) {
        known.retain(|k, _| keys.iter().any(|live| live == k));
        for k in keys {
            if !known.contains_key(k) {
                known.insert(k.clone(), *next);
                *next += 1;
            }
        }
    }

    /// `/display/state` view: rows grouped by [`group_key`], ordered by creation
    /// ([`Row::ordinal`]), positions from [`layout`](crate::layout). Pure for tests.
    pub(super) fn assemble_displays(
        rows: Vec<Row>,
        layout_policy: &Layout,
        topology: &str,
        ids: &std::collections::BTreeMap<String, u32>,
    ) -> Vec<DisplayInfo> {
        use crate::layout::{self, Member};

        let mut keys: Vec<String> = rows
            .iter()
            .map(|r| group_key(r.backend, r.ownership, r.generation))
            .collect();
        keys.sort();
        keys.dedup();

        let mut out: Vec<DisplayInfo> = Vec::new();
        for key in keys.iter() {
            let mut idx: Vec<usize> = rows
                .iter()
                .enumerate()
                .filter(|(_, row)| &group_key(row.backend, row.ownership, row.generation) == key)
                .map(|(i, _)| i)
                .collect();
            idx.sort_by_key(|&i| rows[i].ordinal);
            let members: Vec<Member> = idx
                .iter()
                .map(|&i| Member {
                    identity_slot: rows[i].identity_slot,
                    width: layout::desktop_extent(rows[i].mode.width.into(), rows[i].scale),
                })
                .collect();
            let places = layout::arrange(&members, layout_policy);
            for (ord, &i) in idx.iter().enumerate() {
                let row = &rows[i];
                let p = places[ord];
                out.push(DisplayInfo {
                    slot: row.generation,
                    backend: row.backend.to_string(),
                    mode: (row.mode.width, row.mode.height, row.mode.refresh_hz),
                    state: row.state.to_string(),
                    expires_in_ms: row.expires_in_ms,
                    sessions: row.sessions,
                    client: None,
                    // 0 = ungrouped. The caller derives `ids` from these rows;
                    // panicking a mgmt read would be worse than a missing key.
                    group: ids.get(key).copied().unwrap_or(0),
                    display_index: ord as u32,
                    position: row.place.unwrap_or((p.x, p.y)),
                    scale: row.scale,
                    identity_slot: row.identity_slot,
                    topology: topology.to_string(),
                });
            }
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::policy::{Layout, LayoutMode, Position};
        use std::collections::BTreeMap;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        /// Dummy keepalive; `hand_off_restore` only reads backend, generation, restore.
        fn test_entry(backend: &'static str, generation: u64, restore: Option<Restore>) -> Entry {
            Entry {
                life: lifecycle::State::default(),
                keepalive: Box::new(()),
                node_id: 0,
                preferred_mode: None,
                refresh_mhz: None,
                output_name: None,
                input_output: None,
                join_name: None,
                mode: Mode {
                    width: 1920,
                    height: 1080,
                    refresh_hz: 60,
                    refresh_mhz: 0,
                },
                scale: 1.0,
                backend,
                identity_slot: None,
                client: None,
                topology: None,
                topology_restore: restore,
                undo_seqs: Vec::new(),
                ownership: DisplayOwnership::Owned,
                isolation: None,
                seat: None,
                pid: None,
                gpu: None,
                epoch: 0,
                generation,
                ordinal: generation,
                place: None,
                hw_cursor: false,
                hdr: false,
                ends_with_app: false,
                steam_mode: None,
                for_game: None,
                parked: false,
            }
        }

        /// Keep-alive runs from the first scan without a game, and a game that comes back ends it.
        /// A display that was not looked at, that streams, or that no release left to a game keeps
        /// its state.
        #[test]
        fn a_display_left_to_its_game_lingers_after_it() {
            let secs = Duration::from_secs;
            assert_eq!(game_window(Linger::Immediate), Some(secs(10)));
            assert_eq!(game_window(Linger::For(secs(2))), Some(secs(10)));
            assert_eq!(game_window(Linger::For(secs(300))), Some(secs(300)));
            assert_eq!(game_window(Linger::Forever), None);

            let t0 = Instant::now();
            let mut es = [test_entry("gamescope", 7, None)];
            es[0].life = lifecycle::State::Pinned;
            keep_for_game(&mut es, t0, &[(7, false)]);
            assert_eq!(es[0].life, lifecycle::State::Pinned, "kept until released");
            es[0].for_game = Some(ForGame {
                window: secs(20),
                relight: t0,
                access: Default::default(),
            });
            keep_for_game(&mut es, t0, &[(7, true)]);
            keep_for_game(&mut es, t0, &[(8, false)]);
            assert_eq!(es[0].life, lifecycle::State::Pinned);
            let until = t0 + secs(22);
            keep_for_game(&mut es, t0 + secs(2), &[(7, false)]);
            keep_for_game(&mut es, t0 + secs(4), &[(7, false)]);
            assert_eq!(es[0].life, lifecycle::State::Lingering { until });
            keep_for_game(&mut es, t0 + secs(6), &[(7, true)]);
            assert_eq!(es[0].life, lifecycle::State::Pinned);
            es[0].life = lifecycle::State::Active { refs: 1 };
            keep_for_game(&mut es, t0 + secs(8), &[(7, false)]);
            assert_eq!(es[0].life, lifecycle::State::Active { refs: 1 });
        }

        /// A compositor of its own, as a gamescope bare spawn reports.
        fn spawned(mut e: Entry) -> Entry {
            e.ownership = DisplayOwnership::Spawned;
            e
        }

        fn flag_restore(flag: &Arc<AtomicBool>) -> Restore {
            let f = flag.clone();
            Box::new(move || f.store(true, Ordering::SeqCst))
        }

        /// Snapshot-style group ids from an empty map so tests do not share state.
        fn ids_for(rows: &[Row]) -> BTreeMap<String, u32> {
            let mut known = BTreeMap::new();
            let mut next = 1;
            ids_into(&mut known, &mut next, rows);
            known
        }

        /// Like `ids_for` but against a carried map (stability across two assemblies).
        fn ids_into(known: &mut BTreeMap<String, u32>, next: &mut u32, rows: &[Row]) {
            let mut keys: Vec<String> = rows
                .iter()
                .map(|r| group_key(r.backend, r.ownership, r.generation))
                .collect();
            keys.sort();
            keys.dedup();
            assign_group_ids(known, next, &keys);
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn tearing_down_gamescope_rearms_its_hdr_but_not_the_portal_latch() {
            use pf_frame::hdr::{hdr_capture_failed, note_hdr_capture_failed, HdrSource};
            note_hdr_capture_failed(HdrSource::VirtualOutput);
            note_hdr_capture_failed(HdrSource::PortalMonitor);
            drop(spawned(test_entry("gamescope", 1, None)));
            assert!(!hdr_capture_failed(HdrSource::VirtualOutput));
            assert!(hdr_capture_failed(HdrSource::PortalMonitor));
        }

        /// A parked seat survives `keep_alive: off`, which is what every other display on that
        /// host tears down on. Once a session claims it the policy applies again.
        #[test]
        fn a_parked_seat_outlives_a_keep_alive_that_is_off() {
            for quit in [false, true] {
                assert_eq!(
                    release_linger(true, quit, Linger::Immediate),
                    Linger::Forever
                );
            }
            assert_eq!(
                release_linger(false, false, Linger::Immediate),
                Linger::Immediate
            );
        }

        /// Only the seat's own gamescope, and only while the seat is in Game Mode.
        #[test]
        fn a_seats_game_mode_display_is_its_unisolated_gamescope() {
            let own = spawned(test_entry("gamescope", 1, None));
            assert!(is_seat_game_mode(&own, true));
            assert!(!is_seat_game_mode(&own, false));
            let mut light = spawned(test_entry("gamescope", 2, None));
            light.isolation = Some("ab12cd34".into());
            assert!(!is_seat_game_mode(&light, true));
            assert!(!is_seat_game_mode(&test_entry("kwin", 3, None), true));
        }

        #[test]
        fn join_shares_only_a_live_named_display_at_the_same_mode() {
            let m = Mode {
                width: 1920,
                height: 1080,
                refresh_hz: 60,
                refresh_mhz: 0,
            };
            let live = |generation, name: Option<&str>| {
                let mut e = test_entry("hyprland", generation, None);
                e.life.acquire();
                e.join_name = name.map(|n| Arc::new(std::sync::OnceLock::from(n.to_string())));
                e
            };
            let mut kept = live(1, Some("PF-1-1"));
            kept.life.release(Instant::now(), Linger::Forever);
            // Mutter names its monitor after `create` returns.
            let mut naming = live(3, None);
            naming.join_name = Some(Arc::new(std::sync::OnceLock::new()));
            let pool = vec![
                kept,
                live(2, None),
                naming,
                live(4, Some("PF-1-4")),
                live(5, Some("PF-1-5")),
            ];
            assert_eq!(join_target(&pool, "hyprland", m, &None, false, 0), Some(3));
            pool[2]
                .join_name
                .as_ref()
                .unwrap()
                .set("Meta-0".into())
                .unwrap();
            assert_eq!(join_target(&pool, "hyprland", m, &None, false, 0), Some(2));
            let other = Mode { width: 1280, ..m };
            assert_eq!(join_target(&pool, "hyprland", other, &None, false, 0), None);
            // A joiner asks in whole hertz; an owner at 59.94 Hz still takes it.
            let exact = Mode::exact(1920, 1080, 59_940);
            assert_eq!(
                join_target(&pool, "hyprland", exact, &None, false, 0),
                Some(2)
            );
            let iso = Some("seat-2".to_string());
            assert_eq!(join_target(&pool, "hyprland", m, &iso, false, 0), None);
            assert_eq!(join_target(&pool, "hyprland", m, &None, true, 0), None);
            assert_eq!(join_target(&pool, "hyprland", m, &None, false, 1), None);
            assert_eq!(join_target(&pool, "kwin", m, &None, false, 0), None);
            let mut pool = pool;
            for e in &mut pool {
                e.mode = exact;
            }
            assert_eq!(join_target(&pool, "hyprland", m, &None, false, 0), Some(2));
            let fifty = Mode {
                refresh_hz: 50,
                ..m
            };
            assert_eq!(join_target(&pool, "hyprland", fifty, &None, false, 0), None);
        }

        /// A display is shared while a second hold is on it: a joiner's beside its owner's.
        /// A kept display and an unknown generation are nobody's.
        #[test]
        fn a_display_is_shared_while_a_second_session_holds_it() {
            let mut pool = vec![test_entry("kwin", 1, None), test_entry("kwin", 2, None)];
            pool[0].life.acquire();
            pool[1].life.acquire();
            assert!(!shared(&pool, 1), "its owner alone");
            pool[0].life.acquire();
            assert!(shared(&pool, 1), "owner and joiner");
            assert!(!shared(&pool, 2), "another display");
            assert!(!shared(&pool, 9), "no such display");
            pool[0].life.release(Instant::now(), Linger::Forever);
            assert!(!shared(&pool, 1), "one of the two left");
            pool[0].life.release(Instant::now(), Linger::Forever);
            assert!(!shared(&pool, 1), "kept");
        }

        #[test]
        fn topology_restore_floats_to_a_sibling_then_runs_on_the_last_teardown() {
            let ran = Arc::new(AtomicBool::new(false));
            let mut pool = vec![
                test_entry("kwin", 1, Some(flag_restore(&ran))),
                test_entry("kwin", 2, None),
            ];

            let mut e1 = pool.remove(0);
            let out = hand_off_restore(&mut pool, "kwin", e1.topology_restore.take());
            assert!(out.is_none(), "transferred, not run");
            assert!(!ran.load(Ordering::SeqCst));
            assert!(pool[0].topology_restore.is_some());

            let mut e2 = pool.remove(0);
            let out = hand_off_restore(&mut pool, "kwin", e2.topology_restore.take());
            let action = out.expect("group empty → run the restore");
            assert!(!ran.load(Ordering::SeqCst), "not run yet");
            action();
            assert!(ran.load(Ordering::SeqCst), "runs on the last drop");
        }

        #[test]
        fn single_session_topology_restore_runs_on_its_own_teardown() {
            let ran = Arc::new(AtomicBool::new(false));
            let mut pool = vec![test_entry("kwin", 1, Some(flag_restore(&ran)))];
            let mut e = pool.remove(0);
            let action = hand_off_restore(&mut pool, "kwin", e.topology_restore.take())
                .expect("last (only) member → run");
            action();
            assert!(ran.load(Ordering::SeqCst));
        }

        #[test]
        fn tearing_down_a_non_carrier_first_leaves_the_restore_for_last() {
            let ran = Arc::new(AtomicBool::new(false));
            // Gen 1 has no restore: a later exclusive session found physicals already off.
            let mut pool = vec![
                test_entry("kwin", 1, None),
                test_entry("kwin", 2, Some(flag_restore(&ran))),
            ];
            let mut e1 = pool.remove(0);
            assert!(hand_off_restore(&mut pool, "kwin", e1.topology_restore.take()).is_none());
            assert!(pool[0].topology_restore.is_some());
            let mut e2 = pool.remove(0);
            hand_off_restore(&mut pool, "kwin", e2.topology_restore.take())
                .expect("last member → run")();
            assert!(ran.load(Ordering::SeqCst));
        }

        /// Journal seqs float like a restore, but every member's survive the hand-off: a group
        /// in which two creates each disabled heads re-enables both sets at the end.
        #[test]
        fn journal_seqs_float_to_a_sibling_and_every_members_survive() {
            let mut pool = vec![test_entry("wlroots", 2, None)];
            pool[0].undo_seqs = vec![3];
            assert!(hand_off_undo(&mut pool, "wlroots", vec![1, 2]).is_empty());
            assert_eq!(pool[0].undo_seqs, [3, 1, 2]);
            let mut last = pool.pop().expect("the heir");
            assert_eq!(
                hand_off_undo(&mut pool, "wlroots", std::mem::take(&mut last.undo_seqs)),
                [3, 1, 2],
                "group empty: the caller runs them"
            );
            assert!(hand_off_undo(&mut pool, "wlroots", Vec::new()).is_empty());
            let mut other = vec![test_entry("kwin", 5, None)];
            assert_eq!(hand_off_undo(&mut other, "wlroots", vec![9]), [9]);
            assert!(other[0].undo_seqs.is_empty(), "never across backends");
        }

        #[test]
        fn restore_never_floats_across_backends() {
            let ran = Arc::new(AtomicBool::new(false));
            let mut pool = vec![test_entry("mutter", 2, None)];
            let out = hand_off_restore(&mut pool, "kwin", Some(flag_restore(&ran)));
            assert!(out.is_some(), "no same-backend sibling → return to run");
            assert!(
                pool[0].topology_restore.is_none(),
                "restore must not cross into another backend's group"
            );
        }

        /// A kept spawn is retired so the acquire that follows never runs a second one.
        /// A second gamescope takes the next `gamescope-N` socket, but Steam's single instance
        /// hands the URL to the older one and exits, killing the new spawn's primary child.
        #[test]
        fn a_sole_instance_acquire_retires_every_kept_sibling() {
            let mut pinned = test_entry("gamescope", 1, None);
            pinned.life = lifecycle::State::Pinned;
            let mut lingering = test_entry("gamescope", 2, None);
            lingering.life = lifecycle::State::Lingering {
                until: Instant::now() + std::time::Duration::from_secs(60),
            };
            let pool = vec![pinned, lingering, test_entry("kwin", 3, None)];
            assert_eq!(kept_to_retire(&pool, "gamescope", &None), vec![1, 2]);
        }

        /// An Active gamescope belongs to a live session — never retired under it.
        #[test]
        fn a_sole_instance_acquire_never_retires_a_live_session() {
            let mut active = test_entry("gamescope", 1, None);
            active.life.acquire();
            let pool = vec![active];
            assert!(kept_to_retire(&pool, "gamescope", &None).is_empty());
        }

        /// A lingering display never holds a session out: admission skips it, and a create at
        /// the cap evicts the one nearest expiry. Live and pinned displays are never evicted.
        #[test]
        fn a_create_at_the_cap_evicts_the_lingering_display_nearest_expiry() {
            use std::time::Duration;
            let now = Instant::now();
            let mut live = test_entry("hyprland", 1, None);
            live.life.acquire();
            let mut late = test_entry("hyprland", 2, None);
            late.life = lifecycle::State::Lingering {
                until: now + Duration::from_secs(60),
            };
            let mut soon = test_entry("hyprland", 3, None);
            soon.life = lifecycle::State::Lingering {
                until: now + Duration::from_secs(5),
            };
            let pool = vec![live, late, soon];
            assert_eq!(budget_count(&pool, |_| false), 1);
            assert_eq!(kept_to_evict(&pool, 4, None), None);
            assert_eq!(kept_to_evict(&pool, 3, None), Some(3));
            // A mode switch replacing gen 1 does not push the pool to the cap.
            assert_eq!(kept_to_evict(&pool, 3, Some(1)), None);

            let mut pinned = test_entry("hyprland", 4, None);
            pinned.life = lifecycle::State::Pinned;
            let full = vec![pool.into_iter().next().unwrap(), pinned];
            assert_eq!(budget_count(&full, |_| false), 2);
            assert_eq!(kept_to_evict(&full, 2, None), None);
        }

        /// The requester's own pinned display is the one its create takes back, so its own
        /// admission leaves it out. Its live display and another client's pinned one count.
        #[test]
        fn the_budget_leaves_out_only_the_requesters_own_pinned_display() {
            let mut live = test_entry("kwin", 1, None);
            live.life.acquire();
            live.identity_slot = Some(7);
            let mut own = test_entry("kwin", 2, None);
            own.life = lifecycle::State::Pinned;
            own.identity_slot = Some(7);
            let mut theirs = test_entry("kwin", 3, None);
            theirs.life = lifecycle::State::Pinned;
            theirs.identity_slot = Some(8);
            let pool = vec![live, own, theirs];
            assert_eq!(budget_count(&pool, |_| false), 3);
            assert_eq!(budget_count(&pool, |slot| slot == Some(7)), 2);
            let mut pool = pool;
            pool[2].for_game = Some(ForGame {
                window: HANDOVER,
                relight: Instant::now(),
                access: Default::default(),
            });
            assert_eq!(budget_count(&pool, |_| false), 2, "kept for its game");
        }

        /// A create waits out another thread's on the same seat — the pre-warm and that device's
        /// own connect, which would otherwise leave two Steams under one home. Its own thread is
        /// never waited on (the pre-warm re-enters through `acquire`), a different seat is never
        /// delayed, and a shared-plane backend is not keyed at all.
        #[test]
        fn a_create_waits_only_for_another_thread_on_the_same_seat() {
            let cafe = slot_key("gamescope", &Some("cafe0123@/seats/cafe0123".into()))
                .expect("a seat is keyed");
            let beef =
                slot_key("gamescope", &Some("beef4567@/seats/beef4567".into())).expect("keyed");
            assert_ne!(cafe, beef);
            assert_eq!(slot_key("kwin", &None), None, "shared planes never wait");

            let me = std::thread::current().id();
            // `me` is still running, so its id cannot have been handed to that thread.
            let other = std::thread::spawn(|| std::thread::current().id())
                .join()
                .expect("the probe thread");
            let busy = vec![(cafe.clone(), other)];
            assert_eq!(slot_state(&busy, &cafe, me), Slot::Wait);
            assert_eq!(slot_state(&busy, &beef, me), Slot::Free);
            assert_eq!(slot_state(&[], &cafe, me), Slot::Free);
            assert_eq!(slot_state(&[(cafe.clone(), me)], &cafe, me), Slot::Mine);
        }

        /// A parked seat is spare capacity: it holds no session out at admission, and a create
        /// at the cap takes it before any lingering display.
        #[test]
        fn a_create_at_the_cap_evicts_a_parked_seat_first() {
            use std::time::Duration;
            let mut live = test_entry("gamescope", 1, None);
            live.life.acquire();
            let mut lingering = test_entry("gamescope", 2, None);
            lingering.life = lifecycle::State::Lingering {
                until: Instant::now() + Duration::from_secs(5),
            };
            let mut parked = test_entry("gamescope", 3, None);
            parked.life = lifecycle::State::Pinned;
            parked.parked = true;
            let pool = vec![live, lingering, parked];
            assert_eq!(
                budget_count(&pool, |_| false),
                1,
                "only the live session is held"
            );
            assert_eq!(kept_to_evict(&pool, 3, None), Some(3));
            // Parked but not yet released by its own acquire: the force-release would refuse
            // it, so the lingering display is what a create at the cap can actually take.
            let mut warming = test_entry("gamescope", 4, None);
            warming.life.acquire();
            warming.parked = true;
            let pool = vec![
                pool.into_iter().nth(1).expect("the lingering entry"),
                warming,
            ];
            assert_eq!(kept_to_evict(&pool, 2, None), Some(2));
        }

        /// The whole of what runtime resize changes about reuse: the mode stops being a key.
        /// Everything baked before the display exists still retires a kept display.
        #[test]
        fn only_the_mode_stops_being_a_reuse_key_when_a_display_can_be_resized() {
            let want = Mode {
                width: 1920,
                height: 1080,
                refresh_hz: 60,
                refresh_mhz: 0,
            };
            let other = Mode {
                width: 1280,
                height: 720,
                refresh_hz: 60,
                refresh_mhz: 0,
            };
            let mut e = test_entry("gamescope", 1, None);
            e.mode = other;
            e.isolation = Some("seat-a".into());
            let keys = |e: &Entry, mode, resizable| {
                reuse_keys_match(
                    e,
                    "gamescope",
                    mode,
                    &Some("seat-a".into()),
                    false,
                    false,
                    0,
                    resizable,
                )
            };
            assert!(
                !keys(&e, want, false),
                "today: another mode is another display"
            );
            assert!(keys(&e, want, true), "resize: the mode is set, not fixed");
            assert!(
                keys(&e, other, false),
                "the same mode never needed a resize"
            );

            for spoil in [
                |e: &mut Entry| e.hdr = true,
                |e: &mut Entry| e.hw_cursor = true,
                |e: &mut Entry| e.isolation = Some("seat-b".into()),
            ] {
                let mut wrong = test_entry("gamescope", 1, None);
                wrong.mode = other;
                wrong.isolation = Some("seat-a".into());
                spoil(&mut wrong);
                assert!(
                    !keys(&wrong, want, true) && !keys(&wrong, other, true),
                    "resize moves a display, it does not re-plan one"
                );
            }
        }

        /// The compositor's own answer decides. A refusal or a timeout is the retire-and-spawn of
        /// a mode mismatch; only a dead one is dropped where it stands.
        #[test]
        fn a_kept_display_that_will_not_take_the_mode_is_spawned_past_not_buried() {
            assert_eq!(kept_verdict(true, true), Kept::Reuse);
            assert_eq!(kept_verdict(true, false), Kept::Spawn);
            assert_eq!(kept_verdict(false, true), Kept::Dead);
            assert_eq!(kept_verdict(false, false), Kept::Dead);
        }

        /// A pre-warm parks at the record's mode, adopts a kept seat where it stands once the
        /// mode can be changed under it, and never touches a live session or another shape.
        #[test]
        fn a_pre_warm_adopts_a_kept_seat_only_where_the_mode_can_still_change() {
            let record = Mode {
                width: 1280,
                height: 720,
                refresh_hz: 60,
                refresh_mhz: 0,
            };
            let kept = Mode {
                width: 1920,
                height: 1080,
                refresh_hz: 120,
                refresh_mhz: 0,
            };
            let sdr = (false, false);
            assert_eq!(park_mode_for(&[], sdr, record, false), Some(record));
            assert_eq!(park_mode_for(&[], sdr, record, true), Some(record));
            assert_eq!(
                park_mode_for(&[(false, sdr, kept)], sdr, record, true),
                Some(kept),
                "its Steam is up: adopt it, and let the connect move the mode"
            );
            assert_eq!(
                park_mode_for(&[(false, sdr, kept)], sdr, record, false),
                None,
                "without resize this mode would retire it — a warm Steam for a colder one"
            );
            assert_eq!(
                park_mode_for(&[(true, sdr, record)], sdr, record, true),
                None,
                "a second spawn fights the live session's socket lock and Steam"
            );
            assert_eq!(
                park_mode_for(&[(false, (true, false), record)], sdr, record, true),
                None,
                "colourimetry is baked at spawn; resize does not reach it"
            );
        }

        /// Isolated multi-user spawns are deliberately concurrent: the singleton is per
        /// isolation identity, not per host.
        #[test]
        fn a_sole_instance_acquire_leaves_another_isolation_alone() {
            let mut theirs = test_entry("gamescope", 1, None);
            theirs.life = lifecycle::State::Pinned;
            theirs.isolation = Some("seat-b".into());
            let mut mine = test_entry("gamescope", 2, None);
            mine.life = lifecycle::State::Pinned;
            mine.isolation = Some("seat-a".into());
            let pool = vec![theirs, mine];
            assert_eq!(
                kept_to_retire(&pool, "gamescope", &Some("seat-a".into())),
                vec![2]
            );
        }

        #[test]
        fn restore_never_floats_between_gamescope_spawns() {
            let ran = Arc::new(AtomicBool::new(false));
            let mut pool = vec![spawned(test_entry("gamescope", 2, None))];
            let first = group_key("gamescope", DisplayOwnership::Spawned, 1);
            let out = hand_off_restore(&mut pool, &first, Some(flag_restore(&ran)));
            assert!(out.is_some(), "another client's spawn is not a sibling");
            assert!(pool[0].topology_restore.is_none());
        }

        #[test]
        fn group_membership_splits_spawns_and_excludes_the_superseded() {
            let desk = |b, g| test_entry(b, g, None);
            let spawn = |g| spawned(test_entry("gamescope", g, None));
            let spawn_group = |g| group_key("gamescope", DisplayOwnership::Spawned, g);
            assert!(in_group(&desk("kwin", 1), "kwin", None));
            assert!(!in_group(&desk("mutter", 1), "kwin", None));
            assert!(!in_group(&spawn(1), &spawn_group(2), None));
            assert!(in_group(&spawn(7), &spawn_group(7), None));
            assert!(!in_group(&desk("kwin", 1), "kwin", Some(1)));
            assert!(in_group(&desk("kwin", 3), "kwin", Some(1)));
        }

        fn row(generation: u64, backend: &'static str, w: u32, slot: Option<u32>) -> Row {
            Row {
                generation,
                ordinal: generation,
                backend,
                ownership: DisplayOwnership::Owned,
                mode: Mode {
                    width: w,
                    height: 1080,
                    refresh_hz: 60,
                    refresh_mhz: 0,
                },
                scale: 1.0,
                identity_slot: slot,
                state: "active",
                expires_in_ms: None,
                sessions: 1,
                place: None,
            }
        }

        fn spawned_row(generation: u64, backend: &'static str, w: u32) -> Row {
            Row {
                ownership: DisplayOwnership::Spawned,
                ..row(generation, backend, w, None)
            }
        }

        #[test]
        fn groups_by_backend_and_auto_rows_in_acquire_order() {
            // Acquired gen 5 then 2 (vec order is not acquire order) plus one Mutter.
            let rows = vec![
                row(5, "kwin", 2560, Some(1)),
                row(2, "kwin", 1920, Some(7)),
                row(9, "mutter", 3840, None),
            ];
            let ids = ids_for(&rows);
            let out = assemble_displays(rows, &Layout::default(), "exclusive", &ids);

            let kwin: Vec<&DisplayInfo> = out.iter().filter(|d| d.backend == "kwin").collect();
            assert_eq!(kwin.len(), 2);
            assert_eq!(kwin[0].slot, 2);
            assert_eq!(kwin[0].display_index, 0);
            assert_eq!(kwin[0].position, (0, 0));
            assert_eq!(kwin[1].slot, 5);
            assert_eq!(kwin[1].display_index, 1);
            assert_eq!(kwin[1].position, (1920, 0));
            assert_eq!(kwin[0].topology, "exclusive");

            let mutter = out.iter().find(|d| d.backend == "mutter").unwrap();
            assert_ne!(mutter.group, kwin[0].group);
            assert_eq!(mutter.display_index, 0);
            assert_eq!(mutter.position, (0, 0));
        }

        /// The compositor positions in desktop units: two 2560-pixel outputs at 150% sit
        /// 1706 apart, not 2560, which left a third of a screen between them.
        #[test]
        fn a_scaled_output_rows_out_at_its_desktop_width() {
            let rows = vec![
                Row {
                    scale: 1.5,
                    ..row(1, "kwin", 2560, Some(1))
                },
                Row {
                    scale: 1.5,
                    ..row(2, "kwin", 2560, Some(2))
                },
            ];
            let ids = ids_for(&rows);
            let out = assemble_displays(rows, &Layout::default(), "extend", &ids);
            assert_eq!(out[1].position, (1706, 0));
            assert_eq!(out[1].scale, 1.5);
        }

        /// A reuse re-stamps `generation`; the row keeps the order the outputs were created
        /// in, which is where the compositor still has them.
        #[test]
        fn a_reused_display_keeps_its_place_in_the_row() {
            let rows = vec![
                Row {
                    ordinal: 1,
                    ..row(3, "kwin", 1920, None)
                },
                Row {
                    ordinal: 2,
                    ..row(2, "kwin", 1920, None)
                },
            ];
            let ids = ids_for(&rows);
            let out = assemble_displays(rows, &Layout::default(), "extend", &ids);
            assert_eq!((out[0].slot, out[0].position), (3, (0, 0)));
            assert_eq!((out[1].slot, out[1].position), (2, (1920, 0)));
        }

        /// `gamescope#3` sorts before `"kwin"`; that must not renumber the desktop.
        #[test]
        fn a_new_group_never_renumbers_an_existing_one() {
            let mut known = BTreeMap::new();
            let mut next = 1;
            let desktop = vec![row(1, "kwin", 1920, None)];
            ids_into(&mut known, &mut next, &desktop);
            let before = assemble_displays(desktop, &Layout::default(), "extend", &known);
            let kwin_group = before[0].group;

            let both = vec![
                row(1, "kwin", 1920, None),
                spawned_row(3, "gamescope", 1280),
            ];
            ids_into(&mut known, &mut next, &both);
            let after = assemble_displays(both, &Layout::default(), "extend", &known);
            let kwin_after = after.iter().find(|d| d.backend == "kwin").unwrap();
            let gs = after.iter().find(|d| d.backend == "gamescope").unwrap();
            assert_eq!(
                kwin_after.group, kwin_group,
                "the untouched desktop keeps its group id"
            );
            assert_ne!(gs.group, kwin_group);
        }

        /// A display the last pass placed reads where it is, not where the row would put it.
        #[test]
        fn a_placed_display_reads_its_place() {
            let rows = vec![
                row(1, "kwin", 2560, Some(1)),
                Row {
                    place: Some((2560, 400)),
                    ..row(2, "kwin", 2560, Some(2))
                },
            ];
            let ids = ids_for(&rows);
            let out = assemble_displays(rows, &Layout::default(), "extend", &ids);
            assert_eq!(out[1].position, (2560, 400));
        }

        #[test]
        fn gamescope_spawns_are_separate_groups() {
            let rows = vec![
                spawned_row(1, "gamescope", 1920),
                spawned_row(2, "gamescope", 1280),
            ];
            let ids = ids_for(&rows);
            let out = assemble_displays(rows, &Layout::default(), "extend", &ids);
            assert_eq!(out.len(), 2);
            assert_ne!(out[0].group, out[1].group, "distinct groups");
            assert_eq!(out[0].display_index, 0);
            assert_eq!(out[1].display_index, 0);
            assert_eq!(out[0].position, (0, 0));
            assert_eq!(out[1].position, (0, 0));
        }

        #[test]
        fn manual_layout_keys_positions_by_identity_slot() {
            // Slot 7 left of slot 1 — reversed vs auto-row.
            let rows = vec![row(1, "kwin", 2560, Some(1)), row(2, "kwin", 1920, Some(7))];
            let mut positions = BTreeMap::new();
            positions.insert("1".to_string(), Position { x: 1920, y: 0 });
            positions.insert("7".to_string(), Position { x: 0, y: 0 });
            let layout = Layout {
                mode: LayoutMode::Manual,
                positions,
            };
            let ids = ids_for(&rows);
            let out = assemble_displays(rows, &layout, "extend", &ids);
            let by_slot = |s: u32| out.iter().find(|d| d.identity_slot == Some(s)).unwrap();
            assert_eq!(by_slot(1).position, (1920, 0));
            assert_eq!(by_slot(7).position, (0, 0));
        }

        /// Expiry is pure over `(entries, now, epoch)` so stale-epoch and Active exemption pin here.
        #[test]
        fn expiry_reaps_deadlines_and_stale_epoch_corpses_but_never_an_active_entry() {
            use std::time::Duration;
            let t0 = Instant::now();
            let mut es = Vec::new();
            let mut e1 = test_entry("kwin", 1, None);
            e1.life = lifecycle::State::Lingering {
                until: t0 - Duration::from_millis(1),
            };
            es.push(e1);
            let mut e2 = test_entry("kwin", 2, None);
            e2.life = lifecycle::State::Lingering {
                until: t0 + Duration::from_secs(60),
            };
            e2.epoch = 5;
            es.push(e2);
            let mut e3 = test_entry("kwin", 3, None);
            e3.life = lifecycle::State::Pinned;
            e3.epoch = 4;
            es.push(e3);
            let mut e4 = test_entry("kwin", 4, None);
            e4.life = lifecycle::State::Active { refs: 1 };
            e4.epoch = 4;
            es.push(e4);
            let mut e5 = spawned(test_entry("gamescope", 5, None));
            e5.life = lifecycle::State::Pinned;
            e5.epoch = 1;
            es.push(e5);

            let drained = take_expired(&mut es, t0, 5);
            assert!(drained.restores.is_empty());
            let gone: Vec<u64> = drained.entries.iter().map(|e| e.generation).collect();
            assert_eq!(gone, vec![1, 3]);
            let left: Vec<u64> = es.iter().map(|e| e.generation).collect();
            assert_eq!(left, vec![2, 4, 5]);
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use anyhow::Result;

    use super::pool::{
        assemble_displays, assign_group_ids, budget_count, drain_where, game_window, group_key,
        hand_off_restore, hand_off_undo, in_group, is_seat_game_mode, join_target, keep_for_game,
        kept_for_game, kept_to_evict, kept_to_retire, kept_verdict, park_mode_for, pin_current,
        release_linger, reuse_keys_match, slot_key, slot_state, take_expired, Drained, Entry,
        ForGame, Held, Kept, Restore, Row, Slot,
    };
    use super::DisplayInfo;
    use crate::lifecycle::{self, Release};
    use crate::policy::{self, Layout, Linger};
    use crate::{Mode, QuitFlag, VirtualDisplay, VirtualOutput};

    enum ReuseOutcome {
        /// The output, the display's group, and for one that was left to its game the restore of
        /// the monitors it still holds dark.
        Reused(VirtualOutput, String, Option<Option<Restore>>),
        /// Dead kept display, already removed with its group restore. Caller creates fresh.
        Dead(Drained),
        Miss,
    }

    struct Reg {
        entries: Mutex<Vec<Entry>>,
        generation: AtomicU64,
    }

    static REG: OnceLock<Reg> = OnceLock::new();

    fn reg() -> &'static Reg {
        REG.get_or_init(|| Reg {
            entries: Mutex::new(Vec::new()),
            generation: AtomicU64::new(1),
        })
    }

    /// Bound on waiting out another create for the same seat. A create publishes its entry within
    /// its own budget (a bare gamescope spawn waits 15 s for its node), and a waiter past this
    /// creates anyway: a second compositor is recoverable, a connect that never returns is not.
    const SEAT_CREATE_WAIT: Duration = Duration::from_secs(30);

    /// Creates in flight, [`slot_key`] and the thread running each.
    static CREATING: Mutex<Vec<(String, std::thread::ThreadId)>> = Mutex::new(Vec::new());
    static CREATE_DONE: std::sync::Condvar = std::sync::Condvar::new();

    /// Hold this seat's create slot for the length of a create.
    ///
    /// A create publishes its pool entry only once it finishes, so two on one seat — a pre-warm
    /// and that device's own connect — leave two compositors under one Steam home, each killing
    /// the other's. The waiter takes the slot only once the entry it wanted exists, so the reuse
    /// probe under the same slot finds it. Shared-plane backends are never keyed.
    ///
    /// LOCK ORDER: this slot, then the pool lock. Never the reverse.
    fn create_slot(backend: &'static str, isolation: &Option<String>) -> SeatCreate {
        let Some(key) = slot_key(backend, isolation) else {
            return SeatCreate(None);
        };
        let me = std::thread::current().id();
        let mut busy = CREATING.lock().unwrap_or_else(|e| e.into_inner());
        match slot_state(&busy, &key, me) {
            Slot::Mine => return SeatCreate(None),
            Slot::Free => {}
            Slot::Wait => {
                let since = Instant::now();
                let (guard, wait) = CREATE_DONE
                    .wait_timeout_while(busy, SEAT_CREATE_WAIT, |b| {
                        slot_state(b, &key, me) == Slot::Wait
                    })
                    .unwrap_or_else(|e| e.into_inner());
                busy = guard;
                if wait.timed_out() {
                    tracing::warn!(
                        seat = %key,
                        secs = SEAT_CREATE_WAIT.as_secs(),
                        "virtual display: a create on this seat never finished — creating beside it"
                    );
                } else {
                    tracing::info!(
                        seat = %key,
                        waited_ms = since.elapsed().as_millis() as u64,
                        "virtual display: waited out the create already standing this seat up"
                    );
                }
            }
        }
        busy.push((key.clone(), me));
        SeatCreate(Some(key))
    }

    /// Releases the seat's create slot ([`create_slot`]). `None` held nothing.
    struct SeatCreate(Option<String>);

    impl Drop for SeatCreate {
        fn drop(&mut self) {
            let Some(key) = self.0.take() else { return };
            let mut busy = CREATING.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = busy.iter().position(|(k, _)| *k == key) {
                busy.swap_remove(i);
            }
            drop(busy);
            CREATE_DONE.notify_all();
        }
    }

    /// Pre-warm `vd` at `mode` and keep it until a session claims it. `Some(true)` created the
    /// compositor; `Some(false)` adopted a display already kept.
    ///
    /// `None` when this seat holds a display a pre-warm must not take, and the mode it parks at
    /// otherwise: [`park_mode_for`] decides both.
    pub(super) fn park(vd: &mut Box<dyn VirtualDisplay>, mode: Mode) -> Result<Option<()>> {
        let (backend, isolation) = (vd.name(), vd.isolation_key());
        let shape = (vd.hdr(), vd.hw_cursor());
        let resizable = vd.can_resize_kept();
        // Taken before the check and held past the lease drop below, so a connect arriving while
        // this seat is being stood up waits and then reuses it instead of spawning its own.
        let _seat = create_slot(backend, &isolation);
        // Under the pool lock, so a session that already registered its display wins the race.
        let held: Vec<Held> = REG
            .get()
            .map(|r| {
                r.entries
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|e| e.backend == backend && e.isolation == isolation)
                    .map(|e| {
                        (
                            matches!(e.life, lifecycle::State::Active { .. }),
                            (e.hdr, e.hw_cursor),
                            e.mode,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let Some(mode) = park_mode_for(&held, shape, mode, resizable) else {
            return Ok(None);
        };
        // A pre-warm is nobody's screen yet, and no client has said what glass it is on.
        let screen = crate::Screen::resolve(vd.kind(), mode, None, crate::Glass::default());
        let quit = QuitFlag::always(Arc::new(AtomicBool::new(false)));
        let out = acquire(vd, &screen, quit, None, true)?;
        // Dropping the output releases the lease, which parks the entry; the compositor
        // keepalive stays in the pool.
        drop(out);
        Ok(Some(()))
    }

    /// Isolation keys of the seats parked right now — the pre-warm's own cap and its
    /// already-parked check.
    pub(super) fn parked_isolations() -> Vec<String> {
        let Some(r) = REG.get() else {
            return Vec::new();
        };
        let es = r.entries.lock().unwrap();
        es.iter()
            .filter(|e| e.parked)
            .filter_map(|e| e.isolation.clone())
            .collect()
    }

    pub(super) fn isolation_lives(isolation: &str) -> bool {
        let Some(r) = REG.get() else {
            return false;
        };
        let es = r.entries.lock().unwrap();
        es.iter()
            .filter(|e| e.isolation.as_deref() == Some(isolation))
            .any(|e| e.pid.is_none_or(crate::proc::pid_alive))
    }

    /// Identity slots currently in the pool. Takes the pool lock — never call
    /// while holding it.
    pub(super) fn live_identity_slots() -> std::collections::BTreeSet<u32> {
        let Some(r) = REG.get() else {
            return Default::default();
        };
        let es = r.entries.lock().unwrap();
        es.iter().filter_map(|e| e.identity_slot).collect()
    }

    /// [`super::dark_slots`]. Takes the pool lock — never call while holding it.
    pub(super) fn dark_slots() -> Vec<Option<u32>> {
        let Some(r) = REG.get() else {
            return Vec::new();
        };
        let es = r.entries.lock().unwrap();
        let exclusive = |e: &&Entry| e.topology == Some(policy::Topology::Exclusive);
        let dark: Vec<String> = es.iter().filter(exclusive).map(Entry::group).collect();
        es.iter()
            .filter(|e| dark.contains(&e.group()))
            .map(|e| e.identity_slot)
            .collect()
    }

    /// [`budget_count`] of the pool for `req`. A display is `req`'s own when its slot's device
    /// is `req`, a further screen's display included. `0` before the first acquire (registry not initialised).
    pub(super) fn budget_display_count(req: Option<[u8; 32]>) -> u32 {
        let req = policy::fp_hex(req);
        let own = |slot| crate::identity::belongs_to(slot, req.as_deref());
        REG.get()
            .map(|r| budget_count(&r.entries.lock().unwrap(), own))
            .unwrap_or(0)
    }

    /// Linger for the device this display belongs to; a further screen's display follows its
    /// device. A slot with no recorded owner is shared or anonymous and follows the host.
    fn linger_for(identity_slot: Option<u32>) -> Linger {
        policy::prefs().linger(crate::identity::slot_device(identity_slot).as_deref())
    }

    /// The linger reaper. It parks while no display is registered; [`acquire`] unparks it.
    static REAPER: std::sync::OnceLock<std::thread::Thread> = std::sync::OnceLock::new();

    /// Do not wrap `spawn` in `Once` and discard `Result`: a failed spawn
    /// (EAGAIN / RLIMIT_NPROC) would consume the Once and leave kept displays
    /// unreaped for the process lifetime. Set the flag only on success; the
    /// mutex makes check-and-spawn atomic.
    fn ensure_timer() {
        static STARTED: Mutex<bool> = Mutex::new(false);
        let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
        if *started {
            return;
        }
        match std::thread::Builder::new()
            .name("vdisplay-linger".into())
            .spawn(|| {
                let mut watch = crate::suspend::Watch::new();
                let mut looked = Instant::now();
                loop {
                    if reg().entries.lock().unwrap().is_empty() {
                        std::thread::park();
                        // Sleep while nothing was registered ages nothing.
                        watch = crate::suspend::Watch::new();
                    } else {
                        std::thread::sleep(Duration::from_millis(500));
                    }
                    reap(crate::session_epoch(), watch.missed());
                    if looked.elapsed() >= GAME_SCAN {
                        look_for_games();
                        looked = Instant::now();
                    }
                    relight_kept(Instant::now());
                    arrange::recheck();
                }
            }) {
            Ok(reaper) => {
                let _ = REAPER.set(reaper.thread().clone());
                *started = true;
            }
            Err(e) => tracing::error!(
                error = %e,
                "virtual display: could not start the keep-alive linger reaper — kept displays \
                 will not expire until a later session retries"
            ),
        }
    }

    impl Drained {
        /// Run the restores, then drop the entries: outside the pool lock (a keepalive `Drop`
        /// can block), restore first so the compositor never sees zero outputs. Returns the
        /// count torn down.
        fn finish(mut self, why: &str) -> usize {
            for restore in self.restores {
                restore();
            }
            for (backend, seqs) in self.undos {
                run_undo(backend, seqs, &mut self.entries);
            }
            let n = self.entries.len();
            for e in self.entries {
                tracing::info!(backend = e.backend, "virtual display: {why}");
                arrange::after_leave(e.backend, e.group());
                drop(e);
            }
            emit_released(n);
            n
        }
    }

    /// Run an emptied group's journaled undos through a fresh backend of its kind, before its
    /// output drops. No backend to open (the compositor is gone) leaves them in the journal
    /// for a later reclaim, and a game stream that still wants the monitors off takes them over,
    /// with the outputs of the group's `leaving` displays ([`crate::panel_dpms::inherit`]). Heads
    /// that were asleep before the stream go back to sleep once that output is gone
    /// ([`crate::topology_journal::sleep_later`]).
    fn run_undo(backend: &'static str, seqs: Vec<u64>, leaving: &mut [Entry]) {
        if seqs.is_empty() {
            return;
        }
        let mut outputs: Vec<Box<dyn Send>> = (leaving.iter_mut())
            .filter(|e| e.backend == backend)
            .map(|e| std::mem::replace(&mut e.keepalive, Box::new(())))
            .collect();
        let seqs = &crate::panel_dpms::inherit(backend, seqs, &mut outputs)[..];
        match crate::backend_by_id(backend) {
            Some(mut b) => {
                let asleep = crate::topology_journal::apply(seqs, &mut *b);
                crate::topology_journal::sleep_later(backend, asleep);
            }
            None => tracing::warn!(
                backend,
                ?seqs,
                "topology undo deferred — no backend to run it; the journal keeps it"
            ),
        }
    }

    /// Emit `Released` for `n` displays. Every Linux teardown path goes through
    /// here so linger expiry and compositor-gone invalidation leave the console.
    fn emit_released(n: usize) {
        if n > 0 {
            crate::emit_display_event(crate::DisplayEvent::Released { count: n as u32 });
        }
    }

    /// Session-facing output: kept node + generation-stamped lease. Pooled
    /// backends reach here with `remote_fd` None; a niri session cast may fill it.
    #[allow(clippy::too_many_arguments)]
    fn output_for(
        node_id: u32,
        (preferred_mode, refresh_mhz): (Option<(u32, u32, u32)>, Option<u32>),
        (output_name, input_output): (Option<String>, Option<String>),
        (seat, pid, gpu): (Option<String>, Option<u32>, Option<std::path::PathBuf>),
        generation: u64,
        quit: QuitFlag,
        reused: bool,
    ) -> VirtualOutput {
        let mut out = VirtualOutput::owned(
            node_id,
            preferred_mode,
            Box::new(DisplayLease {
                generation,
                quit,
                reused,
                slept_at: crate::suspend::slept(),
            }),
        );
        out.refresh_mhz = refresh_mhz;
        // Same head as at create, so it answers with the same name.
        out.output_name = output_name;
        out.input_output = input_output;
        // Same compositor as at create, so its launches and watches stay on this seat.
        out.seat = seat;
        out.pid = pid;
        out.gpu = gpu;
        // First-frame failure on reuse can `mark_failed` instead of re-wedging.
        out.reused_gen = reused.then_some(generation);
        // Mode-switch rebuild `retire`s the entry this output's successor supersedes.
        out.pool_gen = Some(generation);
        out
    }

    /// Tear down the kept displays whose linger ran out or whose session epoch ended. `missed`
    /// is real time since the last call that their deadlines did not count.
    fn reap(cur_epoch: u64, missed: Duration) {
        let now = Instant::now();
        let game_over = {
            let mut es = reg().entries.lock().unwrap();
            es.iter_mut().for_each(|e| e.life.age(now, missed));
            (es.iter()).any(|e| kept_for_game(e) && { e.life }.poll_expiry(now))
        };
        // The last look can be [`GAME_SCAN`] old, and a game can have started since.
        if game_over {
            look_for_games();
        }
        let expired = take_expired(&mut reg().entries.lock().unwrap(), now, cur_epoch);
        expired.finish("linger expired — torn down");
    }

    /// Between two scans for a running game. Each reads every process of this account.
    const GAME_SCAN: Duration = Duration::from_secs(2);

    /// A game runs in the compositor `pid`. Reads processes, so never under the pool lock.
    fn has_game(pid: Option<u32>) -> bool {
        let Some(hooks) = crate::GAME_HOOKS.get() else {
            return false;
        };
        pid.is_some_and(hooks.runs_in)
    }

    /// A session that leaves `generation` now leaves a game running in it: the display is a
    /// compositor this host spawned, a game runs there, the settings leave it, and its device may
    /// still play here. A stop leaves none while the box's own Game Mode waits: that comes back at
    /// once. Two sessions of one display can leave at once, so this never asks which is the last.
    fn leaves_game(generation: u64, stopped: bool, access: &lifecycle::Access) -> bool {
        if !crate::GAME_HOOKS.get().is_some_and(|h| (h.leaves)(stopped))
            || !access.open()
            || (stopped && crate::gamescope::box_session_waits())
        {
            return false;
        }
        let spawned = |e: &&Entry| {
            e.generation == generation && e.ownership == crate::DisplayOwnership::Spawned
        };
        let pid = (reg().entries.lock().unwrap().iter().find(spawned)).and_then(|e| e.pid);
        has_game(pid)
    }

    /// Look at every display left to its game ([`keep_for_game`]), and close the ones whose device
    /// may no longer play here.
    fn look_for_games() {
        let kept: Vec<_> = (reg().entries.lock().unwrap().iter())
            .filter(|e| kept_for_game(e))
            .filter_map(|e| Some((e.generation, e.pid, e.for_game.as_ref()?.access.clone())))
            .collect();
        if kept.is_empty() {
            return;
        }
        let mut looked = Vec::new();
        for (generation, pid, access) in kept {
            if access.open() {
                looked.push((generation, has_game(pid)));
            } else {
                release_kept(
                    Some(generation),
                    "closed (its device may no longer play here)",
                );
            }
        }
        keep_for_game(&mut reg().entries.lock().unwrap(), Instant::now(), &looked);
    }

    /// Give the monitors back while nobody streams a display left to its game.
    fn relight_kept(now: Instant) {
        let due: Vec<Restore> = (reg().entries.lock().unwrap().iter_mut())
            .filter(|e| kept_for_game(e) && e.for_game.as_ref().is_some_and(|g| g.relight <= now))
            .filter_map(|e| e.topology_restore.take())
            .collect();
        // Outside the pool lock: a compositor can take seconds.
        due.into_iter().for_each(|restore| restore());
    }

    /// The monitors of a display `vd` took back from its game follow this session's topology: the
    /// display was made under another session's, and they may have come back on since.
    fn retopology(vd: &mut dyn VirtualDisplay, generation: u64, held: Option<Restore>) {
        let restore = vd.retopology(held);
        let mut es = reg().entries.lock().unwrap();
        // This session holds the display, so it is still in the pool.
        if let Some(e) = es.iter_mut().find(|e| e.generation == generation) {
            (e.topology, e.topology_restore) = (vd.topology(), restore);
        }
    }

    /// [`super::holds_game`].
    pub(super) fn holds_game() -> bool {
        let Some(r) = REG.get() else { return false };
        let holds = |e: &Entry| {
            e.ownership == crate::DisplayOwnership::Spawned
                && (kept_for_game(e) || matches!(e.life, lifecycle::State::Active { .. }))
        };
        r.entries.lock().unwrap().iter().any(holds)
    }

    /// `park` marks what this acquire creates as pre-warmed: it is a display with no session
    /// behind it, so the lease drop keeps it instead of applying the keep-alive policy.
    pub(super) fn acquire(
        vd: &mut Box<dyn VirtualDisplay>,
        screen: &crate::Screen,
        quit: QuitFlag,
        supersedes: Option<u64>,
        park: bool,
    ) -> Result<VirtualOutput> {
        let mode = screen.mode();
        ensure_timer();
        let backend = vd.name();
        // Reuse keys: isolation must match; epoch is current. The launch command is not one, only
        // the `--steam` a Steam launch needs: a kept spawn serves any other title. Keyed on it,
        // each game would spawn a second compositor, which breaks the socket lock and Steam.
        let isolation = vd.isolation_key();
        let cur_epoch = crate::session_epoch();
        let r = reg();
        let _held = vd.hold_through_create();
        reap(cur_epoch, Duration::ZERO);

        // Before linger reuse: admission named a live session, so share its display.
        if vd.join_live() {
            if let Some(out) = join_live(vd, backend, mode, &isolation, cur_epoch, &quit) {
                return Ok(out);
            }
        }

        // Held across the reuse probe and the create below: a second create on this seat is a
        // second compositor under one Steam home, and a waiter must see what the first publishes.
        let _seat = create_slot(backend, &isolation);
        if vd.sole_instance() {
            let_game_close(backend, &isolation);
        }
        if let Some(out) = try_reuse(vd, screen, &isolation, cur_epoch, park, &quit) {
            return Ok(out);
        }

        // Nothing reusable, so this acquire creates. A sole-instance backend must not end up
        // with two: retire the kept one first. `Entry`'s Drop kills and waits, so the socket name
        // is free by the time `create` runs. Active entries are refused by `force_release`.
        if vd.sole_instance() {
            retire_incompatible(backend, &isolation);
        }
        // One display per client where a kept one cannot move to the new mode.
        if !vd.can_resize_kept() {
            retire_own_kept(backend, vd.last_identity_slot(), mode);
        }

        // Never refuse on `max_displays` here: `acquire` reruns on rebuild while the old lease
        // still counts. Admission skips lingering displays, so at the cap this create evicts one.
        // An `External` output is no new display: it needs no room.
        let max = policy::prefs().get().effective().max_displays;
        let evict = match vd.ownership() {
            crate::DisplayOwnership::External => None,
            _ => kept_to_evict(&r.entries.lock().unwrap(), max, supersedes),
        };
        if let Some(g) = evict {
            release_kept(Some(g), "evicted (max_displays reached)");
        }

        // Stamp generation before group questions: a spawned compositor's group
        // IS its generation. A burned stamp on failed create is fine (opaque,
        // monotonic, never an index).
        let generation = r.generation.fetch_add(1, Ordering::Relaxed);
        let ownership = vd.ownership();
        let group = group_key(backend, ownership, generation);

        // First-in-group excludes `supersedes` (still Active); kept leftovers have no session
        // to clobber.
        let first_in_group = {
            let es = r.entries.lock().unwrap();
            !es.iter().any(|e| {
                in_group(e, &group, supersedes) && matches!(e.life, lifecycle::State::Active { .. })
            })
        };
        vd.set_first_in_group(first_in_group);

        // Not under the lock: `vd.create` blocks and spawns threads. niri parks the
        // fresh cast for the session attachment below; direct `create` callers still
        // receive a complete output.
        vd.set_session_cast_handoff(true);
        let making = arrange::Making::new(backend);
        let real = vd.create(screen);
        vd.set_session_cast_handoff(false);
        let real = real?;

        // Pool only `Owned` and `Spawned` with no portal fd on the output. Pass through
        // `External`/`SessionManaged` (gamescope owns those; pooling wedges on
        // a stale node) and `remote_fd = Some` (a portal fd cannot be reopened).
        // Hyprland and sway start no cast here, so this arm pools the named head.
        debug_assert_eq!(real.ownership.pooled(), ownership.pooled(), "{backend}");
        if !real.ownership.pooled() || real.remote_fd.is_some() {
            tracing::debug!(
                backend,
                ownership = ?real.ownership,
                "virtual display not registry-poolable — keep-alive off (owner keeps it / portal fd)"
            );
            return Ok(real);
        }
        pool_created(
            vd, real, generation, mode, isolation, cur_epoch, park, supersedes, quit, making,
        )
    }

    /// Reuse a kept display that matches this acquire and that the backend accepts (who may take
    /// it is [`VirtualDisplay::accepts_kept`]'s answer), resizing it in place when the mode is
    /// the only mismatch. `None` means create: nothing matched, the kept one refused the mode,
    /// can't run this Steam launch ([`VirtualDisplay::needs_steam_mode`]), was made under another
    /// topology (retired here, so its group's restore gives the monitors back first), its
    /// compositor was dead (torn down here, restore handed on), or the recast failed.
    ///
    /// Liveness and resize may block (`pw-dump`, the compositor), so they run outside the pool
    /// lock: snapshot the candidate, probe, then re-find it by generation. A concurrent reuse
    /// or remove just misses.
    fn try_reuse(
        vd: &mut Box<dyn VirtualDisplay>,
        screen: &crate::Screen,
        isolation: &Option<String>,
        cur_epoch: u64,
        park: bool,
        quit: &QuitFlag,
    ) -> Option<VirtualOutput> {
        // Gamescope managed/attach shares the `"gamescope"` name with a bare spawn and must
        // not reuse it.
        if !vd.ownership().pooled() {
            return None;
        }
        let mode = screen.mode();
        let backend = vd.name();
        let r = reg();
        let claimant_slot = vd.last_identity_slot();
        let topology = vd.topology();
        let (cand_gen, node_id, pid, cand_mode, cand_seat, fits, name) = {
            let es = r.entries.lock().unwrap();
            es.iter()
                .filter(|e| takes(&**vd, e, isolation, mode, vd.hdr(), cur_epoch))
                // One made under this acquire's topology first.
                .min_by_key(|e| !topology_fits(e, topology))
                .map(|e| {
                    let seat = e.seat.clone();
                    let name = e.output_name.clone();
                    (
                        e.generation,
                        e.node_id,
                        e.pid,
                        e.mode,
                        seat,
                        topology_fits(e, topology),
                        name,
                    )
                })
        }?;
        if !fits {
            release_kept(Some(cand_gen), "retired (made under another topology)");
            return None;
        }
        // A dead compositor is dead whatever PipeWire still lists under its node id.
        let alive = pid.is_none_or(crate::proc::pid_alive)
            && vd.kept_display_alive(node_id, name.as_deref());
        // A kept display whose only mismatch is the mode moves to it instead of being retired,
        // so the Steam a pre-warm booted inside it survives the change. A refusal falls through
        // to the create, which retires the kept display and spawns. One already at the mode
        // only hears that another session takes it.
        let resized = if cand_mode == mode {
            if alive {
                vd.rejoin_kept(cand_seat.as_deref(), screen);
            }
            true
        } else {
            alive && vd.resize_kept(cand_seat.as_deref(), screen)
        };
        if alive && !resized {
            tracing::info!(
                backend,
                node_id,
                seat = cand_seat.as_deref().unwrap_or("-"),
                "virtual display: the kept compositor did not take the new mode — \
                 retiring it and spawning"
            );
        }
        let reuse = {
            let mut es = r.entries.lock().unwrap();
            let idx = es.iter().position(|e| e.generation == cand_gen && kept(e));
            match (idx, kept_verdict(alive, resized)) {
                (Some(idx), Kept::Reuse) => {
                    let generation = r.generation.fetch_add(1, Ordering::Relaxed);
                    let left = es[idx].for_game.take();
                    let held = left.map(|_| es[idx].topology_restore.take());
                    let out = claim_kept(
                        &mut es[idx],
                        generation,
                        mode,
                        park,
                        isolation,
                        (claimant_slot, vd.client_identity()),
                        quit,
                    );
                    ReuseOutcome::Reused(out, es[idx].group(), held)
                }
                (Some(idx), Kept::Dead) => {
                    let g = es[idx].generation;
                    ReuseOutcome::Dead(drain_where(&mut es, |e| e.generation == g))
                }
                // `None`: adopted or removed by another thread.
                (Some(_), Kept::Spawn) | (None, _) => ReuseOutcome::Miss,
            }
        };
        match reuse {
            ReuseOutcome::Reused(out, group, held) => {
                arrange::arrange(&mut **vd, &group, None, None);
                let pool_gen = out.pool_gen;
                if let (Some(held), Some(g)) = (held, pool_gen) {
                    retopology(&mut **vd, g, held);
                }
                match attach_session_cast(vd, out) {
                    Ok(out) => return Some(out),
                    Err(e) => {
                        if let Some(g) = pool_gen {
                            mark_failed(g);
                        }
                        tracing::info!(
                            backend,
                            error = %format!("{e:#}"),
                            "virtual display: recast of kept head failed — recreating"
                        );
                    }
                }
            }
            ReuseOutcome::Dead(dead) => {
                dead.finish("kept display was dead — recreating (validated reuse)");
            }
            ReuseOutcome::Miss => {}
        }
        None
    }

    fn kept(e: &Entry) -> bool {
        matches!(
            e.life,
            lifecycle::State::Lingering { .. } | lifecycle::State::Pinned
        )
    }

    /// Whether kept entry `e` serves an acquire under `topology`. One left to its game always does,
    /// and takes that topology on ([`retopology`]): a new display would end the game.
    fn topology_fits(e: &Entry, topology: Option<policy::Topology>) -> bool {
        e.for_game.is_some() || e.topology == topology
    }

    /// Whether an acquire of `vd` in the range `hdr` may take the kept entry `e`. A backend that
    /// can move a kept display to another mode is offered one whose only mismatch is the mode;
    /// every other key has to match exactly. A Steam launch also needs a gamescope made for Steam,
    /// with the `--steam` it asks for.
    fn takes(
        vd: &dyn VirtualDisplay,
        e: &Entry,
        isolation: &Option<String>,
        mode: Mode,
        hdr: bool,
        cur_epoch: u64,
    ) -> bool {
        kept(e)
            && reuse_keys_match(
                e,
                vd.name(),
                mode,
                isolation,
                vd.hw_cursor(),
                hdr,
                cur_epoch,
                vd.can_resize_kept(),
            )
            && pin_current(e)
            && vd
                .needs_steam_mode()
                .is_none_or(|on| e.steam_mode == Some(on))
            && vd.accepts_kept(e.identity_slot, e.output_name.as_deref())
    }

    /// [`super::kept_compositor`] for a backend opened on the route.
    pub(super) fn kept_compositor(
        vd: &dyn VirtualDisplay,
        isolation: &Option<String>,
        mode: Mode,
    ) -> Option<super::KeptCompositor> {
        if !vd.ownership().pooled() {
            return vd.managed_range(mode).map(|hdr| super::KeptCompositor {
                hdr,
                pid: None,
                ends_with_app: false,
            });
        }
        if !vd.sole_instance() {
            return None;
        }
        let epoch = crate::session_epoch();
        let es = REG.get()?.entries.lock().unwrap();
        es.iter()
            .filter(|e| takes(vd, e, isolation, mode, e.hdr, epoch))
            .find(|e| topology_fits(e, vd.topology()) && e.pid.is_none_or(crate::proc::pid_alive))
            .map(|e| super::KeptCompositor {
                hdr: e.hdr,
                pid: e.pid,
                ends_with_app: e.ends_with_app,
            })
    }

    /// Hand kept entry `e` to this acquire under the pool lock: re-stamp it with `generation`,
    /// give it the claimant's `slot` when it has none, settle its parked flag, and record `mode`
    /// once the compositor has confirmed it.
    fn claim_kept(
        e: &mut Entry,
        generation: u64,
        mode: Mode,
        park: bool,
        isolation: &Option<String>,
        (slot, client): (Option<u32>, Option<[u8; 32]>),
        quit: &QuitFlag,
    ) -> VirtualOutput {
        let (backend, node_id) = (e.backend, e.node_id);
        e.life.acquire();
        e.generation = generation;
        // A display with a slot went to its owner, whose slot it is; one with none becomes the
        // claimant's, for its linger, its layout pin and `/display/state`.
        e.identity_slot = e.identity_slot.or(slot);
        e.client = client;
        // A session claiming a parked seat makes it an ordinary display, ending by the linger
        // rules. A re-park keeps it parked.
        let claimed = e.parked && !park;
        e.parked = park;
        // The compositor has confirmed the new mode, so the entry is at it: its reuse key, and
        // what the capture is told to expect.
        moved_to(e, mode);
        tracing::info!(
            backend,
            node_id,
            seat = e.seat.as_deref().unwrap_or("-"),
            "virtual display reused (keep-alive reconnect)"
        );
        if claimed {
            tracing::info!(
                backend,
                node_id,
                isolation = isolation.as_deref().unwrap_or("-"),
                "virtual display: this session claimed its parked seat — its \
                 Steam is already up"
            );
        }
        output_for(
            node_id,
            (e.preferred_mode, Some(e.rate_mhz())),
            (e.output_name.clone(), e.input_output.clone()),
            (e.seat.clone(), e.pid, e.gpu.clone()),
            generation,
            quit.clone(),
            true,
        )
    }

    /// Record that the compositor has confirmed `e` at `mode`.
    fn moved_to(e: &mut Entry, mode: Mode) {
        let from = std::mem::replace(&mut e.mode, mode);
        if from == mode {
            return;
        }
        e.preferred_mode = Some((mode.width, mode.height, mode.refresh_hz));
        e.refresh_mhz = None;
        tracing::info!(
            backend = e.backend,
            node_id = e.node_id,
            seat = e.seat.as_deref().unwrap_or("-"),
            from = %format!("{}x{}@{}", from.width, from.height, from.refresh_hz),
            to = %format!("{}x{}@{}", mode.width, mode.height, mode.refresh_hz),
            "virtual display: compositor resized for this session — nothing inside it restarts"
        );
    }

    /// [`super::resize_live`] on a resolved screen. The compositor is asked outside the pool
    /// lock, as in [`try_reuse`].
    pub(super) fn resize_live(
        vd: &mut dyn VirtualDisplay,
        screen: &crate::Screen,
        generation: Option<u64>,
    ) -> Option<u32> {
        let Some(generation) = generation else {
            return vd.resize_live(None, screen);
        };
        let r = REG.get()?;
        let seat = {
            let es = r.entries.lock().unwrap();
            if super::pool::shared(&es, generation) {
                return None;
            }
            es.iter().find(|e| e.generation == generation)?.seat.clone()
        };
        let mhz = vd.resize_live(seat.as_deref(), screen)?;
        let mut es = r.entries.lock().unwrap();
        if let Some(e) = es.iter_mut().find(|e| e.generation == generation) {
            moved_to(e, screen.mode());
        }
        Some(mhz)
    }

    /// The scale the compositor shows output `name` at, from its head list. 1 where the backend
    /// lists no heads (Mutter, gamescope: they position nothing) or not this one.
    fn desktop_scale(vd: &dyn VirtualDisplay, name: Option<&String>) -> f64 {
        let Some(name) = name else {
            return 1.0;
        };
        vd.heads()
            .ok()
            .and_then(|heads| heads.into_iter().find(|h| &h.connector == name))
            .map_or(1.0, |h| h.scale)
    }

    /// An `exclusive` create on a compositor that lights the heads again when it reloads its
    /// config, with nothing watching for one: the log says so once per backend.
    fn say_reload_relights(vd: &dyn VirtualDisplay) {
        let exclusive = crate::create_topology(vd.topology(), vd.client_identity())
            == policy::Topology::Exclusive;
        let relights = vd.kind().reload().relights_unwatched();
        if exclusive && relights && crate::backend::first_time("reload", vd.kind()) {
            tracing::info!(
                backend = vd.name(),
                cause = "a config reload lights the heads again and nothing watches for one",
                "darkened desk not kept across a config reload"
            );
        }
    }

    /// File a fresh poolable display in the pool, place it in its group, and attach the
    /// session cast. A failed attach marks the entry failed so the next acquire recreates.
    #[allow(clippy::too_many_arguments)]
    fn pool_created(
        vd: &mut Box<dyn VirtualDisplay>,
        real: VirtualOutput,
        generation: u64,
        mode: Mode,
        isolation: Option<String>,
        cur_epoch: u64,
        park: bool,
        supersedes: Option<u64>,
        quit: QuitFlag,
        making: arrange::Making,
    ) -> Result<VirtualOutput> {
        let r = reg();
        let backend = vd.name();
        say_reload_relights(&**vd);
        let identity_slot = vd.last_identity_slot();
        let node_id = real.node_id;
        let preferred_mode = real.preferred_mode;
        let refresh_mhz = real.refresh_mhz;
        let output_name = real.output_name.clone();
        // KWin, Mutter and gamescope report their join name apart from `output_name`, which
        // drives input aiming and direct capture. The rest join by the output name.
        let join_name = vd
            .last_join_name()
            .or_else(|| output_name.clone().map(|n| Arc::new(OnceLock::from(n))));
        let scale = desktop_scale(&**vd, join_name.as_ref().and_then(|n| n.get()));
        // Fresh create may start at a sacrificial mode (KWin >60 Hz) that must
        // renegotiate before frames count. Reuse already did; leave the flag off.
        let expect_exact_dims = real.expect_exact_dims;
        // Group restore: run once when the last member drops, not at this
        // session's teardown. `None` for non-exclusive / non-first / auto-revert.
        let topology_restore = vd.take_topology_restore();
        let undo_seqs = vd.take_undo_seqs();
        let mut life = lifecycle::State::default();
        life.acquire(); // Idle → Active{refs:1} (Acquire::Create)
        let entry = Entry {
            life,
            keepalive: real.keepalive,
            node_id,
            preferred_mode,
            refresh_mhz,
            output_name: output_name.clone(),
            input_output: real.input_output.clone(),
            join_name,
            mode,
            scale,
            backend,
            identity_slot,
            client: vd.client_identity(),
            topology: vd.topology(),
            topology_restore,
            undo_seqs,
            ownership: real.ownership,
            isolation,
            seat: real.seat.clone(),
            pid: real.pid,
            gpu: real.gpu.clone(),
            epoch: cur_epoch,
            generation,
            ordinal: generation,
            place: None,
            hw_cursor: vd.hw_cursor(),
            hdr: vd.hdr(),
            ends_with_app: vd.ends_with_app(),
            steam_mode: vd.steam_mode(),
            for_game: None,
            parked: park,
        };

        let group = entry.group();
        r.entries.lock().unwrap().push(entry);
        drop(making);
        if let Some(reaper) = REAPER.get() {
            reaper.unpark();
        }
        // In the pool: this is the display whose teardown reports `Released`.
        crate::emit_display_event(crate::DisplayEvent::Created {
            backend: backend.to_string(),
            width: mode.width,
            height: mode.height,
            refresh_hz: mode.refresh_hz,
        });
        // Outside the pool lock: the pass reads and moves outputs. The display a mode switch
        // replaces is left out, else the new one would row out past it.
        arrange::arrange(&mut **vd, &group, Some(generation), supersedes);
        let mut out = output_for(
            node_id,
            (preferred_mode, refresh_mhz),
            (output_name, real.input_output.clone()),
            (real.seat.clone(), real.pid, real.gpu.clone()),
            generation,
            quit,
            false,
        );
        out.expect_exact_dims = expect_exact_dims;
        match attach_session_cast(vd, out) {
            Ok(out) => Ok(out),
            Err(e) => {
                mark_failed(generation);
                Err(e)
            }
        }
    }

    /// One more hold on `e`, as the output its lease gives back.
    fn hold_entry(e: &mut Entry, quit: QuitFlag) -> VirtualOutput {
        e.life.acquire();
        output_for(
            e.node_id,
            (e.preferred_mode, Some(e.rate_mhz())),
            (e.output_name.clone(), e.input_output.clone()),
            (e.seat.clone(), e.pid, e.gpu.clone()),
            e.generation,
            quit,
            true,
        )
    }

    /// [`super::hold`].
    pub(super) fn hold(generation: u64) -> Option<(VirtualOutput, String)> {
        let mut es = reg().entries.lock().unwrap();
        let active = |e: &&mut Entry| {
            e.generation == generation && matches!(e.life, lifecycle::State::Active { .. })
        };
        let e = es.iter_mut().find(active)?;
        let joined = e.join_name.as_ref().and_then(|n| n.get()).cloned();
        let name = joined.or_else(|| e.output_name.clone())?;
        // Raised from the start: this hold never keeps the display past its owner's.
        let quit = QuitFlag::always(Arc::new(AtomicBool::new(true)));
        Some((hold_entry(e, quit), name))
    }

    /// `mode_conflict: join`: take a hold on the [`join_target`] and give this session its
    /// own cast of it (`VirtualDisplay::join_cast`). The generation is not re-stamped, so the
    /// owner's lease still releases it. `None` means nothing to join or no cast, and the
    /// caller creates. Dropping the output on that path gives the hold back.
    fn join_live(
        vd: &mut Box<dyn VirtualDisplay>,
        backend: &'static str,
        mode: Mode,
        isolation: &Option<String>,
        cur_epoch: u64,
        quit: &QuitFlag,
    ) -> Option<VirtualOutput> {
        let (out, name, node_id) = {
            let mut es = reg().entries.lock().unwrap();
            let idx = join_target(&es, backend, mode, isolation, vd.hdr(), cur_epoch)?;
            let e = &mut es[idx];
            let name = e.join_name.as_ref()?.get()?.clone();
            tracing::info!(
                backend,
                output = %name,
                node_id = e.node_id,
                "mode-conflict: JOIN — sharing the live display"
            );
            (hold_entry(e, quit.clone()), name, e.node_id)
        };
        match vd.join_cast(&name, node_id) {
            Ok(Some(cast)) => Some(with_cast(out, cast)),
            Ok(None) => None,
            Err(e) => {
                tracing::warn!(
                    backend,
                    error = %format!("{e:#}"),
                    "live display join cast did not start — creating this session's own display"
                );
                None
            }
        }
    }

    /// Attach a session-scoped cast by the output's name: niri's (pending from `create`, or a
    /// recast on reconnect), or Hyprland's and sway's deferred one. Other backends return
    /// `None` and leave `out`.
    fn attach_session_cast(
        vd: &mut Box<dyn VirtualDisplay>,
        out: VirtualOutput,
    ) -> Result<VirtualOutput> {
        let Some(name) = out.output_name.clone() else {
            return Ok(out);
        };
        Ok(match vd.session_cast_for(&name)? {
            Some(cast) => with_cast(out, cast),
            None => out,
        })
    }

    /// Put a session cast on `out`. A live one brings its node and fd, and a keepalive that
    /// closes the cast before the lease drops; a deferred one waits for the capture.
    pub(super) fn with_cast(
        mut out: VirtualOutput,
        cast: crate::backend::SessionCast,
    ) -> VirtualOutput {
        let (node_id, fd, cast) = match cast {
            crate::backend::SessionCast::Live(parts) => parts,
            crate::backend::SessionCast::Deferred(start) => {
                out.deferred_cast = Some(start);
                return out;
            }
        };
        out.node_id = node_id;
        out.remote_fd = fd;
        let lease = std::mem::replace(&mut out.keepalive, Box::new(()));
        out.keepalive = Box::new(CastAndLease {
            _cast: cast,
            _lease: lease,
        });
        out
    }

    /// Drop order: close ScreenCast, then the registry lease (linger vs teardown).
    struct CastAndLease {
        _cast: Box<dyn Send>,
        _lease: Box<dyn Send>,
    }

    /// [`DisplayLease`] drop: lifecycle decides linger / pin / teardown. A seat's own Game Mode
    /// display is kept like a parked one unless the client quit on purpose. One left to its game
    /// is pinned until [`look_for_games`] finds that game over. The monitors come back at once
    /// after a stop, and after a drop once a reconnect had its time. `slept` is how long the box
    /// slept under this lease.
    /// Torn-down keepalive drops after the lock is released.
    fn release(
        generation: u64,
        force_immediate: bool,
        access: &lifecycle::Access,
        slept: Duration,
    ) {
        let Some(r) = REG.get() else { return };
        let mut undo = Vec::new();
        let game = leaves_game(generation, force_immediate, access);
        let (mut torn_down, restore, idle) = {
            let mut es = r.entries.lock().unwrap();
            let Some(idx) = es.iter().position(|e| e.generation == generation) else {
                return; // stale lease (entry reused + re-stamped, or already gone) — no-op
            };
            let (backend, group) = (es[idx].backend, es[idx].group());
            let seat_keeps = !force_immediate
                && is_seat_game_mode(&es[idx], super::SEAT_GAME_MODE.load(Ordering::Relaxed));
            // Resolved here, not before the lookup: the answer belongs to the display's
            // OWNER, and the entry is what names it.
            let linger = release_linger(
                es[idx].parked || seat_keeps,
                force_immediate,
                linger_for(es[idx].identity_slot),
            );
            let left = game_window(linger).filter(|_| game).map(|window| {
                let wait = if force_immediate {
                    Duration::ZERO
                } else {
                    window
                };
                ForGame {
                    window,
                    relight: Instant::now() + wait.saturating_sub(slept),
                    access: access.clone(),
                }
            });
            es[idx].for_game = left;
            let linger = match es[idx].for_game {
                Some(_) => Linger::Forever,
                None => lifecycle::after_sleep(linger, slept),
            };
            let (torn_down, restore) = match es[idx].life.release(Instant::now(), linger) {
                Release::Teardown => {
                    let mut e = es.remove(idx);
                    let group = e.group();
                    let restore = hand_off_restore(&mut es, &group, e.topology_restore.take());
                    undo = hand_off_undo(&mut es, &group, std::mem::take(&mut e.undo_seqs));
                    (Some(e), restore)
                }
                // No live hold: do nothing. Do not treat this as Teardown — a
                // stale/duplicate drop would kill the display. Unreachable
                // (lookup is by unique generation) but must match Windows.
                Release::Noop => (None, None),
                Release::Linger => {
                    tracing::info!(
                        backend = es[idx].backend,
                        "virtual display: last session left — lingering (keep-alive)"
                    );
                    (None, None)
                }
                Release::Pin if es[idx].parked => {
                    tracing::info!(
                        backend = es[idx].backend,
                        isolation = es[idx].isolation.as_deref().unwrap_or("-"),
                        w = es[idx].mode.width,
                        h = es[idx].mode.height,
                        hz = es[idx].mode.refresh_hz,
                        "virtual display: parked for its seat until a session claims it"
                    );
                    (None, None)
                }
                Release::Pin => {
                    tracing::info!(
                        backend = es[idx].backend,
                        for_game = es[idx].for_game.is_some(),
                        "virtual display: last session left — pinned (keep-alive forever, or its \
                         game runs)"
                    );
                    (None, None)
                }
                // A JOIN session left a shared display; another session still holds it.
                Release::Decref => (None, None),
            };
            let streams =
                |e: &Entry| e.group() == group && matches!(e.life, lifecycle::State::Active { .. });
            let idle = (!es.iter().any(streams)).then_some(backend);
            (torn_down, restore, idle)
        };
        if let Some(mut vd) = idle.and_then(crate::backend_by_id) {
            vd.group_idle();
        }
        // Restore physicals (group emptied) before dropping the output, outside the lock.
        if let Some(restore) = restore {
            restore();
        }
        if let Some(e) = &mut torn_down {
            run_undo(e.backend, undo, std::slice::from_mut(e));
        }
        if let Some(e) = torn_down {
            if force_immediate {
                tracing::info!(
                    backend = e.backend,
                    "virtual display torn down (deliberate quit — keep-alive skipped)"
                );
            } else {
                tracing::info!(
                    backend = e.backend,
                    "virtual display torn down (keep-alive off / released)"
                );
            }
            drop(e); // outside the lock — the keepalive Drop may block
            emit_released(1);
        }
    }

    pub(super) fn snapshot() -> Vec<DisplayInfo> {
        let Some(r) = REG.get() else {
            return Vec::new();
        };
        let now = Instant::now();

        // Flatten under the lock. Skip Idle — never stored, but the match is exhaustive.
        let rows: Vec<Row> = {
            let es = r.entries.lock().unwrap();
            es.iter()
                .filter_map(|e| {
                    let expires_in_ms = match e.life {
                        lifecycle::State::Idle => return None,
                        lifecycle::State::Lingering { until } => {
                            Some(until.saturating_duration_since(now).as_millis() as u64)
                        }
                        lifecycle::State::Active { .. } | lifecycle::State::Pinned => None,
                    };
                    Some(Row {
                        generation: e.generation,
                        ordinal: e.ordinal,
                        backend: e.backend,
                        ownership: e.ownership,
                        mode: e.mode,
                        scale: e.scale,
                        identity_slot: e.identity_slot,
                        state: e.life.label(),
                        expires_in_ms,
                        sessions: e.life.refs(),
                        place: e.place,
                    })
                })
                .collect()
        };

        let topology = super::topology_str();
        let layout_policy: Layout = policy::prefs()
            .configured_effective()
            .map(|e| e.layout)
            .unwrap_or_default();
        // Process-lifetime group ids. Lives here, not in the pure core: a new
        // group must never renumber an existing one under the console.
        let mut keys: Vec<String> = rows
            .iter()
            .map(|r| group_key(r.backend, r.ownership, r.generation))
            .collect();
        keys.sort();
        keys.dedup();
        static GROUP_IDS: Mutex<Option<(std::collections::BTreeMap<String, u32>, u32)>> =
            Mutex::new(None);
        let ids = {
            let mut g = GROUP_IDS.lock().unwrap_or_else(|e| e.into_inner());
            let (known, next) = g.get_or_insert_with(|| (Default::default(), 1));
            assign_group_ids(known, next, &keys);
            known.clone()
        };

        assemble_displays(rows, &layout_policy, &topology, &ids)
    }

    pub(super) fn force_release(slot: Option<u64>) -> usize {
        release_kept(slot, "released (mgmt /display/release)")
    }

    /// Host stopping: every entry, active ones included. The process exits without running a
    /// destructor, so a restore or output left here stays on the box. Heads asleep under a
    /// wake watch, or kept dark for a stream that has not laid out yet, are woken first: no later
    /// sleep starts one, and no one would wake them.
    pub(super) fn teardown_all() -> usize {
        crate::wake_watch::wake_all();
        crate::mutter::dark::light();
        let Some(r) = REG.get() else { return 0 };
        let drained = {
            let mut es = r.entries.lock().unwrap();
            drain_where(&mut es, |_| true)
        };
        drained.finish("torn down (host stopping)")
    }

    /// Force-release a display superseded by a mid-stream mode switch. Same as
    /// [`force_release`] (kept only; Active refused; already-gone no-op); distinct log.
    pub(super) fn retire(generation: u64) {
        release_kept(Some(generation), "retired (superseded by a mode switch)");
    }

    /// [`super::pool::shared`] under the pool lock. `false` before the first acquire.
    pub(super) fn shared(generation: u64) -> bool {
        REG.get()
            .is_some_and(|r| super::pool::shared(&r.entries.lock().unwrap(), generation))
    }

    /// Seat key of the pooled display with this `pool_gen`, under the pool lock.
    pub(super) fn seat_for(pool_gen: u64) -> Option<String> {
        let r = REG.get()?;
        let es = r.entries.lock().unwrap();
        es.iter()
            .find(|e| e.generation == pool_gen)
            .and_then(|e| e.seat.clone())
    }

    pub(super) fn steam_mode_for(pool_gen: u64) -> bool {
        let Some(r) = REG.get() else { return true };
        let es = r.entries.lock().unwrap();
        es.iter()
            .find(|e| e.generation == pool_gen)
            .is_none_or(|e| e.steam_mode == Some(true))
    }

    pub(super) fn compositor_pid_for(pool_gen: u64) -> Option<u32> {
        let r = REG.get()?;
        let es = r.entries.lock().unwrap();
        es.iter()
            .find(|e| e.generation == pool_gen)
            .and_then(|e| e.pid)
    }

    /// Longer than the host gives a game to close before it kills it.
    const GAME_CLOSE: Duration = Duration::from_secs(12);

    /// While the host ends the game a kept compositor goes down with, wait until that compositor
    /// is gone. A session that took it would lose its display, and a create would retire it
    /// before the game has saved.
    fn let_game_close(backend: &'static str, isolation: &Option<String>) {
        let Some(hooks) = crate::GAME_HOOKS.get() else {
            return;
        };
        let pids: Vec<u32> = (reg().entries.lock().unwrap().iter())
            .filter(|e| kept(e) && e.backend == backend && e.isolation == *isolation)
            .filter_map(|e| e.pid)
            .collect();
        let deadline = Instant::now() + GAME_CLOSE;
        for pid in pids.into_iter().filter(|&pid| (hooks.ends_in)(pid)) {
            while crate::proc::pid_alive(pid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// Tear down every kept display of `backend` sharing `isolation`, so a sole-instance
    /// backend never runs two. Active entries are left alone (`force_release` refuses them):
    /// a live session keeps its own compositor, and this acquire creates alongside it.
    pub(super) fn retire_incompatible(backend: &'static str, isolation: &Option<String>) {
        let Some(r) = REG.get() else { return };
        let doomed = {
            let es = r.entries.lock().unwrap();
            kept_to_retire(&es, backend, isolation)
        };
        for g in doomed {
            release_kept(
                Some(g),
                "retired (a sole-instance backend must not run two)",
            );
        }
    }

    /// [`super::retire_kept_compositor`]. `ends` runs outside the pool lock.
    pub(super) fn retire_kept_compositor(why: &'static str, ends: impl Fn(u32) -> bool) {
        let Some(r) = REG.get() else { return };
        let pids: Vec<(u64, u32)> = {
            let es = r.entries.lock().unwrap();
            (es.iter().filter_map(|e| Some((e.generation, e.pid?)))).collect()
        };
        for (g, _) in pids.into_iter().filter(|&(_, pid)| ends(pid)) {
            release_kept(Some(g), why);
        }
    }

    /// Tear down the kept displays of `backend` whose slot owner is `owner_slot`'s at a mode other
    /// than `mode`: the create about to run replaces them. A slot with no recorded owner (shared,
    /// anonymous) retires nothing, and `force_release` refuses an Active entry.
    fn retire_own_kept(backend: &'static str, owner_slot: Option<u32>, mode: Mode) {
        let Some(owner) = crate::identity::slot_owner(owner_slot) else {
            return;
        };
        let Some(r) = REG.get() else { return };
        let doomed: Vec<u64> = {
            let es = r.entries.lock().unwrap();
            es.iter()
                .filter(|e| e.backend == backend && e.mode != mode)
                .filter(|e| crate::identity::slot_owner(e.identity_slot).as_ref() == Some(&owner))
                .map(|e| e.generation)
                .collect()
        };
        for g in doomed {
            release_kept(Some(g), "retired (its client created one at another mode)");
        }
    }

    /// Tear down the seat's Game Mode display ([`is_seat_game_mode`]) once the seat switches to
    /// its desktop.
    pub(super) fn release_seat_game_mode() -> usize {
        let Some(r) = REG.get() else { return 0 };
        let released = {
            let mut es = r.entries.lock().unwrap();
            drain_where(&mut es, |e| {
                is_seat_game_mode(e, true) && e.life.force_release()
            })
        };
        released.finish("the seat switched to its desktop")
    }

    /// Tear down kept (lingering/pinned) entries — all, or one by generation —
    /// with keepalive drops outside the lock. Shared by [`force_release`], [`retire`] and the
    /// retirements inside [`acquire`].
    fn release_kept(slot: Option<u64>, why: &'static str) -> usize {
        let Some(r) = REG.get() else { return 0 };
        let released = {
            let mut es = r.entries.lock().unwrap();
            drain_where(&mut es, |e| {
                slot.is_none_or(|s| e.generation == s) && e.life.force_release()
            })
        };
        released.finish(why)
    }

    /// Tear down a reused-but-dead pool entry by generation. Drops keepalive
    /// outside the lock. Idempotent (already gone → no-op).
    pub(super) fn mark_failed(generation: u64) {
        let Some(r) = REG.get() else { return };
        let (mut torn, restore, undo) = {
            let mut es = r.entries.lock().unwrap();
            let Some(idx) = es.iter().position(|e| e.generation == generation) else {
                return; // already gone — the subsequent stale-generation lease drop no-ops too
            };
            // Another session still streams it (JOIN), so it is not dead. The lease drop decrefs.
            if matches!(es[idx].life, lifecycle::State::Active { refs } if refs > 1) {
                return;
            }
            let mut e = es.remove(idx);
            let group = e.group();
            let restore = hand_off_restore(&mut es, &group, e.topology_restore.take());
            let undo = hand_off_undo(&mut es, &group, std::mem::take(&mut e.undo_seqs));
            (e, restore, undo)
        };
        if let Some(rst) = restore {
            rst(); // outside the lock, before the keepalive drops
        }
        run_undo(torn.backend, undo, std::slice::from_mut(&mut torn));
        tracing::warn!(
            backend = torn.backend,
            "virtual display: reused kept display was dead on first frame — torn down"
        );
        arrange::after_leave(torn.backend, torn.group());
        drop(torn); // keepalive Drop outside the lock (may block)
        emit_released(1);
    }

    /// Invalidate every display of `backend` (compositor gone). Any lifecycle,
    /// including Active — those sessions rebuild. Drops keepalives outside the
    /// lock (dead sockets fail fast). Selects by backend, not slot/state.
    pub(super) fn invalidate_backend(backend: &str) {
        let Some(r) = REG.get() else { return };
        let removed = {
            let mut es = r.entries.lock().unwrap();
            drain_where(&mut es, |e| e.backend == backend)
        };
        removed.finish("invalidated — compositor instance gone");
    }

    /// Session keepalive. Drop releases the registry hold; a stale lease
    /// (reused + re-stamped, or torn down) is a no-op.
    struct DisplayLease {
        generation: u64,
        /// The session's quit flag. Where it stops the display, the drop tears down now;
        /// a bare disconnect lingers.
        quit: QuitFlag,
        /// The lease took over a display it did not make: a kept one, or another session's.
        reused: bool,
        /// [`crate::suspend::slept`] when the lease began.
        slept_at: Duration,
    }

    impl Drop for DisplayLease {
        fn drop(&mut self) {
            let slept = crate::suspend::slept_since(self.slept_at);
            let stopped = self.quit.stops(self.reused);
            release(self.generation, stopped, self.quit.access(), slept);
        }
    }

    #[path = "../registry/arrange.rs"]
    mod arrange;

    /// Arrange the group of display `generation` again: a client moved one of its screens.
    pub(super) fn arrange_again(vd: &mut dyn VirtualDisplay, generation: u64) {
        let group = (reg().entries.lock().unwrap().iter())
            .find(|e| e.generation == generation)
            .map(Entry::group);
        if let Some(group) = group {
            arrange::arrange(vd, &group, None, None);
        }
    }

    pub(super) fn reloaded(backend: &'static str) {
        arrange::reloaded(backend);
    }

    /// Arrange each group in the pool once, through the backend it lives on.
    pub(super) fn arrange_all(fresh: bool) {
        let Some(r) = REG.get() else { return };
        let mut groups: Vec<(&'static str, String)> = (r.entries.lock().unwrap().iter())
            .map(|e| (e.backend, e.group()))
            .collect();
        groups.sort();
        groups.dedup();
        for (backend, group) in groups {
            let Some(mut vd) = crate::backend_by_id(backend) else {
                continue;
            };
            if fresh {
                arrange::arrange_afresh(&mut *vd, &group);
            } else {
                arrange::arrange(&mut *vd, &group, None, None);
            }
        }
    }

    #[cfg(test)]
    #[path = "../registry/linux_tests.rs"]
    mod tests;
}

#[cfg(all(test, not(target_os = "linux")))]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    use crate::fake::{Call, FakeDisplay};
    use crate::Mode;

    /// Off Linux the backend holds the lease, so the registry hands it the quit flag even
    /// where the session did not, then creates.
    #[test]
    fn off_linux_an_acquire_hands_the_backend_the_quit_flag_then_creates() {
        let mode = Mode {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let fake = FakeDisplay::new("pf-vdisplay");
        let quit = Arc::new(AtomicBool::new(false));
        let out = super::acquire(
            &mut fake.boxed(),
            mode,
            None,
            crate::Glass::default(),
            quit,
            Some(7),
        )
        .expect("create");
        assert_eq!(out.node_id, 1);
        assert_eq!(fake.take_calls(), [Call::SetQuitFlag, Call::Create(mode)]);
    }

    /// Off Linux the backend reports its own displays (the Windows manager, as it commits), so
    /// an acquire through the registry reports nothing, owned or joined.
    #[test]
    fn off_linux_the_registry_reports_no_display_event() {
        let name = "off_linux_the_registry_reports_no_display_event";
        crate::fake::in_child(module_path!(), name, &[], || {
            let fake = FakeDisplay::new("pf-vdisplay");
            let log = fake.clone();
            let sink = move |_| log.log(Call::Note("event".into()));
            assert!(crate::DISPLAY_EVENT_SINK.set(Box::new(sink)).is_ok());
            let quit = || Arc::new(AtomicBool::new(false));
            let mode = Mode {
                width: 1920,
                height: 1080,
                refresh_hz: 60,
                refresh_mhz: 0,
            };
            super::acquire(
                &mut fake.boxed(),
                mode,
                None,
                crate::Glass::default(),
                quit(),
                None,
            )
            .expect("create");
            fake.script(|s| s.ownership = crate::DisplayOwnership::External);
            super::acquire(
                &mut fake.boxed(),
                mode,
                None,
                crate::Glass::default(),
                quit(),
                None,
            )
            .expect("join");
            let notes: Vec<_> = (fake.take_calls().into_iter())
                .filter(|c| matches!(c, Call::Note(_)))
                .collect();
            assert_eq!(notes, []);
        });
    }
}
