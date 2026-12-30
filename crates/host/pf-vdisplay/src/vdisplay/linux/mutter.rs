//! GNOME/Mutter virtual-display backend via Mutter's *direct* D-Bus APIs
//! (the gnome-remote-desktop path; not the xdg portal, which needs an
//! interactive grant).
//!
//! Handshake: RemoteDesktop.CreateSession → ScreenCast.CreateSession
//! (anchored on that SessionId) → RecordVirtual → Start, then
//! PipeWireStreamAdded. Size is PipeWire format negotiation
//! ([`VirtualOutput::preferred_mode`]), not a D-Bus argument. Sessions
//! die with the connection, so a keepalive thread owns it.
//!
//! Needs a live Mutter (`gnome-shell`, or `gnome-shell --headless`) on
//! the session bus. [`crate::detect`] picks it from the `PUNKTFUNK_COMPOSITOR=mutter`
//! pin, a live `gnome-shell`, or else the stored `XDG_CURRENT_DESKTOP=GNOME`.
//!
//! GNOME cannot rematch a virtual monitor (Mutter mints a fresh EDID
//! serial per RecordVirtual). The host remembers the scale for the screen
//! ([`crate::Screen`]) and reapplies it at connect.

use super::{Mode, VirtualDisplay, VirtualOutput};
use anyhow::{anyhow, bail, Context, Result};
use ashpd::zbus;
use futures_util::future::{AbortHandle, AbortRegistration, Abortable, Aborted};
use futures_util::StreamExt;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

#[path = "mutter/dark.rs"]
pub(crate) mod dark;

const BUS_RD: &str = "org.gnome.Mutter.RemoteDesktop";
const BUS_SC: &str = "org.gnome.Mutter.ScreenCast";
const BUS_DC: &str = "org.gnome.Mutter.DisplayConfig";
/// `ApplyMonitorsConfig` method 1 = temporary. Auto-reverts on the next
/// monitor change (our virtual output going away), so the layout never
/// lands in monitors.xml.
const APPLY_TEMPORARY: u32 = 1;

/// Mutter cursor-mode 2: pointer as `SPA_META_Cursor`, not burned into
/// frames. Use whenever `set_hw_cursor` is on. Embedded painting on a
/// virtual stream is suppressed whenever any physical head uses a
/// hardware cursor, so dmabuf frames have no pointer and cursor-only
/// motion does not re-record.
const CURSOR_METADATA: u32 = 2;
/// Mutter cursor-mode 1: compositor paints the pointer into frames.
/// Fallback when `set_hw_cursor` is off (the encode backend cannot
/// composite metadata). On a virtual stream it only paints the MemFd/SHM
/// path, and only on unrelated damage.
const CURSOR_EMBEDDED: u32 = 1;

/// Process-wide mutex around every add/remove/apply of a virtual
/// monitor. Concurrent rebuilds SIGSEGV gnome-shell inside
/// `meta_monitor_manager_rebuild`. One mutation at a time also keeps
/// [`wait_virtual_connector`]'s "connector absent from MY pre-snapshot"
/// from naming a sibling. Sessions run on dedicated threads, so blocking
/// a std mutex across that thread's single-future awaits is safe.
///
/// D-Bus calls return while Mutter is still rebuilding (and, for
/// `APPLY_TEMPORARY`, still auto-reverting). Every locked section ends
/// with [`settle_topology`] before the guard drops. [`StopGuard`]'s Drop
/// waits for Stop + settle: a fire-and-forget flag would let the next
/// `RecordVirtual` take the lock while the doomed session still stands.
static TOPOLOGY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The connector of the first session's virtual monitor, once identified. `None` while a new
/// first session brings its monitor up. A tablet pin ([`map_tablet`]) maps onto it.
static STREAMED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Mutter virtual-display driver. Each `create` spins a keepalive thread
/// that owns the D-Bus sessions behind the virtual monitor.
pub struct MutterDisplay {
    /// First display of the group. A later sibling extends into the
    /// already-exclusive desktop; re-applying the sole-monitor config
    /// would disable the first session's virtual. Defaults true.
    first_in_group: bool,
    /// `set_hw_cursor`: metadata cursor-mode when on; embedded when off
    /// (see [`CURSOR_EMBEDDED`]).
    hw_cursor: bool,
    /// Connecting client's cert fingerprint, set before `create`. Keys
    /// the host-persisted scale (Mutter mints a fresh EDID serial, so
    /// `monitors.xml` never rematches).
    client_fp: Option<[u8; 32]>,
    /// The session's topology ([`VirtualDisplay::set_topology`]).
    topology: Option<crate::policy::Topology>,
    /// Identity slot the last `create` resolved. Reported via
    /// [`last_identity_slot`](VirtualDisplay::last_identity_slot) for
    /// group arrangement and `/display/state`.
    last_slot: Option<u32>,
    /// `mode_conflict: join` admitted this session.
    join_live: bool,
    /// The last `create`'s connector (`Meta-N`), set by its session thread once
    /// identified. A joiner records that connector.
    join_name: Option<crate::backend::JoinName>,
}

impl MutterDisplay {
    pub fn new() -> Result<Self> {
        Ok(MutterDisplay {
            first_in_group: true,
            hw_cursor: false,
            client_fp: None,
            topology: None,
            last_slot: None,
            join_live: false,
            join_name: None,
        })
    }
}

/// Cheap check that the host is in a GNOME session. Fallback only:
/// [`crate::available`] treats a live `gnome-shell` `/proc` scan as
/// authority, because a host launched from systemd/TTY/ssh never
/// inherited a desktop name.
///
/// Only the stored session's desktop name, which no live session clears.
/// Sniffing `DESKTOP_SESSION` / `XDG_SESSION_DESKTOP` would revive a stale
/// `gnome` after a shell crash and route the next client into a dead session.
pub fn is_available() -> bool {
    pf_host_config::session::current_desktop()
        .is_some_and(|d| d.to_ascii_uppercase().contains("GNOME"))
}

impl VirtualDisplay for MutterDisplay {
    fn kind(&self) -> crate::DisplayKind {
        crate::DisplayKind::Own(crate::Compositor::Mutter)
    }

    fn set_first_in_group(&mut self, first: bool) {
        self.first_in_group = first;
    }

    /// Not under [`TOPOLOGY_LOCK`]: a new display's session holds it until its monitor shows,
    /// and the monitor shows only once the registry attaches the capture, after its pass. That
    /// pass reads the display unnamed and moves nothing; the pass three seconds later reads
    /// the settled layout.
    fn heads(&self) -> Result<Vec<crate::monitors::PhysicalMonitor>> {
        list_monitors()
    }

    /// A dead host's journaled monitors: Mutter re-enabled them when that host's session
    /// closed. Ones it left asleep under its wake watch are powered on: that watch is gone.
    fn undo(&mut self, undo: &crate::topology_journal::Undo) -> Result<()> {
        match undo {
            crate::topology_journal::Undo::EnableHeads { heads } => {
                if heads.iter().any(|h| h.asleep) {
                    set_power_save(POWER_SAVE_ON)?;
                }
                Ok(())
            }
            _ => bail!("no undo in mutter for {undo:?}"),
        }
    }

    fn sleep_heads(&mut self, _names: &[String]) -> Result<()> {
        set_power_save(POWER_SAVE_OFF)
    }

    fn wake_heads(&mut self, _names: &[String]) -> Result<()> {
        set_power_save(POWER_SAVE_ON)
    }

    /// GNOME's power daemon wakes a monitor only after its own idle timeout.
    fn idle_watch(&self) -> Option<crate::backend::IdleWatch> {
        Some(crate::backend::IdleWatch::Mutter)
    }

    /// One temporary config: each monitor named at its place, the rest where Mutter shows them,
    /// the whole shifted to start at the origin. Under [`TOPOLOGY_LOCK`], so it reads and
    /// replaces the layout a session's own config left.
    fn place_heads(&mut self, moves: &[(String, i32, i32)]) -> Result<()> {
        // A session that holds the lock waits on its capture, which the registry attaches only
        // after this pass: waiting here would stall it. The pass three seconds later moves.
        let _topology = match TOPOLOGY_LOCK.try_lock() {
            Ok(held) => held,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                bail!("a display's session is changing the layout")
            }
        };
        on_own_runtime(async {
            let dc = display_config().await?;
            let state = get_state(&dc).await?;
            let config = moved_config(&state, moves);
            let none = HashMap::<String, Value<'static>>::new();
            let applied: zbus::Result<()> = (dc.call(
                "ApplyMonitorsConfig",
                &(state.0, APPLY_TEMPORARY, config, none),
            ))
            .await;
            applied.context("DisplayConfig.ApplyMonitorsConfig (place monitors)")?;
            settle_topology(Some(&dc), None).await;
            Ok(())
        })
    }

    /// Also reports the slot `create` will resolve for this device, read without taking one, so
    /// a reuse and the same-client retire know whose display this is before any create.
    /// `per-client-mode` keys on a mode only `create` has; the 0x0 peek finds none there.
    fn set_client_identity(&mut self, fingerprint: Option<[u8; 32]>) {
        self.client_fp = fingerprint;
        self.last_slot = crate::identity::peek_slot(fingerprint, (0, 0));
    }

    fn client_identity(&self) -> Option<[u8; 32]> {
        self.client_fp
    }

    fn set_topology(&mut self, topology: Option<crate::policy::Topology>) {
        self.topology = topology;
    }

    fn topology(&self) -> Option<crate::policy::Topology> {
        Some(crate::create_topology(self.topology, self.client_fp))
    }

    fn accepts_kept(&self, identity_slot: Option<u32>, _output_name: Option<&str>) -> bool {
        crate::identity::may_reuse(identity_slot, self.client_fp)
    }

    fn set_hw_cursor(&mut self, on: bool) {
        self.hw_cursor = on;
    }

    fn hw_cursor(&self) -> bool {
        self.hw_cursor
    }

    fn last_identity_slot(&self) -> Option<u32> {
        self.last_slot
    }

    fn set_join_live(&mut self, on: bool) {
        self.join_live = on;
    }

    fn join_live(&self) -> bool {
        self.join_live
    }

    fn last_join_name(&self) -> Option<crate::backend::JoinName> {
        self.join_name.clone()
    }

    /// `RecordMonitor` of the owner's virtual connector, in a session of its own.
    fn join_cast(
        &mut self,
        name: &str,
        _node_id: u32,
    ) -> Result<Option<crate::backend::SessionCast>> {
        Ok(Some(
            stream_existing_output(name, self.hw_cursor)?.into_cast(),
        ))
    }

    fn create(&mut self, screen: &crate::Screen) -> Result<VirtualOutput> {
        let mode = screen.mode();
        // RecordVirtual owns EDID identity, so the slot never lands on
        // the monitor. The host keeps the screen's scale instead (`Screen::note`).
        self.last_slot = crate::identity::resolve_slot(self.client_fp, (mode.width, mode.height));
        let made = (mode.width, mode.height);
        let remembered_scale = screen.scale(&crate::screen::Live::new(made, None));
        if let Some(scale) = remembered_scale {
            tracing::info!(scale, "mutter: starting the client's screen scaled");
        }
        let screen = screen.clone();
        let (setup_tx, setup_rx) = std::sync::mpsc::channel::<Result<Reported, String>>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        // Sender lives as long as the session thread. Drop waits on
        // `Disconnected` for Stop + settle — the happens-before that
        // orders "old monitor gone" before "next monitor created".
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let first_in_group = self.first_in_group;
        let hw_cursor = self.hw_cursor;
        let client_fp = self.client_fp;
        let topology = self.topology;
        let join_name = crate::backend::JoinName::default();
        self.join_name = Some(join_name.clone());
        if first_in_group {
            *streamed() = None;
        }
        thread::Builder::new()
            .name("punktfunk-mutter-vout".into())
            .spawn(move || {
                // Signals `done_rx` on every exit path.
                let _done = done_tx;
                session_thread(
                    setup_tx,
                    stop_thread,
                    mode,
                    first_in_group,
                    hw_cursor,
                    screen,
                    remembered_scale,
                    client_fp,
                    topology,
                    join_name,
                )
            })
            .context("spawn Mutter virtual-output thread")?;

        // Built before the wait so every error arm sets the flag. A
        // thread that finishes after we gave up parks at most one 200 ms
        // tick. `report_node` is the primary stop; this covers a thread
        // still elsewhere when the timeout fires.
        let guard = StopGuard {
            stop,
            done: done_rx,
        };

        // 45 s: a session queued on TOPOLOGY_LOCK must outwait a sibling
        // (~10 s stream + 6 s connector + apply) plus its own handshake.
        let (node_id, rate_mhz) = match setup_rx.recv_timeout(Duration::from_secs(45)) {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => bail!("Mutter virtual monitor failed: {e}"),
            Err(_) => bail!("timed out creating the Mutter virtual monitor"),
        };
        tracing::info!(
            node_id,
            w = mode.width,
            h = mode.height,
            "Mutter virtual monitor ready"
        );
        let mut out = VirtualOutput::owned(
            node_id,
            Some((mode.width, mode.height, mode.refresh_hz)),
            Box::new(guard),
        );
        out.refresh_mhz = rate_mhz;
        Ok(out)
    }
}

/// Dropping this ends the keepalive thread and closes the D-Bus
/// connection; Mutter then tears the sessions and virtual monitor down.
///
/// Drop is synchronous and bounded: it waits for Stop +
/// [`settle_topology`] under [`TOPOLOGY_LOCK`]. Callers that re-create
/// immediately need that wait — a fire-and-forget flag would let the next
/// `RecordVirtual` take the lock while this monitor still stands.
struct StopGuard {
    stop: Arc<AtomicBool>,
    /// `Disconnected` when the session thread (owner of the sender) returns.
    done: std::sync::mpsc::Receiver<()>,
}

impl Drop for StopGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // One 200 ms park + Stop + ≤4 s settle, plus a sibling holding
        // TOPOLOGY_LOCK (~16 s of stream + connector waits). Timeout is
        // degraded-but-safe: the next mutation still queues; only the
        // wake-up ordering is lost.
        match self.done.recv_timeout(Duration::from_secs(20)) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => tracing::warn!(
                "mutter: virtual-output teardown did not confirm within 20 s — proceeding; the \
                 next topology mutation may race the shell's rebuild"
            ),
        }
    }
}

/// Keepalive: D-Bus handshake on a private runtime, report the PipeWire
/// node, hold the connection until stopped. `first_in_group` gates the
/// topology apply (a later sibling extends rather than re-clobbering).
/// `remembered_scale` is requested at connect; a scale the desktop moves to afterwards is
/// noted for `screen`, the one `create` was handed: GNOME cannot persist it.
// Held across setup/teardown awaits: this OS thread owns a single-future
// runtime, so the guard blocks sibling session threads, not a shared
// executor (see TOPOLOGY_LOCK).
#[allow(clippy::await_holding_lock, clippy::too_many_arguments)]
fn session_thread(
    setup_tx: Sender<Result<Reported, String>>,
    stop: Arc<AtomicBool>,
    mode: Mode,
    first_in_group: bool,
    hw_cursor: bool,
    screen: crate::Screen,
    remembered_scale: Option<f64>,
    // Whose display this is, for the per-device topology (§6.1). `None` is the host policy.
    client_fp: Option<[u8; 32]>,
    // The session's topology; `None` reads `client_fp`'s.
    topology: Option<crate::policy::Topology>,
    // Filled with the connector once identified, so a `join` session can record it.
    join_name: crate::backend::JoinName,
) {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = setup_tx.send(Err(format!("build tokio runtime: {e}")));
            return;
        }
    };
    rt.block_on(async move {
        // Setup is one RMW on Mutter's monitor state. Hold TOPOLOGY_LOCK
        // across it so concurrent sessions cannot interleave rebuilds or
        // poison connector diffs. Dropped before the keepalive park.
        let topology_guard = TOPOLOGY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // The opener may have given up while this thread queued on the lock: a session it
        // will never read would still add and remove a monitor under the desktop.
        if stop.load(Ordering::Relaxed) {
            let _ = setup_tx.send(Err("the opener gave up before the session started".into()));
            return;
        }
        // Extend: no config change. Primary: virtual primary, physicals
        // kept. Exclusive: virtual sole output. `Auto` is resolved upstream.
        use crate::policy::Topology;
        let topo = crate::create_topology(topology, client_fp);
        let topo_policy = matches!(topo, Topology::Primary | Topology::Exclusive);
        // Only the first display of the group applies the topology. Mutter lays a new set of
        // monitors out from scratch, lighting monitors the topology turned off, so a later
        // display re-applies the layout from before its RecordVirtual, itself at the row's end.
        let want_config = first_in_group && topo_policy;
        let exclusive = matches!(topo, Topology::Exclusive);
        if !exclusive {
            dark::light();
        }
        // Pre-virtual snapshot: the new connector is "present now, absent
        // then". Taken even when we will not touch topology (scale
        // tracking). Failure degrades to no-topology + no-scale persist.
        let dc_pre = match display_config().await {
            Ok(dc) => match get_state(&dc).await {
                Ok(state) => Some((dc, state)),
                Err(e) => {
                    tracing::warn!(error = %format!("{e:#}"), "mutter: GetCurrentState (pre) failed; topology + scale persistence off");
                    None
                }
            },
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "mutter: DisplayConfig unavailable; topology + scale persistence off");
                None
            }
        };

        // Read before the session exists: its input wakes the desk. Monitors kept dark for a
        // lifted lock screen count: GNOME may have powered them on for an instant.
        let asleep_now = match &dc_pre {
            Some((dc, _)) if want_config && exclusive => dark::kept() || desk_asleep(dc).await,
            _ => false,
        };
        let mut asleep: Option<(u64, Vec<String>)> = None;

        let session = match connect(mode, hw_cursor, remembered_scale).await {
            Ok(s) => s,
            Err(e) => {
                let _ = setup_tx.send(Err(format!("{e:#}")));
                // RecordVirtual may have added the monitor even if the
                // node-id wait failed. Connections dropped in `connect`,
                // so Mutter is removing it — settle before the lock drops.
                settle_topology(None, None).await;
                return;
            }
        };
        // Stop if nobody is listening. Everything below mutates the
        // desktop on behalf of a session that could no longer undo it.
        if !report_node(&setup_tx, &session).await {
            // Monitor is already being removed. Settle under the lock.
            drop(session);
            settle_topology(None, None).await;
            return;
        }
        // The send can also land as `create`'s recv_timeout fires: the
        // value sits in the queue, send reports ok, StopGuard drops.
        // Check the flag before topology work so a doomed session never
        // applies a sole-monitor config.
        if stop.load(Ordering::Relaxed) {
            tracing::warn!(
                "mutter: the opener gave up as the handshake completed — stopping without touching \
                 the desktop topology"
            );
            let _ = session.rd_session.call_method("Stop", &()).await;
            drop(session);
            settle_topology(None, None).await;
            return;
        }

        // Name the new connector, then — if this session owns topology —
        // make it primary so the shell lands on the streamed surface.
        // Without this a physical-attached host streams wallpaper.
        // Best-effort: failure logs and streaming continues.
        let mut tracked: Option<(zbus::Proxy<'static>, CurrentState, String)> = None;
        if let Some((dc, pre)) = dc_pre {
            match wait_virtual_connector(&dc, &pre, mode).await {
                Ok((vconn, state)) => {
                    if want_config {
                        if asleep_now {
                            asleep = Some(journal_asleep(&pre));
                        }
                        match make_virtual_primary(
                            &dc,
                            mode,
                            &pre,
                            &state,
                            &vconn,
                            exclusive,
                            remembered_scale,
                        )
                        .await
                        {
                            Ok(()) => {
                                if exclusive {
                                    dark::leave_out(&dc, &pre).await;
                                }
                                tracing::info!(
                                    exclusive,
                                    "mutter: virtual output set as the primary monitor (physicals {})",
                                    if exclusive { "disabled" } else { "kept" }
                                )
                            }
                            Err(e) => tracing::warn!(
                                error = %format!("{e:#}"),
                                "mutter: virtual output not made primary — streaming continues, but the desktop may render on the physical monitor"
                            ),
                        }
                    } else if topo_policy {
                        let build = |vmode: &str, size, scale| {
                            beside_config(&pre, &state, &vconn, vmode, size, scale)
                        };
                        let what = "place a further screen";
                        match apply_virtual(&dc, mode, &state, &vconn, remembered_scale, what, build)
                            .await
                        {
                            Ok(()) => {
                                // Mutter lit the monitors for the new screen, and this layout
                                // leaves them out again.
                                if exclusive && dark::lit(&pre).is_empty() {
                                    dark::leave_out(&dc, &pre).await;
                                }
                                tracing::info!(
                                    "mutter: further screen added at the end of the row, the rest kept"
                                )
                            }
                            Err(e) => tracing::warn!(
                                error = %format!("{e:#}"),
                                "mutter: further screen left where Mutter put it — monitors the topology turned off may be lit"
                            ),
                        }
                    }
                    let _ = join_name.set(vconn.clone());
                    if first_in_group {
                        *streamed() = Some(vconn.clone());
                    }
                    tracked = Some((dc, pre, vconn));
                }
                Err(e) => tracing::warn!(
                    error = %format!("{e:#}"),
                    "mutter: virtual connector not identified; topology + scale persistence off"
                ),
            }
        }

        // Rebuilds this setup caused (RecordVirtual, ApplyMonitorsConfig,
        // auto-revert of a sibling's temporary config) must finish before
        // the lock drops. Cheap when already quiet: one read + 150 ms.
        settle_topology(tracked.as_ref().map(|(dc, _, _)| dc), None).await;
        drop(topology_guard);

        // Keep `session` (and its zbus connection) alive. Every ~5 s
        // (25 × 200 ms) persist a mid-stream scale change; teardown-only
        // would lose it on a host crash.
        let observed = match &tracked {
            Some((dc, _, vconn)) => get_state(dc)
                .await
                .ok()
                .and_then(|s| logical_scale(&s, vconn)),
            None => None,
        };
        let mut known = scale_baseline(observed, remembered_scale);
        let mut ticks: u32 = 0;
        while !stop.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(200)).await;
            ticks = ticks.wrapping_add(1);
            if ticks % 25 == 0 {
                if let Some((dc, _, vconn)) = &tracked {
                    persist_scale_change(dc, vconn, &screen, mode, &mut known).await;
                }
            }
        }
        // Before Stop: the virtual output must still exist to be read.
        if let Some((dc, _, vconn)) = &tracked {
            persist_scale_change(dc, vconn, &screen, mode, &mut known).await;
        }

        // Stop the screencast; do not ApplyMonitorsConfig — a reconfig
        // during this teardown SIGSEGVs gnome-shell. APPLY_TEMPORARY
        // reverts once the output and our DisplayConfig proxy close.
        // Hold TOPOLOGY_LOCK until settle: the next create often follows.
        let _topology_guard = TOPOLOGY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = session.rd_session.call_method("Stop", &()).await;
        let vconn = tracked.as_ref().map(|(_, _, v)| v.clone());
        let mut current = streamed();
        if current.is_some() && *current == vconn {
            *current = None;
        }
        drop(current);
        // Mutter lays the remaining monitors out again once this one is
        // gone. Drop ours, then observe settle on a fresh connection.
        drop(tracked);
        drop(session);
        settle_topology(None, vconn.as_deref()).await;
        if let Some((seq, names)) = asleep {
            // Off this thread: the sleep and its wake watch build runtimes of their own.
            crate::topology_journal::sleep_later(crate::Compositor::Mutter.id(), names);
            crate::topology_journal::done(seq);
        }
    });
}

/// `PowerSaveMode` of `org.gnome.Mutter.DisplayConfig`: every monitor on, or powered off.
const POWER_SAVE_ON: i32 = 0;
const POWER_SAVE_OFF: i32 = 3;

/// Is every monitor in a power save mode? A desk that does not say reads as lit.
async fn desk_asleep(dc: &zbus::Proxy<'_>) -> bool {
    matches!(dc.get_property::<i32>("PowerSaveMode").await, Ok(mode) if mode > POWER_SAVE_ON)
}

/// Journal the lit monitors of `pre` as asleep before the stream, and name them. Mutter
/// re-enables them itself, so the entry only tells the host after a dead one to power the
/// desk off again.
fn journal_asleep(pre: &CurrentState) -> (u64, Vec<String>) {
    use crate::topology_journal::{push, Head, Undo};
    let lit = pre.2.iter().flat_map(|logical| logical.5.iter());
    let names: Vec<String> = lit
        .filter(|spec| !is_virtual_connector(&spec.0))
        .map(|spec| spec.0.clone())
        .collect();
    let heads = names.iter().map(|name| Head {
        name: name.clone(),
        mode: None,
        at: None,
        asleep: true,
    });
    let heads = heads.collect();
    (
        push(crate::Compositor::Mutter.id(), Undo::EnableHeads { heads }),
        names,
    )
}

/// Write the desk's `PowerSaveMode`. It is one mode for every monitor.
fn set_power_save(mode: i32) -> Result<()> {
    on_own_runtime(async move {
        let dc = display_config().await?;
        dc.set_property("PowerSaveMode", mode)
            .await
            .context("set PowerSaveMode")
    })
}

const BUS_IDLE: &str = "org.gnome.Mutter.IdleMonitor";

/// A user-active watch on Mutter's idle monitor: `WatchFired` with its id at the next input,
/// once. Mutter drops the watch with the connection, which lives on `rt`.
pub(crate) struct UserActiveWatch {
    rt: Option<tokio::runtime::Runtime>,
    fired: Option<zbus::proxy::SignalStream<'static>>,
    id: u32,
    cancel: AbortHandle,
    cancelled: Option<AbortRegistration>,
}

impl UserActiveWatch {
    /// On a thread of its own: the caller may be inside the host's async runtime.
    pub(crate) fn arm() -> Result<Self> {
        let armed = std::thread::scope(|s| s.spawn(Self::arm_here).join());
        armed.unwrap_or_else(|_| Err(anyhow!("IdleMonitor thread panicked")))
    }

    fn arm_here() -> Result<Self> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("build tokio runtime (IdleMonitor)")?;
        let (fired, id) = rt.block_on(async {
            let conn = pf_portal::session_bus()
                .await
                .context("connect session D-Bus (IdleMonitor)")?;
            let path = "/org/gnome/Mutter/IdleMonitor/Core";
            let monitor = zbus::Proxy::new(&conn, BUS_IDLE, path, BUS_IDLE).await?;
            // Subscribed before the watch exists: its one signal is not missed.
            let fired = monitor.receive_signal("WatchFired").await?;
            let id: u32 = monitor
                .call("AddUserActiveWatch", &())
                .await
                .context("AddUserActiveWatch")?;
            anyhow::Ok((fired, id))
        })?;
        let (cancel, cancelled) = AbortHandle::new_pair();
        Ok(UserActiveWatch {
            rt: Some(rt),
            fired: Some(fired),
            id,
            cancel,
            cancelled: Some(cancelled),
        })
    }
}

impl crate::wake_watch::Armed for UserActiveWatch {
    fn wait(mut self: Box<Self>) -> Result<()> {
        let this = &mut *self;
        let (rt, id) = (this.rt.as_ref().context("no runtime")?, this.id);
        let cancelled = this.cancelled.take().context("waited twice")?;
        let fired = this.fired.as_mut().context("no signal stream")?;
        let input = async {
            loop {
                let signal = fired.next().await.context("the session bus closed")?;
                if signal.body().deserialize::<u32>().ok() == Some(id) {
                    return anyhow::Ok(());
                }
            }
        };
        match rt.block_on(Abortable::new(input, cancelled)) {
            Ok(input) => input,
            Err(Aborted) => Ok(()),
        }
    }

    fn canceller(&self) -> Box<dyn FnOnce() + Send> {
        let cancel = self.cancel.clone();
        Box::new(move || cancel.abort())
    }
}

impl Drop for UserActiveWatch {
    /// zbus drops a signal stream by spawning onto the runtime it is in, so `fired` goes
    /// inside `rt`. A runtime dropped inside another one panics; a background shutdown does not.
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            let inside = rt.enter();
            self.fired = None;
            drop(inside);
            rt.shutdown_background();
        }
    }
}

/// Bounded wait for Mutter's topology to go quiet. Called at the end of
/// every [`TOPOLOGY_LOCK`] section, before the guard drops.
///
/// Two phases over `GetCurrentState`: (1) if `gone` names a removed
/// connector, wait until it is absent (`Stop` returns before the shell
/// finishes the rebuild); (2) wait until the config serial holds across
/// two reads — add/remove/apply and auto-revert each bump it.
///
/// `dc` reuses the session proxy; otherwise a short-lived connection
/// (teardown closes its own first — APPLY_TEMPORARY revert waits on
/// that close). Best-effort: a read error usually means the shell is
/// gone; the deadline keeps a hotplug storm from parking forever.
async fn settle_topology(dc: Option<&zbus::Proxy<'_>>, gone: Option<&str>) {
    let fresh;
    let dc = match dc {
        Some(p) => p,
        None => match display_config().await {
            Ok(p) => {
                fresh = p;
                &fresh
            }
            Err(_) => {
                // No DisplayConfig (crashed shell?): a fixed grace still
                // beats returning into the next mutation instantly.
                tokio::time::sleep(Duration::from_millis(300)).await;
                return;
            }
        },
    };
    let started = Instant::now();
    let deadline = started + Duration::from_secs(4);
    if let Some(conn) = gone {
        loop {
            match get_state(dc).await {
                Ok(s) if !connectors(&s).contains(conn) => break,
                Ok(_) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                _ => break, // read error (shell gone) or deadline — proceed
            }
        }
    }
    let mut last: Option<u32> = None;
    loop {
        match get_state(dc).await {
            Ok(s) => {
                if last == Some(s.0) {
                    break;
                }
                last = Some(s.0);
            }
            Err(_) => break,
        }
        if Instant::now() >= deadline {
            tracing::warn!(
                "mutter: the monitor topology did not settle within 4 s — proceeding (a concurrent \
                 hotplug?)"
            );
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let waited = started.elapsed();
    if waited > Duration::from_millis(600) {
        tracing::info!(
            waited_ms = waited.as_millis() as u64,
            removed = gone.is_some(),
            "mutter: waited out a monitor-topology rebuild before releasing the lock"
        );
    }
}

/// Record an existing monitor by connector (the monitor-mirror path).
/// Returns the PipeWire node id and a keepalive whose drop stops the
/// recording.
///
/// Same private ScreenCast API as the virtual path, `RecordMonitor`
/// instead of `RecordVirtual` — still Mutter's direct D-Bus, no portal
/// grant. Not under [`TOPOLOGY_LOCK`]: mirroring neither adds/removes a
/// monitor nor applies a config.
pub(crate) fn stream_existing_output(
    connector: &str,
    hw_cursor: bool,
) -> Result<crate::mirror::MirrorStream> {
    let (setup_tx, setup_rx) = std::sync::mpsc::channel::<Result<Reported, String>>();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    let connector_thread = connector.to_string();
    thread::Builder::new()
        .name("punktfunk-mutter-mirror".into())
        .spawn(move || mirror_thread(setup_tx, stop_thread, connector_thread, hw_cursor))
        .context("spawn Mutter monitor-mirror thread")?;
    // Built before the wait so a timeout still signals the thread,
    // rather than leaving a RecordMonitor cast on a real head.
    let guard = crate::proc::StopFlag(stop);
    let node_id = match setup_rx.recv_timeout(Duration::from_secs(20)) {
        Ok(Ok((node_id, _))) => node_id,
        Ok(Err(e)) => bail!("Mutter monitor mirror failed: {e}"),
        Err(_) => bail!("timed out recording the Mutter output {connector:?}"),
    };
    Ok(crate::mirror::MirrorStream {
        node_id,
        // RecordMonitor's node is on the user's PipeWire daemon.
        remote_fd: None,
        // Not a portal session: cursor-mode was set on RecordMonitor
        // and Mutter honours it, so there is nothing to report back.
        cursor_mode: None,
        keepalive: Box::new(guard),
        deferred: None,
    })
}

/// D-Bus connection behind a mirrored-monitor cast. Drop of the opener's
/// keepalive is what stops it.
fn mirror_thread(
    setup_tx: Sender<Result<Reported, String>>,
    stop: Arc<AtomicBool>,
    connector: String,
    hw_cursor: bool,
) {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = setup_tx.send(Err(format!("build tokio runtime: {e}")));
            return;
        }
    };
    rt.block_on(async move {
        let session = match connect_monitor(&connector, hw_cursor).await {
            Ok(s) => s,
            Err(e) => {
                let _ = setup_tx.send(Err(format!("{e:#}")));
                return;
            }
        };
        if !report_node(&setup_tx, &session).await {
            return;
        }
        while !stop.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        // No virtual output was added, so no removal rebuild to settle.
        let _ = session.rd_session.call_method("Stop", &()).await;
    });
}

/// RecordMonitor handshake: RemoteDesktop session → ScreenCast session
/// anchored to it → record `connector` → node id after Start.
async fn connect_monitor(connector: &str, hw_cursor: bool) -> Result<MutterSession> {
    let (conn, rd_session, sc_session) = open_rd_sc().await?;

    // Only cursor-mode: the mode belongs to the monitor's owner, not us.
    let mut rec: HashMap<&str, Value> = HashMap::new();
    rec.insert(
        "cursor-mode",
        Value::from(if hw_cursor {
            CURSOR_METADATA
        } else {
            CURSOR_EMBEDDED
        }),
    );
    let stream_path: OwnedObjectPath = sc_session
        .call("RecordMonitor", &(connector, rec))
        .await
        .with_context(|| format!("Session.RecordMonitor({connector:?})"))?;

    let session = start_and_await_node(conn, rd_session, sc_session, stream_path).await?;
    tracing::info!(
        connector,
        node_id = session.node_id,
        "mutter: recording an existing monitor"
    );
    Ok(session)
}

/// Shared steps 1–2: session bus → RemoteDesktop session → ScreenCast
/// session anchored to it. Returns the connection because it IS the
/// sessions' lifetime — drop it and Mutter tears them down.
async fn open_rd_sc() -> Result<(zbus::Connection, zbus::Proxy<'static>, zbus::Proxy<'static>)> {
    let conn = pf_portal::session_bus()
        .await
        .context("connect session D-Bus")?;

    // RemoteDesktop session: the ScreenCast anchor, and the input path.
    let rd = zbus::Proxy::new(
        &conn,
        BUS_RD,
        "/org/gnome/Mutter/RemoteDesktop",
        "org.gnome.Mutter.RemoteDesktop",
    )
    .await
    .context("RemoteDesktop proxy (is gnome-shell / `gnome-shell --headless` running?)")?;
    let rd_path: OwnedObjectPath = rd
        .call("CreateSession", &())
        .await
        .context("RemoteDesktop.CreateSession")?;
    let rd_session = zbus::Proxy::new(
        &conn,
        BUS_RD,
        rd_path,
        "org.gnome.Mutter.RemoteDesktop.Session",
    )
    .await?;
    let session_id: String = rd_session
        .get_property("SessionId")
        .await
        .context("read SessionId")?;

    let sc = zbus::Proxy::new(
        &conn,
        BUS_SC,
        "/org/gnome/Mutter/ScreenCast",
        "org.gnome.Mutter.ScreenCast",
    )
    .await
    .context("ScreenCast proxy")?;
    let mut props: HashMap<&str, Value> = HashMap::new();
    props.insert("remote-desktop-session-id", Value::from(session_id));
    let sc_path: OwnedObjectPath = sc
        .call("CreateSession", &(props,))
        .await
        .context("ScreenCast.CreateSession")?;
    let sc_session = zbus::Proxy::new(
        &conn,
        BUS_SC,
        sc_path,
        "org.gnome.Mutter.ScreenCast.Session",
    )
    .await?;
    Ok((conn, rd_session, sc_session))
}

/// Subscribe to PipeWireStreamAdded before Start (the signal can land
/// while we are still subscribing), then start and wait for the node id.
async fn start_and_await_node(
    conn: zbus::Connection,
    rd_session: zbus::Proxy<'static>,
    sc_session: zbus::Proxy<'static>,
    stream_path: OwnedObjectPath,
) -> Result<MutterSession> {
    let stream = zbus::Proxy::new(
        &conn,
        BUS_SC,
        stream_path,
        "org.gnome.Mutter.ScreenCast.Stream",
    )
    .await?;
    let mut added = stream
        .receive_signal("PipeWireStreamAdded")
        .await
        .context("subscribe PipeWireStreamAdded")?;
    rd_session
        .call_method("Start", &())
        .await
        .context("RemoteDesktop.Session.Start")?;
    let msg = tokio::time::timeout(Duration::from_secs(10), added.next())
        .await
        .map_err(|_| anyhow!("PipeWireStreamAdded did not arrive within 10s"))?
        .ok_or_else(|| anyhow!("signal stream ended before PipeWireStreamAdded"))?;
    let (node_id,): (u32,) = msg
        .body()
        .deserialize()
        .context("PipeWireStreamAdded body")?;

    Ok(MutterSession {
        rd_session,
        _sc_session: sc_session,
        _conn: conn,
        node_id,
        rate_mhz: None,
    })
}

/// Hand the node id back to the opener. A failed send means the opener
/// already gave up (`recv_timeout`), so nothing will drop this keepalive.
/// Unwind here rather than park forever holding the D-Bus connection
/// that *is* the monitor's lifetime. `false` = stop now.
async fn report_node(setup_tx: &Sender<Result<Reported, String>>, session: &MutterSession) -> bool {
    if setup_tx
        .send(Ok((session.node_id, session.rate_mhz)))
        .is_ok()
    {
        return true;
    }
    tracing::warn!(
        node_id = session.node_id,
        "mutter: the virtual-output opener gave up before the handshake finished — stopping the \
         session instead of parking on it (a parked session keeps the monitor, and its topology, alive)"
    );
    let _ = session.rd_session.call_method("Stop", &()).await;
    false
}

/// Held for the stream's lifetime. `_conn` is the RAII teardown: drop
/// closes the D-Bus connection and Mutter tears the sessions down.
struct MutterSession {
    rd_session: zbus::Proxy<'static>,
    _sc_session: zbus::Proxy<'static>,
    _conn: zbus::Connection,
    node_id: u32,
    /// The rate a virtual monitor runs, in millihertz. `None` for a mirrored head.
    rate_mhz: Option<u32>,
}

/// What a session thread hands its opener: the PipeWire node and [`MutterSession::rate_mhz`].
type Reported = (u32, Option<u32>);

/// The first GNOME whose `RecordVirtual` takes `modes`. An older one ignores the key and
/// runs the monitor at whole hertz.
const MODES_SINCE: u32 = 47;

/// Whether this Mutter runs a virtual monitor at the rate `RecordVirtual` names. A shell
/// that does not state its version counts as one that cannot.
async fn pins_modes(conn: &zbus::Connection) -> bool {
    let shell = zbus::Proxy::new(
        conn,
        "org.gnome.Shell",
        "/org/gnome/Shell",
        "org.gnome.Shell",
    );
    let version: Option<String> = match shell.await {
        Ok(shell) => shell.get_property("ShellVersion").await.ok(),
        Err(_) => None,
    };
    version.as_deref().is_some_and(shell_pins_modes)
}

/// [`pins_modes`] for a `ShellVersion` string: `47.1`, `48.rc`, `3.38.4`.
fn shell_pins_modes(version: &str) -> bool {
    let major = version
        .split('.')
        .next()
        .and_then(|v| v.parse::<u32>().ok());
    major.is_some_and(|major| major >= MODES_SINCE)
}

/// Four-step handshake (module docs). `preferred_scale` is the client's
/// remembered desktop scale, passed as the virtual mode's
/// `preferred-scale` so Mutter creates the monitor already scaled
/// (Mutter ≥ 48; older ignores unknown keys). Covers `extend`, where we
/// never ApplyMonitorsConfig ourselves.
async fn connect(
    mode: Mode,
    hw_cursor: bool,
    preferred_scale: Option<f64>,
) -> Result<MutterSession> {
    let (conn, rd_session, sc_session) = open_rd_sc().await?;

    // Pin WxH@Hz via RecordVirtual "modes" (Mutter ≥ 47) when refresh
    // is not Mutter's PipeWire-derived 60 Hz default: above it, or not
    // whole. A remembered scale alone still rides that default.
    let mut rec: HashMap<&str, Value> = HashMap::new();
    rec.insert(
        "cursor-mode",
        Value::from(if hw_cursor {
            CURSOR_METADATA
        } else {
            CURSOR_EMBEDDED
        }),
    );
    // A rate with a fraction is pinned too: 59.94 Hz is not the 60 Hz default.
    let pin_rate = mode.refresh_hz > 60 || mode.millihz() % 1000 != 0;
    if pin_rate || preferred_scale.is_some() {
        let mut vmode: HashMap<&str, Value> = HashMap::new();
        vmode.insert("size", Value::from((mode.width, mode.height)));
        if pin_rate {
            vmode.insert(
                "refresh-rate",
                Value::from(f64::from(mode.millihz()) / 1000.0),
            );
        }
        if let Some(scale) = preferred_scale {
            vmode.insert("preferred-scale", Value::from(scale));
        }
        vmode.insert("is-preferred", Value::from(true));
        rec.insert("modes", Value::from(vec![vmode]));
    }
    let stream_path: OwnedObjectPath = sc_session
        .call("RecordVirtual", &(rec,))
        .await
        .context("Session.RecordVirtual")?;

    // An older Mutter ran the whole rate whatever fraction the key named.
    let rate_mhz = if pins_modes(&conn).await {
        mode.millihz()
    } else {
        mode.refresh_hz.saturating_mul(1000)
    };
    let mut session = start_and_await_node(conn, rd_session, sc_session, stream_path).await?;
    session.rate_mhz = Some(rate_mhz);
    Ok(session)
}

// Promote the RecordVirtual output via DisplayConfig.ApplyMonitorsConfig, APPLY_TEMPORARY: a
// config Mutter keeps until the set of monitors changes, then lays out again. Never re-assert
// the layout on teardown: that ApplyMonitorsConfig SIGSEGVs gnome-shell.

/// `GetCurrentState` reply shapes (Mutter DisplayConfig XML):
///   monitors:         `a((ssss)a(siiddada{sv})a{sv})`
///   logical_monitors: `a(iiduba(ssss)a{sv})`
type MonitorSpec = (String, String, String, String); // connector, vendor, product, serial
type DbusMode = (
    String,
    i32,
    i32,
    f64,
    f64,
    Vec<f64>,
    HashMap<String, OwnedValue>,
);
type MonitorInfo = (MonitorSpec, Vec<DbusMode>, HashMap<String, OwnedValue>);
type LogicalMonitor = (
    i32,
    i32,
    f64,
    u32,
    bool,
    Vec<MonitorSpec>,
    HashMap<String, OwnedValue>,
);
type CurrentState = (
    u32,
    Vec<MonitorInfo>,
    Vec<LogicalMonitor>,
    HashMap<String, OwnedValue>,
);

/// `ApplyMonitorsConfig` logical-monitor shape: `(iiduba(ssa{sv}))`, monitor = `(ssa{sv})`.
type ApplyMon = (String, String, HashMap<String, Value<'static>>); // connector, mode_id, props
type ApplyLogical = (i32, i32, f64, u32, bool, Vec<ApplyMon>);

/// DisplayConfig proxy on its own session-bus connection, independent of
/// the RemoteDesktop/ScreenCast connection so it can outlive them.
async fn display_config() -> Result<zbus::Proxy<'static>> {
    let conn = pf_portal::session_bus()
        .await
        .context("connect session D-Bus (DisplayConfig)")?;
    zbus::Proxy::new(
        &conn,
        BUS_DC,
        "/org/gnome/Mutter/DisplayConfig",
        "org.gnome.Mutter.DisplayConfig",
    )
    .await
    .context("DisplayConfig proxy")
}

async fn get_state(dc: &zbus::Proxy<'_>) -> Result<CurrentState> {
    dc.call("GetCurrentState", &())
        .await
        .context("DisplayConfig.GetCurrentState")
}

fn connectors(state: &CurrentState) -> HashSet<String> {
    state.1.iter().map(|m| m.0 .0.clone()).collect()
}

fn mode_flag(md: &DbusMode, key: &str) -> bool {
    matches!(md.6.get(key).map(|v| &**v), Some(&Value::Bool(true)))
}

fn current_mode_full(state: &CurrentState, connector: &str) -> Option<(String, i32, i32, f64)> {
    let mon = state.1.iter().find(|m| m.0 .0 == connector)?;
    let pick = mon
        .1
        .iter()
        .find(|md| mode_flag(md, "is-current"))
        .or_else(|| mon.1.iter().find(|md| mode_flag(md, "is-preferred")))
        .or_else(|| mon.1.first())?;
    Some((pick.0.clone(), pick.1, pick.2, pick.3))
}

/// [`current_mode_full`] without refresh (callers that place by width).
fn current_mode(state: &CurrentState, connector: &str) -> Option<(String, i32, i32)> {
    current_mode_full(state, connector).map(|(id, w, h, _)| (id, w, h))
}

/// Mode-pick for a kept physical (unit-tested). `pre_mode` is the
/// physical's pre-connect `(id, w, h, refresh)`; `None` if the connector
/// is new. `state_modes` is the post-virtual list.
///
/// Mutter re-derives layout when RecordVirtual appears and can drop a
/// high-refresh panel to its EDID-preferred 60 Hz, so post-virtual
/// `is-current` is already wrong. Prefer the pre mode (real refresh)
/// resolved to an id valid at apply time; fall back to post-virtual
/// current rather than inventing an id ApplyMonitorsConfig would reject.
///
/// Height is not decoration: a 90°/270° head is as wide on the desktop
/// as its mode is tall.
fn pick_keep_mode(
    pre_mode: Option<(String, i32, i32, f64)>,
    state_modes: &[(String, i32, i32, f64, bool, bool)],
) -> Option<(String, i32, i32)> {
    let state_current = || {
        state_modes
            .iter()
            .find(|m| m.4)
            .or_else(|| state_modes.iter().find(|m| m.5))
            .or_else(|| state_modes.first())
            .map(|m| (m.0.clone(), m.1, m.2))
    };
    let Some((pre_id, w, h, hz)) = pre_mode else {
        return state_current();
    };
    if state_modes.iter().any(|m| m.0 == pre_id) {
        return Some((pre_id, w, h));
    }
    // Same geometry + refresh under a new id (still the real refresh).
    if let Some(m) = state_modes
        .iter()
        .find(|m| m.1 == w && m.2 == h && (m.3 - hz).abs() < 0.5)
    {
        return Some((m.0.clone(), m.1, m.2));
    }
    state_current()
}

/// `(mode_id, width, height)` to re-apply on a kept physical: its
/// pre-connect mode, preserved across Mutter's layout re-derive.
fn physical_keep_mode(
    pre: &CurrentState,
    state: &CurrentState,
    conn: &str,
) -> Option<(String, i32, i32)> {
    let pre_mode = current_mode_full(pre, conn);
    let state_modes: Vec<(String, i32, i32, f64, bool, bool)> = state
        .1
        .iter()
        .find(|m| m.0 .0 == conn)
        .map(|mon| {
            mon.1
                .iter()
                .map(|md| {
                    (
                        md.0.clone(),
                        md.1,
                        md.2,
                        md.3,
                        mode_flag(md, "is-current"),
                        mode_flag(md, "is-preferred"),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    pick_keep_mode(pre_mode, &state_modes)
}

/// Wait for the virtual output to appear in DisplayConfig (size follows
/// PipeWire negotiation, shortly after the node id) and return its
/// connector (present now, absent in the pre-snapshot) plus that state.
async fn wait_virtual_connector(
    dc: &zbus::Proxy<'_>,
    pre: &CurrentState,
    mode: Mode,
) -> Result<(String, CurrentState)> {
    let pre_conns = connectors(pre);
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let state = get_state(dc).await?;
        // New connectors. TOPOLOGY_LOCK keeps a sibling out, but a
        // physical hotplug is not ours to serialise. Do not pick first:
        // that aims topology + scale at the operator's new panel.
        let chosen = {
            let fresh: Vec<&MonitorInfo> = state
                .1
                .iter()
                .filter(|m| !pre_conns.contains(&m.0 .0))
                .collect();
            let pick = pick_virtual(&fresh, mode);
            if fresh.len() > 1 {
                tracing::warn!(
                    candidates = ?fresh.iter().map(|m| m.0 .0.as_str()).collect::<Vec<_>>(),
                    chosen = pick.map(|m| m.0 .0.as_str()),
                    want = format!("{}x{}", mode.width, mode.height),
                    "mutter: more than one connector appeared while waiting for the virtual monitor \
                     (a physical hotplug?) — picking the one advertising the client's mode"
                );
            }
            pick.map(|m| m.0 .0.clone())
        };
        if let Some(vconn) = chosen {
            return Ok((vconn, state));
        }
        if Instant::now() >= deadline {
            bail!("the virtual monitor did not appear in DisplayConfig within 6s");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Which of the connectors that appeared since the pre-snapshot is ours.
///
/// Disambiguate on the client's exact WxH. Fallback "first new connector"
/// when size is omitted (older Mutter) or there is only one. Split out
/// so the choice is testable without a session bus.
fn pick_virtual<'a>(fresh: &[&'a MonitorInfo], mode: Mode) -> Option<&'a MonitorInfo> {
    fresh
        .iter()
        .find(|m| {
            m.1.iter()
                .any(|md| md.1 == mode.width as i32 && md.2 == mode.height as i32)
        })
        .or(fresh.first())
        .copied()
}

/// Make the virtual output primary — sole (`exclusive`: physicals
/// disabled) or with physicals kept as secondaries — so focus stays on
/// the streamed surface, at the scale [`apply_virtual`] picks.
async fn make_virtual_primary(
    dc: &zbus::Proxy<'_>,
    mode: Mode,
    pre: &CurrentState,
    state: &CurrentState,
    vconn: &str,
    exclusive: bool,
    remembered_scale: Option<f64>,
) -> Result<()> {
    // Exclusive: virtual alone. Primary: virtual at (0,0) plus physicals as secondaries.
    // Headless, the two are identical.
    let build = |vmode: &str, (w, _): (i32, i32), scale| {
        if exclusive {
            build_exclusive_config(state, vconn, vmode, w, scale)
        } else {
            build_primary_keeping_physicals(pre, state, vconn, vmode, w, scale)
        }
    };
    let what = "set virtual primary";
    apply_virtual(dc, mode, state, vconn, remembered_scale, what, build).await
}

/// Apply `build`'s config, given the new virtual monitor `vconn`'s mode id, its size and its
/// scale. The scale is the one Mutter lists for that mode nearest `remembered_scale`, else
/// nearest the one Mutter derived from RecordVirtual's preferred scale: ApplyMonitorsConfig
/// refuses a scale the mode does not list, and Mutter derives the preferred one unchecked.
/// A mode that lists none takes [`snap_integral_scale`]. A scale Mutter still refuses is
/// retried at the derived one.
async fn apply_virtual(
    dc: &zbus::Proxy<'_>,
    mode: Mode,
    state: &CurrentState,
    vconn: &str,
    remembered_scale: Option<f64>,
    what: &str,
    build: impl Fn(&str, (i32, i32), f64) -> Vec<ApplyLogical>,
) -> Result<()> {
    let Some((vmode, w, h)) = virtual_mode(state, vconn, mode) else {
        bail!("virtual monitor {vconn} has no usable mode yet");
    };
    let derived = logical_scale(state, vconn)
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(1.0);
    let want = remembered_scale.unwrap_or(derived);
    let listed = (state.1.iter().find(|m| m.0 .0 == vconn))
        .and_then(|m| m.1.iter().find(|md| md.0 == vmode))
        .and_then(|md| nearest_scale(&md.5, want));
    let mut scale = listed.unwrap_or_else(|| snap_integral_scale(want, mode.width, mode.height));
    if (scale - want).abs() > 1e-3 {
        tracing::info!(asked = want, scale, "mutter: nearest scale the mode takes");
    }
    loop {
        let config = build(&vmode, (w, h), scale);
        let res: zbus::Result<()> = dc
            .call(
                "ApplyMonitorsConfig",
                &(
                    state.0,
                    APPLY_TEMPORARY,
                    config,
                    HashMap::<String, Value<'static>>::new(),
                ),
            )
            .await;
        match res {
            Ok(()) => return Ok(()),
            Err(e) if (scale - derived).abs() > 1e-3 => {
                tracing::warn!(
                    scale,
                    derived,
                    error = %format!("{e:#}"),
                    "mutter: ApplyMonitorsConfig at the remembered scale failed — retrying at the derived scale"
                );
                scale = derived;
            }
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("DisplayConfig.ApplyMonitorsConfig ({what})"))
            }
        }
    }
}

/// The mode id and size to give the new virtual monitor `vconn`: the one of `mode`'s size,
/// else its current one.
fn virtual_mode(state: &CurrentState, vconn: &str, mode: Mode) -> Option<(String, i32, i32)> {
    let (w, h) = (mode.width as i32, mode.height as i32);
    let listed = state.1.iter().find(|m| m.0 .0 == vconn).and_then(|m| {
        m.1.iter()
            .find(|md| md.1 == w && md.2 == h)
            .map(|md| (md.0.clone(), w, h))
    });
    listed.or_else(|| current_mode(state, vconn))
}

/// A monitor's size in layout units: its mode `(w, h)` turned by `transform`, over `scale`
/// unless the layout counts physical pixels (`layout-mode` 2). Mutter rounds the quotient.
fn layout_size(state: &CurrentState, (w, h): (i32, i32), scale: f64, transform: u32) -> (i32, i32) {
    let physical = matches!(
        state.3.get("layout-mode").map(|v| &**v),
        Some(&Value::U32(2))
    );
    let (w, h) = if transform % 2 == 1 { (h, w) } else { (w, h) };
    let side = |px: i32| {
        if physical || !(scale.is_finite() && scale > 0.0) {
            px.max(0)
        } else {
            ((f64::from(px) / scale).round() as i32).max(0)
        }
    };
    (side(w), side(h))
}

/// Shift `logicals` so the leftmost and the topmost sit at 0: Mutter refuses a layout offset
/// from the origin.
fn to_origin(logicals: &mut [ApplyLogical]) {
    let dx = logicals.iter().map(|l| l.0).min().unwrap_or(0);
    let dy = logicals.iter().map(|l| l.1).min().unwrap_or(0);
    for l in logicals {
        (l.0, l.1) = (l.0.saturating_sub(dx), l.1.saturating_sub(dy));
    }
}

/// A further screen's config: every logical monitor `pre` showed, as it showed it (a monitor it
/// had off stays off), and the new virtual monitor `vconn` right of the rightmost one, level
/// with it. A live virtual monitor no logical monitor holds joins the row too: a config that
/// leaves one unassigned SIGSEGVs Mutter 50 (GNOME/mutter#5007).
fn beside_config(
    pre: &CurrentState,
    state: &CurrentState,
    vconn: &str,
    vmode: &str,
    vsize: (i32, i32),
    scale: f64,
) -> Vec<ApplyLogical> {
    let live = |c: &str| c != vconn && state.1.iter().any(|m| m.0 .0 == c);
    let mut logicals: Vec<ApplyLogical> = Vec::new();
    // The rightmost edge so far, and the top of the monitor that ends there.
    let mut end: Option<(i32, i32)> = None;
    let mut reach = |x: i32, y: i32, w: i32| {
        if end.is_none_or(|(e, _)| x + w > e) {
            end = Some((x + w, y));
        }
    };
    for l in &pre.2 {
        let mut size = None;
        let monitors: Vec<ApplyMon> = (l.5.iter().filter(|spec| live(&spec.0)))
            .filter_map(|spec| {
                let c = spec.0.as_str();
                let (mode, w, h) = if is_virtual_connector(c) {
                    current_mode(state, c)?
                } else {
                    physical_keep_mode(pre, state, c)?
                };
                size.get_or_insert((w, h));
                let props = kept_monitor_props(pre, c).or_else(|| kept_monitor_props(state, c));
                Some((c.to_string(), mode, props.unwrap_or_default()))
            })
            .collect();
        let Some(size) = size else {
            continue;
        };
        reach(l.0, l.1, layout_size(state, size, l.2, l.3).0);
        logicals.push((l.0, l.1, l.2, l.3, l.4, monitors));
    }
    let held =
        |logicals: &[ApplyLogical], c: &str| logicals.iter().any(|l| l.5.iter().any(|m| m.0 == c));
    let mut joining = vec![(vconn.to_string(), vmode.to_string(), vsize, scale)];
    for m in &state.1 {
        let c = &m.0 .0;
        if is_virtual_connector(c) && live(c) && !held(&logicals, c) {
            if let Some((mode, w, h)) = current_mode(state, c) {
                joining.push((
                    c.clone(),
                    mode,
                    (w, h),
                    logical_scale(state, c).unwrap_or(1.0),
                ));
            }
        }
    }
    for (conn, mode, size, scale) in joining {
        let (x, y) = end.unwrap_or((0, 0));
        let w = layout_size(state, size, scale, 0).0;
        end = Some((x + w, y));
        logicals.push((x, y, scale, 0, false, vec![(conn, mode, HashMap::new())]));
    }
    if !logicals.iter().any(|l| l.4) {
        logicals[0].4 = true;
    }
    to_origin(&mut logicals);
    logicals
}

/// Every logical monitor `state` shows, at its place but those holding a monitor `moves`
/// names, at theirs, then shifted so the top-left is the origin. Each monitor keeps its mode
/// and properties.
fn moved_config(state: &CurrentState, moves: &[(String, i32, i32)]) -> Vec<ApplyLogical> {
    let mut logicals: Vec<ApplyLogical> = (state.2.iter())
        .map(|l| {
            let named = |n: &String| l.5.iter().any(|spec| spec.0 == *n);
            let to = moves
                .iter()
                .find(|(n, ..)| named(n))
                .map(|&(_, x, y)| (x, y));
            let (x, y) = to.unwrap_or((l.0, l.1));
            let monitors = (l.5.iter())
                .filter_map(|spec| {
                    let (mode, ..) = current_mode(state, &spec.0)?;
                    let props = kept_monitor_props(state, &spec.0).unwrap_or_default();
                    Some((spec.0.clone(), mode, props))
                })
                .collect();
            (x, y, l.2, l.3, l.4, monitors)
        })
        .collect();
    logicals.retain(|l| !l.5.is_empty());
    to_origin(&mut logicals);
    logicals
}

/// Run `work` to completion on a runtime of its own thread: a caller inside the host's async
/// runtime (the console's settings save re-aims the input anchor) cannot `block_on` there.
fn on_own_runtime<T: Send>(work: impl std::future::Future<Output = Result<T>> + Send) -> Result<T> {
    std::thread::scope(|s| {
        s.spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .context("build tokio runtime (DisplayConfig)")?
                .block_on(work)
        })
        .join()
        .unwrap_or_else(|_| Err(anyhow!("DisplayConfig thread panicked")))
    })
}

/// The scale of `listed` nearest `want`, the smaller of two equally near: more room on the
/// desktop. `listed` is a mode's supported scales as Mutter reports them, ascending.
fn nearest_scale(listed: &[f64], want: f64) -> Option<f64> {
    (listed.iter().copied())
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .min_by(|a, b| (a - want).abs().total_cmp(&(b - want).abs()))
}

/// The scale nearest `want` that gives the mode an integral logical size, for a mode whose
/// scales Mutter does not list. Searches nearby logical widths that keep the aspect; `want`
/// itself when none is near.
pub(crate) fn snap_integral_scale(want: f64, width: u32, height: u32) -> f64 {
    if !want.is_finite() || want <= 0.0 {
        return 1.0;
    }
    let (w, h) = (width as i64, height as i64);
    let target = (w as f64 / want).round() as i64;
    (target - 8..=target + 8)
        .filter(|lw| *lw >= 1 && (h * lw) % w == 0)
        .map(|lw| w as f64 / lw as f64)
        .min_by(|a, b| (a - want).abs().total_cmp(&(b - want).abs()))
        .unwrap_or(want)
}

/// `(scale, transform)` of the logical monitor carrying `connector`.
/// `None` means no logical monitor carries it — Mutter's report of a
/// head the operator has disabled; [`keep_head_layout`] leaves it off.
fn logical_placement(state: &CurrentState, connector: &str) -> Option<(f64, u32)> {
    state
        .2
        .iter()
        .find(|l| l.5.iter().any(|spec| spec.0 == connector))
        .map(|l| (l.2, l.3))
}

fn logical_scale(state: &CurrentState, connector: &str) -> Option<f64> {
    logical_placement(state, connector).map(|(scale, _)| scale)
}

/// Whether a kept physical is re-applied, and at what `(scale, transform)`.
/// Pure and unit-tested: getting it wrong is invisible on a headless box.
///
/// Carry pre-connect scale/transform when the head was on. Omit it when
/// the connector existed pre-connect with no logical monitor (disabled
/// on purpose). A connector not in the snapshot (hotplug during connect)
/// stays on at whatever Mutter just derived.
fn keep_head_layout(
    existed_pre: bool,
    pre_logical: Option<(f64, u32)>,
    state_logical: Option<(f64, u32)>,
) -> Option<(f64, u32)> {
    // A non-finite or non-positive scale fails the whole ApplyMonitorsConfig.
    let sane = |(scale, transform): (f64, u32)| {
        (
            if scale.is_finite() && scale > 0.0 {
                scale
            } else {
                1.0
            },
            transform,
        )
    };
    match (pre_logical, existed_pre) {
        (Some(l), _) => Some(sane(l)),
        (None, true) => None,
        (None, false) => Some(sane(state_logical.unwrap_or((1.0, 0)))),
    }
}

/// Every head Mutter reports, for [`crate::monitors::list`].
///
/// A pure GetCurrentState on a short-lived connection — no session, no
/// ApplyMonitorsConfig, so it never contends [`TOPOLOGY_LOCK`]. Geometry
/// is logical-monitor space (`state.2`); a monitor absent from every
/// logical monitor is disabled and reported at the origin, not dropped.
pub(crate) fn list_monitors() -> Result<Vec<crate::monitors::PhysicalMonitor>> {
    let state = current_state()?;
    let mut out: Vec<_> = state
        .1
        .iter()
        .map(|(spec, _modes, _props)| {
            let (connector, vendor, product, _serial) = spec;
            let logical = state
                .2
                .iter()
                .find(|l| l.5.iter().any(|s| &s.0 == connector));
            let (w, h, refresh) = current_mode_full(&state, connector)
                .map(|(_id, w, h, hz)| (w.max(0) as u32, h.max(0) as u32, (hz * 1000.0) as u32))
                .unwrap_or((0, 0, 0));
            let px = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
            let extent = logical.map(|l| layout_size(&state, (px(w), px(h)), l.2, l.3));
            crate::monitors::PhysicalMonitor {
                connector: connector.clone(),
                description: crate::monitors::describe(vendor, product, connector),
                width: w,
                height: h,
                refresh_mhz: refresh,
                x: logical.map(|l| l.0).unwrap_or(0),
                y: logical.map(|l| l.1).unwrap_or(0),
                scale: logical.map(|l| l.2).filter(|s| *s > 0.0).unwrap_or(1.0),
                primary: logical.map(|l| l.4).unwrap_or(false),
                enabled: logical.is_some(),
                extent,
                // Our RecordVirtual outputs are `Meta-N`; the console draws each once.
                managed: is_virtual_connector(connector),
            }
        })
        .collect();
    out.sort_by_key(|m| (m.x, m.y, m.connector.clone()));
    Ok(out)
}

/// GetCurrentState on a short-lived connection, on [`on_own_runtime`].
fn current_state() -> Result<CurrentState> {
    on_own_runtime(async {
        let dc = display_config().await?;
        get_state(&dc).await
    })
}

fn streamed() -> std::sync::MutexGuard<'static, Option<String>> {
    STREAMED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Maps the tablet `vendor:product` onto the monitor `head` names, else onto [`STREAMED`],
/// waiting as long as a session waits for its connector. Writes GNOME's tablet `output` key:
/// Mutter follows it live, for a device added later too, and keeps it in dconf.
pub(crate) fn map_tablet(vendor: u16, product: u16, head: Option<&str>) -> Result<Option<String>> {
    let connector = match head {
        Some(head) => head.to_owned(),
        None => {
            let deadline = Instant::now() + Duration::from_secs(6);
            loop {
                if let Some(c) = streamed().clone() {
                    break c;
                }
                if Instant::now() >= deadline {
                    bail!("no streamed monitor was identified within 6s");
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    };
    let state = current_state()?;
    let spec = state
        .1
        .iter()
        .map(|m| &m.0)
        .find(|spec| spec.0 == connector)
        .with_context(|| format!("Mutter lists no monitor {connector}"))?;
    let schema = tablet_settings(vendor, product);
    let value = output_value(spec);
    let out = crate::proc::output_within(
        std::process::Command::new("gsettings").args(["set", &schema, "output", &value]),
        Duration::from_secs(5),
    )
    .context("run gsettings")?;
    if !out.status.success() {
        bail!(
            "gsettings set {schema} output {value}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(Some(connector))
}

/// GNOME's settings for the tablet `vendor:product`: the relocatable schema at its path.
fn tablet_settings(vendor: u16, product: u16) -> String {
    format!(
        "org.gnome.desktop.peripherals.tablet:/org/gnome/desktop/peripherals/tablets/\
         {vendor:04x}:{product:04x}/"
    )
}

/// The `output` key's GVariant text: `[vendor, product, serial, connector]`. Mutter matches
/// the first three; the connector tells identical monitors apart.
fn output_value(spec: &MonitorSpec) -> String {
    let (connector, vendor, product, serial) = spec;
    let quote = |s: &str| format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"));
    format!(
        "[{}, {}, {}, {}]",
        quote(vendor),
        quote(product),
        quote(serial),
        quote(connector)
    )
}

/// The scale the keepalive counts as already persisted: what Mutter shows once setup has
/// settled, else the one requested. A Mutter that ignored the request shows 1.0, which is not
/// a change anyone made and must not replace the saved scale.
fn scale_baseline(observed: Option<f64>, requested: Option<f64>) -> f64 {
    observed
        .filter(|s| s.is_finite() && *s > 0.0)
        .or(requested)
        .unwrap_or(1.0)
}

/// Note a mid-stream scale change (GNOME Settings) for `screen`, made at `mode`, so the next
/// connect reapplies it. Read failures are skipped.
async fn persist_scale_change(
    dc: &zbus::Proxy<'_>,
    vconn: &str,
    screen: &crate::Screen,
    mode: Mode,
    known: &mut f64,
) {
    let Ok(state) = get_state(dc).await else {
        return;
    };
    let Some(cur) = logical_scale(&state, vconn) else {
        return;
    };
    if (cur - *known).abs() > 1e-3 {
        let made = (mode.width, mode.height);
        screen.note(&crate::screen::Live::new(made, Some(cur)));
        *known = cur;
        tracing::info!(
            scale = cur,
            "mutter: persisted the client's display scale for the next connect"
        );
    }
}

/// Exclusive: the virtual output as the sole primary. Physicals omitted
/// so Mutter disables them. A kept physical as secondary lets relative
/// pointer motion wander onto it (cursor vanishes on the client).
///
/// Every other virtual monitor stays listed, to the right. A resize
/// creates the next monitor while the old one still streams, and a
/// config that leaves a live virtual monitor unassigned SIGSEGVs Mutter
/// 50 (`meta_virtual_monitor_get_crtc_mode`, GNOME/mutter#5007).
fn build_exclusive_config(
    state: &CurrentState,
    vconn: &str,
    vmode: &str,
    virt_width: i32,
    scale: f64,
) -> Vec<ApplyLogical> {
    let mut logicals: Vec<ApplyLogical> = vec![(
        0,
        0,
        scale,
        0,
        true,
        vec![(vconn.to_string(), vmode.to_string(), HashMap::new())],
    )];
    let physical_layout = matches!(
        state.3.get("layout-mode").map(|v| &**v),
        Some(&Value::U32(2))
    );
    let footprint = |w: i32, s: f64| {
        if physical_layout {
            w.max(0)
        } else {
            ((w as f64 / s).round() as i32).max(0)
        }
    };
    let mut x = footprint(virt_width, scale);
    for mon in &state.1 {
        let conn = &mon.0 .0;
        if conn == vconn || !is_virtual_connector(conn) {
            continue;
        }
        let Some((mode_id, w, _)) = current_mode(state, conn) else {
            continue;
        };
        let s = logical_scale(state, conn)
            .filter(|s| s.is_finite() && *s > 0.0)
            .unwrap_or(1.0);
        logicals.push((
            x,
            0,
            s,
            0,
            false,
            vec![(conn.clone(), mode_id, HashMap::new())],
        ));
        x += footprint(w, s);
    }
    logicals
}

/// Mutter names `RecordVirtual` connectors `Meta-N`; a physical head
/// carries its DRM connector name.
fn is_virtual_connector(conn: &str) -> bool {
    conn.starts_with("Meta-")
}

/// The `ApplyMonitorsConfig` monitor properties that keep `conn` as `state` reports it. A key
/// left out resets the head (SDR colour, underscan off). `GetCurrentState` says
/// `is-underscanning` where the apply takes `underscanning`. `None` when `state` lacks the head.
fn kept_monitor_props(state: &CurrentState, conn: &str) -> Option<HashMap<String, Value<'static>>> {
    let props = &state.1.iter().find(|m| m.0 .0 == conn)?.2;
    let mut out = HashMap::new();
    for (read, write) in [
        ("is-underscanning", "underscanning"),
        ("color-mode", "color-mode"),
        ("rgb-range", "rgb-range"),
    ] {
        let value = match props.get(read).map(|v| &**v) {
            Some(Value::Bool(b)) => Value::Bool(*b),
            Some(Value::U32(n)) => Value::U32(*n),
            _ => continue,
        };
        out.insert(write.to_string(), value);
    }
    Some(out)
}

/// Primary: virtual at `(0, 0)`, every physical the operator had enabled
/// kept as a secondary (left-to-right, each at its pre-connect mode,
/// scale, transform and monitor properties). Headless this equals
/// [`build_exclusive_config`].
///
/// Read kept-head facts from `pre`. The post-virtual `state` is already
/// contaminated: Mutter re-derives layout and can drop a 120 Hz panel
/// to 60 Hz ([`physical_keep_mode`]) or split a mirrored pair. Heads that
/// shared a logical monitor in `pre` go back as one, at one place.
fn build_primary_keeping_physicals(
    pre: &CurrentState,
    state: &CurrentState,
    vconn: &str,
    vmode: &str,
    virt_width: i32,
    scale: f64,
) -> Vec<ApplyLogical> {
    let mut logicals: Vec<ApplyLogical> = vec![(
        0,
        0,
        scale,
        0,
        true,
        vec![(vconn.to_string(), vmode.to_string(), HashMap::new())],
    )];
    // Physicals to the right of the virtual, at pre-connect mode.
    // Offsets are logical pixels on Wayland (virtual footprint is
    // width/scale), physical pixels only under layout-mode 2.
    let physical_layout = matches!(
        state.3.get("layout-mode").map(|v| &**v),
        Some(&Value::U32(2))
    );
    let virt_logical_width = if physical_layout {
        virt_width
    } else {
        ((virt_width as f64 / scale).round() as i32).max(1)
    };
    let mut x = virt_logical_width.max(0);
    let mut placed: HashSet<&str> = HashSet::new();
    for mon in &state.1 {
        let conn = mon.0 .0.as_str();
        if conn == vconn || placed.contains(conn) {
            continue;
        }
        let existed_pre = pre.1.iter().any(|m| m.0 .0 == conn);
        let Some((head_scale, transform)) = keep_head_layout(
            existed_pre,
            logical_placement(pre, conn),
            logical_placement(state, conn),
        ) else {
            // Omitted ⇒ Mutter leaves it disabled. Listing it would
            // switch their dark head on for the session.
            tracing::debug!(
                connector = %conn,
                "mutter: this head was disabled before the session — leaving it disabled"
            );
            continue;
        };
        // Every head that shared this one's logical monitor before the session and is still
        // connected; a head new since then stands alone.
        let group: Vec<&str> = pre
            .2
            .iter()
            .find(|l| l.5.iter().any(|spec| spec.0 == conn))
            .map(|l| {
                l.5.iter()
                    .map(|spec| spec.0.as_str())
                    .filter(|c| state.1.iter().any(|m| m.0 .0 == *c))
                    .collect()
            })
            .unwrap_or_else(|| vec![conn]);
        placed.extend(group.iter().copied());
        let mut size = None;
        let mut monitors: Vec<ApplyMon> = Vec::new();
        for c in group {
            let Some((mode_id, w, h)) = physical_keep_mode(pre, state, c) else {
                continue;
            };
            size.get_or_insert((w, h));
            let props = kept_monitor_props(pre, c).or_else(|| kept_monitor_props(state, c));
            monitors.push((c.to_string(), mode_id, props.unwrap_or_default()));
        }
        let Some((w, h)) = size else {
            continue;
        };
        logicals.push((x, 0, head_scale, transform, false, monitors));
        // Advance by this head's logical footprint, same space as
        // the virtual. A 90°/270° head (transform 1/3/5/7) is as
        // wide as its mode is tall. Mirrored heads share one size.
        let rotated = matches!(transform, 1 | 3 | 5 | 7);
        let footprint = if rotated { h } else { w };
        x += if physical_layout {
            footprint.max(0)
        } else {
            ((footprint as f64 / head_scale).round() as i32).max(0)
        };
    }
    logicals
}

#[cfg(test)]
mod tests {
    /// The console's settings save calls this from an async handler. A `block_on` on that
    /// thread is a panic, not an error, and the anchor is never re-aimed.
    #[test]
    fn listing_monitors_inside_a_runtime_fails_cleanly() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            // No shell on this box: the answer is an error, never a panic.
            let _ = super::list_monitors();
        });
    }

    use super::{
        keep_head_layout, nearest_scale, output_value, pick_keep_mode, pick_virtual,
        scale_baseline, shell_pins_modes, snap_integral_scale, tablet_settings, HashMap,
        LogicalMonitor, Mode, MonitorInfo, OwnedValue, Value,
    };

    // (id, w, h, refresh, is_current, is_preferred)
    fn m(
        id: &str,
        w: i32,
        h: i32,
        hz: f64,
        cur: bool,
        pref: bool,
    ) -> (String, i32, i32, f64, bool, bool) {
        (id.to_string(), w, h, hz, cur, pref)
    }

    #[test]
    fn a_tablet_maps_through_its_gnome_settings() {
        assert_eq!(
            tablet_settings(0x1209, 0x5046),
            "org.gnome.desktop.peripherals.tablet:/org/gnome/desktop/peripherals/tablets/1209:5046/"
        );
        assert!(tablet_settings(0x0abc, 0x5046).ends_with("/0abc:5046/"));
        let spec = (
            "Meta-0".to_string(),
            "O'B".to_string(),
            "P\\Q".to_string(),
            "0x01".to_string(),
        );
        assert_eq!(output_value(&spec), r"['O\'B', 'P\\Q', '0x01', 'Meta-0']");
    }

    #[test]
    fn only_gnome_47_on_pins_a_virtual_monitors_rate() {
        for (version, pins) in [
            ("47.0", true),
            ("48.rc", true),
            ("51", true),
            ("46.3.1", false),
            ("3.38.4", false),
            ("", false),
        ] {
            assert_eq!(shell_pins_modes(version), pins, "{version:?}");
        }
    }

    #[test]
    fn keep_mode_prefers_pre_refresh_over_downgraded_state() {
        // Pre 2560x1440@120; post-virtual current is 60 Hz. Re-apply 120.
        let pre = Some(("M120".to_string(), 2560, 1440, 120.0));
        let state = vec![
            m("M120", 2560, 1440, 120.0, false, false),
            m("M60", 2560, 1440, 60.0, true, true),
        ];
        assert_eq!(
            pick_keep_mode(pre, &state),
            Some(("M120".to_string(), 2560, 1440))
        );
    }

    #[test]
    fn keep_mode_rekeyed_id_matches_by_geometry_and_refresh() {
        // Pre id gone (re-keyed list); match 120 Hz by geometry + refresh.
        let pre = Some(("old-120".to_string(), 2560, 1440, 120.0));
        let state = vec![
            m("new-120", 2560, 1440, 119.998, false, false),
            m("new-60", 2560, 1440, 60.0, true, true),
        ];
        assert_eq!(
            pick_keep_mode(pre, &state),
            Some(("new-120".to_string(), 2560, 1440))
        );
    }

    #[test]
    fn keep_mode_falls_back_to_state_current_when_pre_mode_gone() {
        // Pre mode gone; never invent an id — use post-virtual current.
        let pre = Some(("gone-165".to_string(), 3440, 1440, 165.0));
        let state = vec![
            m("s-100", 3440, 1440, 100.0, true, false),
            m("s-60", 3440, 1440, 60.0, false, true),
        ];
        assert_eq!(
            pick_keep_mode(pre, &state),
            Some(("s-100".to_string(), 3440, 1440))
        );
    }

    /// Mutter 51's lists: 1.5 divides neither 2560 nor 1440, 2.75 no side of 2622x1206.
    #[test]
    fn the_scale_applied_is_one_the_mode_lists() {
        let qhd = [1.0, 1.25, 4.0 / 3.0, 5.0 / 3.0, 2.0, 2.5];
        assert_eq!(nearest_scale(&qhd, 1.5), Some(4.0 / 3.0));
        assert_eq!(nearest_scale(&qhd, 1.25), Some(1.25));
        assert_eq!(nearest_scale(&[1.0, 1.5, 2.0], 2.75), Some(2.0));
        assert_eq!(nearest_scale(&[], 1.5), None);
        assert_eq!(nearest_scale(&[f64::NAN, 0.0], 1.5), None);
    }

    #[test]
    fn snap_integral_scale_keeps_valid_scales_and_snaps_odd_ones() {
        // 1920/1.5 = 1280, 1080/1.5 = 720.
        assert_eq!(snap_integral_scale(1.5, 1920, 1080), 1.5);
        // GNOME 1.6666… on 3840x2400 (logical 2304x1440).
        let s = snap_integral_scale(1.666_666_6, 3840, 2400);
        assert!((s - 3840.0 / 2304.0).abs() < 1e-9, "got {s}");
        // 16:9 logical widths are multiples of 16 → 1.3 snaps to 1920/1472.
        let s = snap_integral_scale(1.3, 1920, 1080);
        assert!((s - 1920.0 / 1472.0).abs() < 1e-9, "got {s}");
        // Junk input degrades to 1.0.
        assert_eq!(snap_integral_scale(f64::NAN, 1920, 1080), 1.0);
        assert_eq!(snap_integral_scale(-2.0, 1920, 1080), 1.0);
    }

    #[test]
    fn keep_mode_no_pre_uses_state_current_then_preferred() {
        // Connector new since the snapshot: is-current, else is-preferred.
        let state = vec![
            m("A", 1920, 1080, 60.0, true, false),
            m("B", 1920, 1080, 144.0, false, true),
        ];
        assert_eq!(
            pick_keep_mode(None, &state),
            Some(("A".to_string(), 1920, 1080))
        );

        let no_current = vec![
            m("A", 1920, 1080, 60.0, false, false),
            m("B", 1920, 1080, 144.0, false, true),
        ];
        assert_eq!(
            pick_keep_mode(None, &no_current),
            Some(("B".to_string(), 1920, 1080))
        );
    }

    /// A kept physical comes back as the operator had it: pre-connect
    /// scale/transform, stay off if it was off, stay on if hotplugged.
    #[test]
    fn a_kept_head_carries_its_pre_connect_scale_and_transform() {
        // Rotated + 2×, as before the virtual appeared.
        assert_eq!(
            keep_head_layout(true, Some((2.0, 1)), Some((1.0, 0))),
            Some((2.0, 1))
        );
        // Disabled on purpose — stays off.
        assert_eq!(keep_head_layout(true, None, Some((1.0, 0))), None);
        // Hotplugged during connect: keep on at Mutter's derived layout.
        assert_eq!(
            keep_head_layout(false, None, Some((1.5, 2))),
            Some((1.5, 2))
        );
        assert_eq!(keep_head_layout(false, None, None), Some((1.0, 0)));
        // Junk scale would fail the whole ApplyMonitorsConfig.
        assert_eq!(keep_head_layout(true, Some((0.0, 3)), None), Some((1.0, 3)));
        assert_eq!(
            keep_head_layout(true, Some((f64::NAN, 0)), None),
            Some((1.0, 0))
        );
    }

    fn mon(connector: &str, modes: &[(i32, i32)]) -> MonitorInfo {
        (
            (
                connector.to_string(),
                "vendor".into(),
                "product".into(),
                "serial".into(),
            ),
            modes
                .iter()
                .map(|&(w, h)| {
                    (
                        format!("{w}x{h}"),
                        w,
                        h,
                        60.0,
                        1.0,
                        vec![1.0],
                        HashMap::new(),
                    )
                })
                .collect(),
            HashMap::new(),
        )
    }

    const M: Mode = Mode {
        width: 1920,
        height: 1080,
        refresh_hz: 60,
        refresh_mhz: 0,
    };

    /// A resize promotes the new virtual monitor while the old one still
    /// streams: it stays listed (secondary, to the right), physicals do not.
    #[test]
    fn an_exclusive_config_keeps_a_sibling_virtual_monitor_assigned() {
        let state = (
            1u32,
            vec![
                mon("Meta-0", &[(5120, 1440)]),
                mon("Meta-1", &[(1246, 1124)]),
                mon("eDP-1", &[(1920, 1080)]),
            ],
            vec![],
            HashMap::new(),
        );
        let cfg = super::build_exclusive_config(&state, "Meta-1", "1246x1124", 1246, 1.0);
        assert_eq!(cfg.len(), 2, "{cfg:?}");
        assert!(cfg[0].4 && cfg[0].0 == 0 && cfg[0].5[0].0 == "Meta-1");
        assert!(!cfg[1].4 && cfg[1].0 == 1246 && cfg[1].5[0].0 == "Meta-0");
        assert_eq!(cfg[1].5[0].1, "5120x1440");
        assert!(cfg.iter().all(|l| l.5.iter().all(|m| m.0 != "eDP-1")));
    }

    /// A further screen keeps every monitor the layout before it showed (one that was off stays
    /// off) and joins right of the rightmost, with any live virtual monitor nothing held.
    #[test]
    fn a_further_screen_joins_the_row_and_keeps_the_rest() {
        let pre = (
            1u32,
            vec![
                mon("Meta-0", &[(2560, 1440)]),
                mon("eDP-1", &[(1920, 1080)]),
            ],
            vec![logical(0, &["Meta-0"])],
            HashMap::new(),
        );
        // Mutter's own layout after RecordVirtual lit eDP-1.
        let state = (
            2u32,
            vec![
                mon("Meta-0", &[(2560, 1440)]),
                mon("eDP-1", &[(1920, 1080)]),
                mon("Meta-1", &[(3024, 1964)]),
                mon("Meta-2", &[(1280, 720)]),
            ],
            vec![logical(0, &["eDP-1"]), logical(1920, &["Meta-0"])],
            HashMap::new(),
        );
        let cfg = super::beside_config(&pre, &state, "Meta-1", "3024x1964", (3024, 1964), 2.0);
        let at: Vec<(i32, i32, bool, &str)> = (cfg.iter())
            .map(|l| (l.0, l.1, l.4, l.5[0].0.as_str()))
            .collect();
        assert_eq!(
            at,
            [
                (0, 0, true, "Meta-0"),
                (2560, 0, false, "Meta-1"),
                (4072, 0, false, "Meta-2")
            ]
        );
    }

    /// A move keeps every other monitor where it is, and the layout starts at the origin.
    #[test]
    fn a_move_keeps_the_rest_and_starts_at_the_origin() {
        let state = (
            1u32,
            vec![
                mon("Meta-0", &[(2560, 1440)]),
                mon("Meta-1", &[(1920, 1080)]),
            ],
            vec![logical(0, &["Meta-0"]), logical(2560, &["Meta-1"])],
            HashMap::new(),
        );
        let at = |moves: &[(String, i32, i32)]| -> Vec<(i32, i32)> {
            let cfg = super::moved_config(&state, moves);
            cfg.iter().map(|l| (l.0, l.1)).collect()
        };
        assert_eq!(at(&[("Meta-1".into(), 0, 1440)]), [(0, 0), (0, 1440)]);
        assert_eq!(at(&[("Meta-1".into(), -1920, 0)]), [(1920, 0), (0, 0)]);
    }

    /// Layout units: the mode over the scale, turned with the monitor, or pixels when the
    /// layout counts physical pixels.
    #[test]
    fn a_layout_size_follows_scale_rotation_and_layout_mode() {
        let mut state = (1u32, vec![], vec![], HashMap::new());
        assert_eq!(
            super::layout_size(&state, (3024, 1964), 2.0, 0),
            (1512, 982)
        );
        assert_eq!(
            super::layout_size(&state, (2560, 1440), 1.0, 1),
            (1440, 2560)
        );
        state.3.insert("layout-mode".into(), OwnedValue::from(2u32));
        assert_eq!(
            super::layout_size(&state, (3024, 1964), 2.0, 0),
            (3024, 1964)
        );
    }

    /// A 1920x1080 head reporting these monitor properties.
    fn head(connector: &str, props: &[(&str, OwnedValue)]) -> MonitorInfo {
        let mut m = mon(connector, &[(1920, 1080)]);
        m.2 = props
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        m
    }

    /// A logical monitor at `x` carrying `connectors`, at 1× and unrotated.
    fn logical(x: i32, connectors: &[&str]) -> LogicalMonitor {
        let specs = connectors
            .iter()
            .map(|c| {
                (
                    c.to_string(),
                    "vendor".into(),
                    "product".into(),
                    "serial".into(),
                )
            })
            .collect();
        (x, 0, 1.0, 0, x == 0, specs, HashMap::new())
    }

    /// Mirrored heads are one logical monitor and go back as one, beside the rest.
    #[test]
    fn a_mirrored_pair_is_kept_as_one_logical_monitor() {
        let pre = (
            1u32,
            vec![head("eDP-1", &[]), head("HDMI-1", &[]), head("DP-1", &[])],
            vec![logical(0, &["eDP-1", "HDMI-1"]), logical(1920, &["DP-1"])],
            HashMap::new(),
        );
        // Mutter's re-derive after RecordVirtual splits the pair.
        let state = (
            2u32,
            vec![
                head("Meta-0", &[]),
                head("eDP-1", &[]),
                head("HDMI-1", &[]),
                head("DP-1", &[]),
            ],
            vec![
                logical(0, &["eDP-1"]),
                logical(1920, &["HDMI-1"]),
                logical(3840, &["DP-1"]),
                logical(5760, &["Meta-0"]),
            ],
            HashMap::new(),
        );
        let cfg =
            super::build_primary_keeping_physicals(&pre, &state, "Meta-0", "1920x1080", 1920, 1.0);
        let heads = |l: &super::ApplyLogical| l.5.iter().map(|m| m.0.clone()).collect::<Vec<_>>();
        assert_eq!(cfg.len(), 3, "{cfg:?}");
        assert_eq!(
            (cfg[1].0, heads(&cfg[1])),
            (1920, vec!["eDP-1".into(), "HDMI-1".into()])
        );
        assert_eq!((cfg[2].0, heads(&cfg[2])), (3840, vec!["DP-1".to_string()]));
    }

    /// An absent key resets a kept head: an HDR panel would come back SDR.
    #[test]
    fn a_kept_head_keeps_its_colour_mode_and_underscan() {
        let dp = head(
            "DP-1",
            &[
                ("color-mode", OwnedValue::from(1u32)),
                ("is-underscanning", OwnedValue::from(true)),
                ("width-mm", OwnedValue::from(600i32)),
            ],
        );
        let pre = (
            1u32,
            vec![dp.clone()],
            vec![logical(0, &["DP-1"])],
            HashMap::new(),
        );
        let state = (
            2u32,
            vec![head("Meta-0", &[]), dp],
            vec![logical(0, &["DP-1"]), logical(1920, &["Meta-0"])],
            HashMap::new(),
        );
        let cfg =
            super::build_primary_keeping_physicals(&pre, &state, "Meta-0", "1920x1080", 1920, 1.0);
        let want: HashMap<String, Value<'static>> = [
            ("color-mode".to_string(), Value::U32(1)),
            ("underscanning".to_string(), Value::Bool(true)),
        ]
        .into();
        assert_eq!(cfg[1].5[0].2, want);
    }

    /// The keepalive persists only a scale the desktop moves to after setup.
    #[test]
    fn the_scale_baseline_is_what_mutter_shows_not_what_was_asked() {
        // Asked for 2×, an older Mutter stayed at 1×: nothing to persist, the 2× stays saved.
        assert_eq!(scale_baseline(Some(1.0), Some(2.0)), 1.0);
        assert_eq!(scale_baseline(Some(2.0), Some(2.0)), 2.0);
        assert_eq!(scale_baseline(Some(1.5), None), 1.5);
        // The read failed: the request is the best guess.
        assert_eq!(scale_baseline(None, Some(2.0)), 2.0);
        assert_eq!(scale_baseline(None, None), 1.0);
        assert_eq!(scale_baseline(Some(f64::NAN), Some(1.25)), 1.25);
        assert_eq!(scale_baseline(Some(0.0), None), 1.0);
    }

    /// One new connector is ours whether or not the size matches (older
    /// Mutter may not advertise it).
    #[test]
    fn a_lone_new_connector_is_ours() {
        let only = mon("VIRTUAL-1", &[(3840, 2160)]);
        assert_eq!(
            pick_virtual(&[&only], M).map(|m| m.0 .0.as_str()),
            Some("VIRTUAL-1")
        );
    }

    /// A physical hotplug can land in the same window. The client's
    /// exact mode tells the two apart; first-wins aims topology at the
    /// operator's panel.
    #[test]
    fn a_hotplug_does_not_steal_the_identity() {
        let hotplug = mon("DP-3", &[(2560, 1440), (3840, 2160)]);
        let ours = mon("VIRTUAL-1", &[(1920, 1080)]);
        assert_eq!(
            pick_virtual(&[&hotplug, &ours], M).map(|m| m.0 .0.as_str()),
            Some("VIRTUAL-1"),
            "the connector advertising the client's mode must win regardless of order"
        );
    }

    /// Nothing advertises the client's size. First-wins rather than
    /// failing the session; the caller logs a warning.
    #[test]
    fn with_no_mode_match_the_first_still_wins() {
        let a = mon("DP-3", &[(2560, 1440)]);
        let b = mon("VIRTUAL-1", &[(3840, 2160)]);
        assert_eq!(
            pick_virtual(&[&a, &b], M).map(|m| m.0 .0.as_str()),
            Some("DP-3")
        );
    }

    #[test]
    fn nothing_new_is_nothing_to_pick() {
        assert!(pick_virtual(&[], M).is_none());
    }

    /// Live GNOME create/drop. Needs gnome-shell on the session bus.
    /// `PUNKTFUNK_MUTTER_VIRTUAL_PRIMARY=0` unless Exclusive is the point.
    #[test]
    #[ignore = "needs a live gnome-shell on the session bus; run with --ignored"]
    fn live_mutter_create_drop() {
        use super::{MutterDisplay, VirtualDisplay};

        let mode = Mode {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let mut vd = MutterDisplay::new().expect("construct the Mutter backend");
        let screen = crate::Screen::without_client(vd.kind(), mode);
        let out = vd
            .create(&screen)
            .expect("create the Mutter virtual monitor");
        assert!(out.node_id > 0, "a real PipeWire node id");
        assert_eq!(
            out.preferred_mode,
            Some((mode.width, mode.height, mode.refresh_hz))
        );
        drop(out);
    }
}
