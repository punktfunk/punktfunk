//! Heads asleep before a stream go back to sleep on a desk whose compositor would leave them
//! dark under local input. The host wakes them itself at the first local input.
//!
//! sway, Umbriel, mango and Hyprland at its defaults do not wake a head a client powered off:
//! an idle daemon does, and only what that daemon blanked. GNOME's power daemon wakes one
//! only after its own idle timeout. Such a backend names an [`IdleWatch`], and
//! [`sleep_until_input`] arms it before the heads go dark:
//!
//! 1. Arm the watch. A desk that cannot be watched keeps its heads lit.
//! 2. Journal the heads as `EnableHeads`, asleep. A host that dies now leaves them to the next
//!    host's reclaim, which wakes them and starts this over.
//! 3. Power the heads off and wait on a thread of its own.
//! 4. Local input: power them on and settle the entry.
//!
//! A `topology: exclusive` stream that takes the desk again ends the watch without a wake
//! ([`cancel`]): its own journal entry records the heads as asleep. A stopping host wakes every
//! watched head ([`wake_all`]), since nothing would wake one after it.
//!
//! No input is made up. The watch is the interface an idle daemon uses.

use crate::backend::IdleWatch;
use crate::topology_journal::{self as journal, Head, Undo};
use crate::wl_pump::{pump_until, sync_barrier, Pumped, SyncDone};
use crate::VirtualDisplay;
use anyhow::{bail, Context, Result};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    Event as IdleEvent, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;

/// One armed watch of a desk's local input.
pub(crate) trait Armed: Send {
    /// Block until local input or the canceller ran. An error is the watch lost, which the
    /// caller treats as input: a head must not stay dark unwatched.
    fn wait(self: Box<Self>) -> Result<()>;
    /// Ends [`wait`](Self::wait) from another thread.
    fn canceller(&self) -> Box<dyn FnOnce() + Send>;
}

/// A live watch: `heads` of `backend` are asleep under journal entry `seq`.
struct Watch {
    id: u64,
    backend: &'static str,
    heads: Vec<String>,
    cancel: Box<dyn FnOnce() + Send>,
    /// Closes when the watch thread has settled or woken.
    ended: mpsc::Receiver<()>,
}

static WATCHES: Mutex<Vec<Watch>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
/// Set by [`wake_all`]: a stopping host starts no watch.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// How long a cancelled watch thread has to settle its entry before the caller moves on.
const END_BUDGET: Duration = Duration::from_secs(1);

fn watches() -> std::sync::MutexGuard<'static, Vec<Watch>> {
    WATCHES.lock().unwrap_or_else(|e| e.into_inner())
}

fn take(backend: &str) -> Option<Watch> {
    let mut all = watches();
    let at = all.iter().position(|w| w.backend == backend)?;
    Some(all.remove(at))
}

/// The watch `kind` names, armed. `Err` says why the desk cannot be watched now.
pub(crate) fn arm(kind: IdleWatch) -> Result<Box<dyn Armed>> {
    match kind {
        IdleWatch::Wayland => Ok(Box::new(IdleSession::arm()?)),
        IdleWatch::Mutter => Ok(Box::new(crate::mutter::UserActiveWatch::arm()?)),
        #[cfg(test)]
        IdleWatch::Test => tests::arm(),
    }
}

/// Power `heads` off until local input, with `arm` run first. A watch already live for this
/// backend hands its heads over to the new one.
pub(crate) fn sleep_until_input(
    backend: &mut dyn VirtualDisplay,
    heads: &[String],
    arm: impl FnOnce() -> Result<Box<dyn Armed>>,
) {
    let name = backend.name();
    if STOPPING.load(Ordering::Relaxed) {
        tracing::info!(backend = name, ?heads, "host stopping — monitors left lit");
        return;
    }
    let armed = match arm() {
        Ok(armed) => armed,
        Err(e) => {
            tracing::info!(
                backend = name, ?heads, reason = %format!("{e:#}"),
                "local input cannot be watched — monitors left lit"
            );
            return;
        }
    };
    let earlier = take(name);
    let mut heads = heads.to_vec();
    for head in earlier.iter().flat_map(|w| &w.heads) {
        if !heads.contains(head) {
            heads.push(head.clone());
        }
    }
    let seq = journal::push(name, asleep_entry(&heads));
    if let Some(earlier) = earlier {
        end(earlier);
    }
    if let Err(e) = backend.sleep_heads(&heads) {
        tracing::warn!(backend = name, ?heads, error = %format!("{e:#}"), "monitors not put back to sleep");
        wake(backend, &heads, seq);
        return;
    }
    tracing::info!(
        backend = name,
        ?heads,
        "monitors asleep before the stream are asleep again, until local input"
    );
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let (ended_tx, ended) = mpsc::channel();
    watches().push(Watch {
        id,
        backend: name,
        heads: heads.clone(),
        cancel: armed.canceller(),
        ended,
    });
    let watched = heads.clone();
    let spawned = std::thread::Builder::new()
        .name("wake-watch".into())
        .spawn(move || {
            let input = armed.wait();
            let _ended = ended_tx;
            let mine = {
                let mut all = watches();
                (all.iter().position(|w| w.id == id)).map(|at| all.remove(at))
            };
            // Taken off the list: a stream, a newer watch or the stopping host owns the heads.
            if mine.is_none() {
                return journal::done(seq);
            }
            if let Err(e) = &input {
                tracing::warn!(backend = name, error = %format!("{e:#}"), "local input watch lost — waking the monitors");
            }
            match crate::backend_by_id(name) {
                Some(mut b) => wake(&mut *b, &watched, seq),
                None => tracing::error!(
                    backend = name, heads = ?watched,
                    "monitors not woken — no backend; the next host wakes them"
                ),
            }
        });
    if let Err(e) = spawned {
        tracing::error!(backend = name, error = %e, "wake-watch thread not started");
        take(name);
        wake(backend, &heads, seq);
    }
}

/// The journal entry of heads asleep under a watch: the next host re-enables nothing, reads
/// them as asleep, and starts its own watch.
fn asleep_entry(heads: &[String]) -> Undo {
    let heads = heads.iter().map(|name| Head {
        name: name.clone(),
        mode: None,
        at: None,
        asleep: true,
    });
    Undo::EnableHeads {
        heads: heads.collect(),
    }
}

/// Power `heads` on and settle `seq`. A refused wake keeps the entry for the next host.
fn wake(backend: &mut dyn VirtualDisplay, heads: &[String], seq: u64) {
    let name = backend.name();
    match backend.wake_heads(heads) {
        Ok(()) => {
            journal::done(seq);
            tracing::info!(backend = name, ?heads, "local input — monitors awake again");
        }
        Err(e) => tracing::error!(
            backend = name, ?heads, error = %format!("{e:#}"),
            "monitors not woken — the next host wakes them"
        ),
    }
}

/// Stop `watch` and give its thread [`END_BUDGET`] to settle the entry.
fn end(watch: Watch) {
    (watch.cancel)();
    let _ = watch.ended.recv_timeout(END_BUDGET);
}

/// End `backend`'s watch without a wake: a `topology: exclusive` stream has journaled the
/// heads as asleep and is about to switch them off.
pub(crate) fn cancel(backend: &str) {
    if let Some(watch) = take(backend) {
        tracing::debug!(backend, heads = ?watch.heads, "wake watch ended — a stream took the desk");
        end(watch);
    }
}

/// Host stopping: wake every watched head, since no one would after this process. A head
/// that does not wake keeps its watch and its journal entry, for the next host.
pub(crate) fn wake_all() {
    STOPPING.store(true, Ordering::Relaxed);
    let live: Vec<Watch> = std::mem::take(&mut *watches());
    for watch in live {
        let woken = match crate::backend_by_id(watch.backend) {
            Some(mut b) => b.wake_heads(&watch.heads),
            None => Err(anyhow::anyhow!("no {} backend", watch.backend)),
        };
        match woken {
            Ok(()) => {
                tracing::info!(backend = watch.backend, heads = ?watch.heads, "host stopping — monitors awake again");
                end(watch);
            }
            Err(e) => {
                tracing::error!(
                    backend = watch.backend, heads = ?watch.heads, error = %format!("{e:#}"),
                    "monitors not woken at host stop — the next host wakes them"
                );
                watches().push(watch);
            }
        }
    }
}

/// How long the compositor has to list its globals and report the desk idle.
const ARM_BUDGET: Duration = Duration::from_secs(1);
/// The idle timeout asked for. Zero disarms the timer in some compositors; one millisecond
/// reports the desk idle between two key presses, and `resumed` at the next.
const IDLE_AFTER_MS: u32 = 1;
/// `get_input_idle_notification`, which ignores idle inhibitors, arrived in version 2.
const NOTIFIER_MAX: u32 = 2;
/// The serial of the canceller's `wl_display.sync`, which only has to end a blocked read.
const NUDGE: u32 = u32::MAX;

#[derive(Default)]
struct IdleState {
    seat: Option<WlSeat>,
    notifier: Option<ExtIdleNotifierV1>,
    idled: bool,
    /// Input after `idled`.
    resumed: bool,
    sync_done: u32,
}

impl SyncDone for IdleState {
    fn sync_done(&self) -> u32 {
        self.sync_done
    }
}

impl Dispatch<WlRegistry, ()> for IdleState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        if interface == WlSeat::interface().name && state.seat.is_none() {
            state.seat = Some(registry.bind::<WlSeat, _, _>(name, 1, qh, ()));
        } else if interface == ExtIdleNotifierV1::interface().name {
            let v = version.min(NOTIFIER_MAX);
            state.notifier = Some(registry.bind::<ExtIdleNotifierV1, _, _>(name, v, qh, ()));
        }
    }
}

impl Dispatch<WlCallback, u32> for IdleState {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        serial: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. }) && *serial != NUDGE {
            state.sync_done = state.sync_done.max(*serial);
        }
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for IdleState {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: IdleEvent,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            IdleEvent::Idled => state.idled = true,
            IdleEvent::Resumed => state.resumed = state.idled,
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(IdleState: ignore WlSeat);
wayland_client::delegate_noop!(IdleState: ignore ExtIdleNotifierV1);

/// An `ext-idle-notify-v1` notification after [`IDLE_AFTER_MS`]: the compositor reports the
/// seat idle, then `resumed` at the next input.
struct IdleSession {
    conn: Connection,
    queue: EventQueue<IdleState>,
    state: IdleState,
    stop: Arc<AtomicBool>,
    _notification: ExtIdleNotificationV1,
}

impl IdleSession {
    fn arm() -> Result<Self> {
        let conn = crate::session::wayland_connect().context("connect to the compositor")?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut state = IdleState::default();
        let deadline = Instant::now() + ARM_BUDGET;
        if !matches!(
            sync_barrier(&conn, &mut queue, &mut state, 1, deadline, None)?,
            Pumped::Done
        ) {
            bail!("the compositor did not list its globals");
        }
        let (Some(seat), Some(notifier)) = (state.seat.clone(), state.notifier.clone()) else {
            bail!("the compositor has no ext-idle-notify-v1");
        };
        let notification = if notifier.version() >= 2 {
            notifier.get_input_idle_notification(IDLE_AFTER_MS, &seat, &qh, ())
        } else {
            notifier.get_idle_notification(IDLE_AFTER_MS, &seat, &qh, ())
        };
        let idle = |s: &IdleState| s.idled;
        if !matches!(
            pump_until(&conn, &mut queue, &mut state, Some(deadline), None, idle)?,
            Pumped::Done
        ) {
            bail!("the compositor did not report the desk idle");
        }
        Ok(IdleSession {
            conn,
            queue,
            state,
            stop: Arc::new(AtomicBool::new(false)),
            _notification: notification,
        })
    }
}

impl Armed for IdleSession {
    fn wait(mut self: Box<Self>) -> Result<()> {
        loop {
            if self.state.resumed || self.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let this = &mut *self;
            (this.queue.blocking_dispatch(&mut this.state)).context("read the compositor")?;
        }
    }

    /// Sets the stop flag, then asks for a `wl_display.sync`: its answer ends the blocked read.
    fn canceller(&self) -> Box<dyn FnOnce() + Send> {
        let (conn, qh, stop) = (self.conn.clone(), self.queue.handle(), self.stop.clone());
        Box::new(move || {
            stop.store(true, Ordering::Relaxed);
            let _nudge = conn.display().sync(&qh, NUDGE);
            let _ = conn.flush();
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{journal_text, Call, FakeDisplay};

    /// A watch a test drives: a send on the channel is local input, or the cancel.
    struct Scripted {
        events: mpsc::Receiver<()>,
        cancel: mpsc::Sender<()>,
    }

    impl Armed for Scripted {
        fn wait(self: Box<Self>) -> Result<()> {
            Ok(self.events.recv()?)
        }
        fn canceller(&self) -> Box<dyn FnOnce() + Send> {
            let cancel = self.cancel.clone();
            Box::new(move || {
                let _ = cancel.send(());
            })
        }
    }

    /// A scripted watch and the sender that plays local input into it.
    fn scripted() -> (Box<dyn Armed>, mpsc::Sender<()>) {
        let (tx, events) = mpsc::channel();
        let cancel = tx.clone();
        (Box::new(Scripted { events, cancel }), tx)
    }

    static NEXT: Mutex<Option<Box<dyn Armed>>> = Mutex::new(None);

    /// What [`IdleWatch::Test`] arms: the watch [`next_watch`] left, else a refusal.
    pub(super) fn arm() -> Result<Box<dyn Armed>> {
        let next = NEXT.lock().unwrap_or_else(|e| e.into_inner()).take();
        next.context("no test watch")
    }

    /// Arm the next [`IdleWatch::Test`] with a scripted watch; the sender plays local input.
    fn next_watch() -> mpsc::Sender<()> {
        let (armed, input) = scripted();
        *NEXT.lock().unwrap_or_else(|e| e.into_inner()) = Some(armed);
        input
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn names(heads: &[&str]) -> Vec<String> {
        heads.iter().map(|h| h.to_string()).collect()
    }

    /// A fake backend that [`crate::backend_by_id`] answers, as the watch thread opens it.
    fn desk() -> FakeDisplay {
        let fake = FakeDisplay::new("fake");
        fake.serve_by_name();
        fake
    }

    fn in_child(test: &str, body: fn()) {
        crate::fake::in_child(module_path!(), test, &[], body)
    }

    #[test]
    fn local_input_wakes_the_heads_and_settles_the_entry() {
        in_child("local_input_wakes_the_heads_and_settles_the_entry", || {
            let fake = desk();
            let (armed, input) = scripted();
            sleep_until_input(&mut *fake.boxed(), &names(&["DP-1"]), || Ok(armed));
            assert_eq!(fake.calls(), [Call::SleepHeads(names(&["DP-1"]))]);
            assert!(
                journal_text().contains("DP-1"),
                "asleep heads are journaled"
            );

            input.send(()).unwrap();
            until("the heads wake", || {
                fake.calls().contains(&Call::WakeHeads(names(&["DP-1"])))
            });
            until("the entry settles", || !journal_text().contains("DP-1"));
        });
    }

    #[test]
    fn a_cancel_settles_the_entry_without_a_wake() {
        in_child("a_cancel_settles_the_entry_without_a_wake", || {
            let fake = desk();
            let (armed, _input) = scripted();
            sleep_until_input(&mut *fake.boxed(), &names(&["DP-1"]), || Ok(armed));

            cancel("fake");
            assert!(!journal_text().contains("DP-1"));
            assert_eq!(fake.calls(), [Call::SleepHeads(names(&["DP-1"]))]);
        });
    }

    #[test]
    fn a_desk_that_cannot_be_watched_stays_lit() {
        in_child("a_desk_that_cannot_be_watched_stays_lit", || {
            let fake = desk();
            sleep_until_input(&mut *fake.boxed(), &names(&["DP-1"]), || bail!("no watch"));
            assert!(fake.calls().is_empty());
            assert!(!journal_text().contains("DP-1"));
        });
    }

    #[test]
    fn a_second_watch_takes_the_first_ones_heads() {
        in_child("a_second_watch_takes_the_first_ones_heads", || {
            let fake = desk();
            let (first, _first_input) = scripted();
            sleep_until_input(&mut *fake.boxed(), &names(&["DP-1"]), || Ok(first));
            let (second, input) = scripted();
            sleep_until_input(&mut *fake.boxed(), &names(&["DP-2"]), || Ok(second));
            assert_eq!(
                journal_text().matches("\"asleep\"").count(),
                2,
                "one entry, two heads"
            );

            input.send(()).unwrap();
            let both = Call::WakeHeads(names(&["DP-2", "DP-1"]));
            until("both heads wake", || fake.calls().contains(&both));
        });
    }

    /// The journal's sleep step takes the watch on a backend that names one.
    #[test]
    fn the_journal_sleeps_a_watched_desk_until_input() {
        in_child("the_journal_sleeps_a_watched_desk_until_input", || {
            let fake = desk();
            let head = crate::monitors::PhysicalMonitor {
                connector: "DP-1".into(),
                description: String::new(),
                width: 1920,
                height: 1080,
                refresh_mhz: 60_000,
                x: 0,
                y: 0,
                scale: 1.0,
                primary: true,
                enabled: true,
                extent: None,
                managed: false,
            };
            fake.script(|s| {
                s.idle_watch = Some(IdleWatch::Test);
                s.heads = vec![head];
            });
            let input = next_watch();
            journal::sleep_later("fake", names(&["DP-1"]));
            let slept = Call::SleepHeads(names(&["DP-1"]));
            until("the head sleeps", || fake.calls().contains(&slept));

            input.send(()).unwrap();
            let woke = Call::WakeHeads(names(&["DP-1"]));
            until("the head wakes", || fake.calls().contains(&woke));
        });
    }

    #[test]
    fn a_stopping_host_wakes_the_heads_and_starts_no_watch() {
        in_child(
            "a_stopping_host_wakes_the_heads_and_starts_no_watch",
            || {
                let fake = desk();
                let (armed, _input) = scripted();
                sleep_until_input(&mut *fake.boxed(), &names(&["DP-1"]), || Ok(armed));

                wake_all();
                assert!(fake
                    .take_calls()
                    .contains(&Call::WakeHeads(names(&["DP-1"]))));
                assert!(!journal_text().contains("DP-1"));

                let (late, _late_input) = scripted();
                sleep_until_input(&mut *fake.boxed(), &names(&["DP-1"]), || Ok(late));
                assert!(
                    fake.calls().is_empty(),
                    "nothing sleeps under a stopping host"
                );
            },
        );
    }
}
