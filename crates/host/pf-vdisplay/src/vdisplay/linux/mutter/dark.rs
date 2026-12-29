//! Monitors that a stream's layout leaves out, dark on GNOME.
//!
//! Mutter switches an output off while it draws a monitor of its own. A layout of virtual monitors
//! alone draws none, so a monitor it leaves out stays on and shows its last picture. A
//! `PowerSaveMode` of off switches every output off at once, and one outside the layout stays off
//! when the mode goes back to on.
//!
//! - [`leave_out`] writes off, then on, after each layout that leaves the monitors out.
//! - [`keep_dark`] writes off sooner, for a host about to lift a lock screen: the open desktop
//!   would show until the layout. GNOME's power daemon writes on at an unlock if it had blanked
//!   the monitors, so a thread writes off again until [`leave_out`] ends it.
//!
//! A monitor in the layout with the mode off looks dead, and a key does not wake it. So a hold that
//! ends without such a layout writes on. Until it ends, the journal has the monitors as asleep:
//! after a host that was killed, the next one keeps them dark only until local input.

use super::{display_config, get_state, is_virtual_connector, CurrentState};
use super::{BUS_DC, POWER_SAVE_OFF, POWER_SAVE_ON};
use crate::topology_journal as journal;
use crate::Compositor;
use anyhow::{Context, Result};
use ashpd::zbus::fdo::{PropertiesChangedStream, PropertiesProxy};
use ashpd::zbus::{self, names::InterfaceName, zvariant::Value};
use futures_util::StreamExt;
use std::future::Future;
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::oneshot;

/// How long a lock screen waits for the monitors to go dark. A shell that answers nothing by then
/// starts no stream either.
const ANSWER: Duration = Duration::from_secs(2);
/// How long an ended hold has for its last writes. One took up to 0.22 s on an i915.
const END_BUDGET: Duration = Duration::from_secs(2);
/// The mode is read this often beside its change signal, which Mutter leaves out when the mode is
/// back where it was before the signal went.
const RECHECK: Duration = Duration::from_millis(250);

/// The monitors of this desk, kept dark until a layout leaves them out. Dropped before that, it
/// powers them on.
pub struct DarkHeads(Mutex<Option<Keeper>>);

struct Keeper {
    end: oneshot::Sender<End>,
    /// Closes once the last write is done.
    ended: mpsc::Receiver<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// The layout has no monitor.
    LeftOut,
    /// The monitors may be in the layout.
    Lit,
}

/// The hold a session's [`leave_out`] ends.
static KEPT: Mutex<Weak<DarkHeads>> = Mutex::new(Weak::new());

/// Powers the monitors off and keeps them off, whatever GNOME writes. They are dark when this
/// returns. `None` where nothing is kept dark: the desktop is not GNOME, it has no monitor, or
/// Mutter did not answer. Blocking.
pub fn keep_dark() -> Option<Arc<DarkHeads>> {
    keep_dark_on(crate::live_compositor(), display_config())
}

fn keep_dark_on(
    compositor: Option<Compositor>,
    dc: impl Future<Output = Result<zbus::Proxy<'static>>> + Send + 'static,
) -> Option<Arc<DarkHeads>> {
    if compositor != Some(Compositor::Mutter) {
        return None;
    }
    let (ready, dark) = mpsc::channel();
    let (end, ending) = oneshot::channel();
    let (done, ended) = mpsc::channel::<()>();
    let keeper = move || {
        let _done = done;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("build tokio runtime (PowerSaveMode)");
        if let Err(e) = rt.and_then(|rt| rt.block_on(keep(dc, ready, ending))) {
            tracing::warn!(error = %format!("{e:#}"), "mutter: monitors not kept dark");
        }
    };
    let spawned = std::thread::Builder::new()
        .name("mutter-dark".into())
        .spawn(keeper);
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "mutter: monitors not kept dark");
        return None;
    }
    // Dropped where Mutter did not answer: a late write of off is then taken back.
    let heads = Arc::new(DarkHeads(Mutex::new(Some(Keeper { end, ended }))));
    match dark.recv_timeout(ANSWER) {
        Ok(()) => {
            *KEPT.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&heads);
            Some(heads)
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => None,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            tracing::warn!("mutter: monitors not kept dark — DisplayConfig does not answer");
            None
        }
    }
}

/// The hold, on its thread. The wake watch of an earlier stream ends first: its own write of on
/// would light the desktop.
async fn keep(
    dc: impl Future<Output = Result<zbus::Proxy<'static>>>,
    ready: mpsc::Sender<()>,
    ending: oneshot::Receiver<End>,
) -> Result<()> {
    let dc = dc.await?;
    let state = get_state(&dc).await?;
    let mut heads = lit(&state);
    if heads.is_empty() {
        // An earlier stream's layout still leaves them out. They return when it goes.
        heads = connected(&state);
    }
    if heads.is_empty() {
        return Ok(());
    }
    let power = Power::of(&dc).await?;
    let changes = power.0.receive_properties_changed().await?;
    let id = Compositor::Mutter.id();
    let seq = journal::push_heads_asleep(id, &heads, |_| true);
    crate::wake_watch::cancel(id);
    let off = power.set(POWER_SAVE_OFF).await;
    let end = if off.is_ok() {
        tracing::info!(
            ?heads,
            "mutter: monitors kept dark until the stream's layout"
        );
        let _ = ready.send(());
        power.stay_off(changes, ending).await
    } else {
        End::Lit
    };
    match end {
        End::LeftOut => power.leave_out(true).await?,
        End::Lit => power.set(POWER_SAVE_ON).await?,
    }
    journal::done(seq);
    off
}

impl DarkHeads {
    /// Ends the hold and waits for its last write. `false` when it had ended.
    fn end(&self, how: End) -> bool {
        let keeper = self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(keeper) = keeper.filter(|k| !k.end.is_closed()) else {
            return false;
        };
        let _ = keeper.end.send(how);
        let ended = keeper.ended.recv_timeout(END_BUDGET);
        if ended == Err(mpsc::RecvTimeoutError::Timeout) {
            tracing::warn!(?how, "mutter: PowerSaveMode not written in time");
        }
        true
    }
}

impl Drop for DarkHeads {
    fn drop(&mut self) {
        self.end(End::Lit);
    }
}

fn hold() -> Option<Arc<DarkHeads>> {
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).upgrade()
}

/// Whether [`keep_dark`] keeps the monitors dark now.
pub(super) fn kept() -> bool {
    hold().is_some_and(|heads| heads.0.lock().unwrap_or_else(|e| e.into_inner()).is_some())
}

/// Ends a hold that no layout will: the stream shows the monitors or leaves them in the layout, or
/// the host stops.
pub(crate) fn light() {
    if let Some(heads) = hold() {
        heads.end(End::Lit);
    }
}

/// Switches the monitors off that the layout just applied leaves out, and leaves the mode on: a
/// desk that was awake is awake after the stream. Monitors that were asleep are off already, and
/// their mode stays. `before` is the state before the stream's monitor.
pub(super) async fn leave_out(dc: &zbus::Proxy<'_>, before: &CurrentState) {
    if hold().is_some_and(|heads| heads.end(End::LeftOut)) || connected(before).is_empty() {
        return;
    }
    let left = async { Power::of(dc).await?.leave_out(false).await };
    if let Err(e) = left.await {
        tracing::warn!(error = %format!("{e:#}"), "mutter: a monitor may show its last picture during the stream");
    }
}

/// The monitors of `state` that are in the layout.
pub(super) fn lit(state: &CurrentState) -> Vec<String> {
    let specs = state.2.iter().flat_map(|logical| logical.5.iter());
    physical(specs.map(|s| &s.0))
}

fn connected(state: &CurrentState) -> Vec<String> {
    physical(state.1.iter().map(|m| &m.0 .0))
}

fn physical<'a>(connectors: impl Iterator<Item = &'a String>) -> Vec<String> {
    let real = connectors.filter(|c| !is_virtual_connector(c));
    real.cloned().collect()
}

/// `PowerSaveMode`, read from Mutter each time.
struct Power(PropertiesProxy<'static>);

impl Power {
    const NAME: &str = "PowerSaveMode";

    async fn of(dc: &zbus::Proxy<'_>) -> Result<Self> {
        let props = PropertiesProxy::builder(dc.connection())
            .destination(dc.destination().to_owned())?
            .path(dc.path().to_owned())?;
        Ok(Power(
            props.build().await.context("DisplayConfig properties")?,
        ))
    }

    async fn mode(&self) -> Result<i32> {
        let mode = self
            .0
            .get(InterfaceName::try_from(BUS_DC)?, Self::NAME)
            .await;
        Ok(mode.context("read PowerSaveMode")?.try_into()?)
    }

    async fn set(&self, mode: i32) -> Result<()> {
        let name = InterfaceName::try_from(BUS_DC)?;
        let set = self.0.set(name, Self::NAME, Value::from(mode)).await;
        set.context("set PowerSaveMode")
    }

    /// Writes off again each time the mode is on, until the hold ends.
    async fn stay_off(
        &self,
        mut changes: PropertiesChangedStream,
        mut ending: oneshot::Receiver<End>,
    ) -> End {
        loop {
            tokio::select! {
                biased;
                end = &mut ending => return end.unwrap_or(End::Lit),
                Some(_) = changes.next() => {}
                () = tokio::time::sleep(RECHECK) => {}
            }
            if matches!(self.mode().await, Ok(POWER_SAVE_ON)) {
                let again = self.set(POWER_SAVE_OFF).await;
                tracing::debug!(ok = again.is_ok(), "mutter: monitors powered on, off again");
            }
        }
    }

    /// `kept`: a hold wrote off, so on is written also where the mode reads off.
    async fn leave_out(&self, kept: bool) -> Result<()> {
        let on = self.mode().await? == POWER_SAVE_ON;
        if on {
            self.set(POWER_SAVE_OFF).await?;
        }
        if on || kept {
            self.set(POWER_SAVE_ON).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{in_child, journal_text, FakeDisplay};
    use crate::wake_watch::{self, Armed};
    use std::os::unix::net::UnixStream;
    use std::time::Instant;

    const PATH: &str = "/org/gnome/Mutter/DisplayConfig";

    type Log = Arc<Mutex<Vec<String>>>;

    /// Mutter's DisplayConfig with its monitors in the layout. `log` has each mode a host writes.
    struct Shell {
        monitors: &'static [&'static str],
        mode: i32,
        log: Log,
    }

    #[zbus::interface(name = "org.gnome.Mutter.DisplayConfig")]
    impl Shell {
        fn get_current_state(&self) -> CurrentState {
            state(self.monitors)
        }

        #[zbus(property)]
        fn power_save_mode(&self) -> i32 {
            self.mode
        }

        #[zbus(property)]
        fn set_power_save_mode(&mut self, mode: i32) {
            self.mode = mode;
            self.log.lock().unwrap().push(mode.to_string());
        }
    }

    fn state(monitors: &[&str]) -> CurrentState {
        let spec = |name: &str| (name.to_string(), "".into(), "".into(), "".into());
        let known = monitors
            .iter()
            .map(|m| (spec(m), vec![], Default::default()));
        let shown = |m: &&str| (0, 0, 1.0, 0, true, vec![spec(m)], Default::default());
        let logical = monitors.iter().map(shown);
        (1, known.collect(), logical.collect(), Default::default())
    }

    /// A [`Shell`] on a socket pair, served from a runtime of its own.
    struct Desk {
        rt: tokio::runtime::Runtime,
        server: tokio::task::JoinHandle<zbus::Connection>,
        far: UnixStream,
        log: Log,
    }

    fn desk(monitors: &'static [&'static str], mode: i32) -> Desk {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (near, far) = UnixStream::pair().unwrap();
        let log = Log::default();
        let shell = Shell {
            monitors,
            mode,
            log: log.clone(),
        };
        let server = rt.spawn(async move {
            let guid = zbus::Guid::generate();
            let server = end_of(near).server(guid).unwrap().serve_at(PATH, shell);
            server.unwrap().build().await.unwrap()
        });
        Desk {
            rt,
            server,
            far,
            log,
        }
    }

    fn end_of(socket: UnixStream) -> zbus::connection::Builder<'static> {
        socket.set_nonblocking(true).unwrap();
        let socket = tokio::net::UnixStream::from_std(socket).unwrap();
        zbus::connection::Builder::unix_stream(socket).p2p()
    }

    impl Desk {
        fn config(&self) -> impl Future<Output = Result<zbus::Proxy<'static>>> + Send + 'static {
            let far = self.far.try_clone().unwrap();
            async move {
                let conn = end_of(far).build().await?;
                Ok(zbus::Proxy::new(&conn, BUS_DC, PATH, BUS_DC).await?)
            }
        }

        /// [`leave_out`] as a session runs it, with this desk's monitors in the layout before.
        fn lay_out(&self, monitors: &[&str]) {
            let dc = self.config();
            let left = async { leave_out(&dc.await.unwrap(), &state(monitors)).await };
            self.rt.block_on(left);
        }

        /// GNOME's power daemon powers the monitors on.
        fn gnome_wakes(&mut self) {
            let server = self.rt.block_on(&mut self.server).unwrap();
            self.rt.block_on(async {
                let shell = server.object_server().interface::<_, Shell>(PATH);
                let shell = shell.await.unwrap();
                shell.get_mut().await.mode = POWER_SAVE_ON;
                let told = shell.get().await;
                let emitter = shell.signal_emitter();
                told.power_save_mode_changed(emitter).await.unwrap();
            });
            self.server = self.rt.spawn(std::future::ready(server));
        }

        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
    }

    fn kept_on(desk: &Desk) -> Option<Arc<DarkHeads>> {
        keep_dark_on(Some(Compositor::Mutter), desk.config())
    }

    /// Off before the unlock, off again after GNOME's own on, and no off once the layout is there.
    #[test]
    fn monitors_stay_dark_until_the_layout() {
        in_child(
            module_path!(),
            "monitors_stay_dark_until_the_layout",
            &[],
            || {
                let mut gnome = desk(&["HDMI-1"], POWER_SAVE_ON);
                let heads = kept_on(&gnome).unwrap();
                assert_eq!(gnome.log(), ["3"]);
                assert!(kept() && journal_text().contains("HDMI-1"));

                gnome.gnome_wakes();
                let until = Instant::now() + Duration::from_secs(3);
                while gnome.log().len() < 2 {
                    assert!(Instant::now() < until, "off again");
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert_eq!(gnome.log(), ["3", "3"]);

                let session = desk(&["HDMI-1"], POWER_SAVE_ON);
                session.lay_out(&["HDMI-1"]);
                assert!(session.log().is_empty(), "the hold does the last write");
                assert_eq!(gnome.log(), ["3", "3", "0"]);
                assert!(!kept() && !journal_text().contains("HDMI-1"));

                gnome.gnome_wakes();
                std::thread::sleep(RECHECK * 2);
                light();
                drop(heads);
                assert_eq!(gnome.log(), ["3", "3", "0"]);
            },
        );
    }

    /// Nothing laid out: the monitors come on with the last holder, and the journal is settled.
    #[test]
    fn a_hold_without_a_layout_lights_the_monitors() {
        let test = "a_hold_without_a_layout_lights_the_monitors";
        in_child(module_path!(), test, &[], || {
            let gnome = desk(&["HDMI-1"], POWER_SAVE_OFF);
            let heads = kept_on(&gnome).unwrap();
            drop(heads.clone());
            assert_eq!(gnome.log(), ["3"]);
            drop(heads);
            assert_eq!(gnome.log(), ["3", "0"]);
            assert!(!kept() && !journal_text().contains("HDMI-1"));

            let gnome = desk(&["HDMI-1"], POWER_SAVE_ON);
            let _heads = kept_on(&gnome).unwrap();
            light();
            assert_eq!(gnome.log(), ["3", "0"]);
        });
    }

    /// The watch an earlier stream left would power the monitors on at this one's first input.
    #[test]
    fn an_earlier_wake_watch_ends_first() {
        struct Watch(mpsc::Receiver<()>, mpsc::Sender<()>, Log);
        impl Armed for Watch {
            fn wait(self: Box<Self>) -> Result<()> {
                Ok(self.0.recv()?)
            }
            fn canceller(&self) -> Box<dyn FnOnce() + Send> {
                let (input, log) = (self.1.clone(), self.2.clone());
                Box::new(move || {
                    log.lock().unwrap().push("watch ended".into());
                    input.send(()).unwrap();
                })
            }
        }
        in_child(
            module_path!(),
            "an_earlier_wake_watch_ends_first",
            &[],
            || {
                let gnome = desk(&["HDMI-1"], POWER_SAVE_OFF);
                let fake = FakeDisplay::new(Compositor::Mutter.id());
                fake.serve_by_name();
                let (tx, rx) = mpsc::channel();
                let watch = Box::new(Watch(rx, tx, gnome.log.clone()));
                wake_watch::sleep_until_input(&mut *fake.boxed(), &["HDMI-1".into()], || Ok(watch));

                let _heads = kept_on(&gnome).unwrap();
                assert_eq!(gnome.log(), ["watch ended", "3"]);
                assert_eq!(fake.calls().len(), 1, "asleep, and never woken");
            },
        );
    }

    /// Another desktop is not asked, and a desk without a monitor is not written to.
    #[test]
    fn only_gnome_with_a_monitor_is_kept_dark() {
        for (compositor, monitor) in [
            (Some(Compositor::Kwin), &["HDMI-1"]),
            (None, &["HDMI-1"]),
            (Some(Compositor::Mutter), &["Meta-0"]),
        ] {
            let desk = desk(monitor, POWER_SAVE_ON);
            assert!(keep_dark_on(compositor, desk.config()).is_none());
            assert!(desk.log().is_empty(), "{compositor:?} {monitor:?}");
        }
    }

    /// Without a hold: an awake desk is awake after it, one asleep stays asleep.
    #[test]
    fn the_layout_leaves_the_power_mode_as_found() {
        for (monitors, mode, written) in [
            (&["HDMI-1"], POWER_SAVE_ON, &["3", "0"][..]),
            (&["HDMI-1"], POWER_SAVE_OFF, &[]),
            (&["Meta-0"], POWER_SAVE_ON, &[]),
        ] {
            let gnome = desk(monitors, mode);
            gnome.lay_out(monitors);
            assert_eq!(gnome.log(), written, "{monitors:?} {mode}");
        }
    }
}
