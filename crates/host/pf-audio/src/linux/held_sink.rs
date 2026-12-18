//! A null sink on a connection of its own, so it outlives each capturer that reads it.

use super::{create_null_sink, pw_setup, Terminate};
use anyhow::{anyhow, Context, Result};
use pipewire as pw;
use pw::proxy::ProxyT;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 7.1, the widest layout a session can ask for. Each capture folds it down to its own channels,
/// and a stereo app's two channels pass through unchanged.
const CHANNELS: u32 = 8;

/// How long [`HeldSink::close`] waits for its thread.
const CLOSE_WAIT: Duration = Duration::from_secs(1);

/// The node exists until this drops or the daemon goes away.
pub(crate) struct HeldSink {
    name: String,
    /// Rate the sink was created at, which its apps render at.
    pub(super) rate_hz: u32,
    quit: pw::channel::Sender<Terminate>,
    alive: Arc<AtomicBool>,
}

impl HeldSink {
    /// Returns once the daemon has the node, so a capture opened next finds its target.
    pub(crate) fn open(name: &str, rate_hz: u32) -> Result<HeldSink> {
        let (quit, quit_rx) = pw::channel::channel::<Terminate>();
        let alive = Arc::new(AtomicBool::new(true));
        let (name_t, alive_t) = (name.to_owned(), alive.clone());
        crate::ready::spawn_ready(
            "punktfunk-pw-sink",
            Duration::from_secs(5),
            move |ready| {
                if let Err(e) = sink_thread(quit_rx, &name_t, rate_hz, &ready) {
                    let _ = ready.try_send(Err(e));
                }
                alive_t.store(false, Ordering::Release);
            },
            |_detached| {
                // It may still come up; it must not outlive this error with a live sink.
                let _ = quit.send(Terminate);
                anyhow!("pipewire stream sink init timed out")
            },
        )?;
        Ok(HeldSink {
            name: name.to_owned(),
            rate_hz,
            quit,
            alive,
        })
    }

    /// `false` once the node is gone, with its daemon or on its own.
    pub(crate) fn alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn rate_hz(&self) -> u32 {
        self.rate_hz
    }

    /// Drop the sink and wait for its connection to end, so that the next sink of this name is
    /// the only one.
    pub(crate) fn close(self) {
        let alive = self.alive.clone();
        drop(self);
        let until = Instant::now() + CLOSE_WAIT;
        while alive.load(Ordering::Acquire) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for HeldSink {
    fn drop(&mut self) {
        // A failed send means the thread already exited.
        let _ = self.quit.send(Terminate);
    }
}

/// Create the sink and run its connection until told to quit. The sink is this connection's only
/// object, so any error on it ends the thread.
fn sink_thread(
    quit_rx: pw::channel::Receiver<Terminate>,
    name: &str,
    rate_hz: u32,
    ready: &SyncSender<Result<()>>,
) -> Result<()> {
    let (mainloop, core) = pw_setup::pw_connect("pw stream sink")?;
    let _quit_guard = quit_rx.attach(mainloop.loop_(), {
        let mainloop = mainloop.clone();
        move |_| mainloop.quit()
    });
    let created: Rc<RefCell<Option<pw::spa::utils::result::AsyncSeq>>> =
        Rc::new(RefCell::new(None));
    let _core_listener = core
        .add_listener_local()
        .done({
            let (created, ready) = (created.clone(), ready.clone());
            move |id, seq| {
                if id == pw::core::PW_ID_CORE && *created.borrow() == Some(seq) {
                    let _ = ready.try_send(Ok(()));
                }
            }
        })
        .error({
            let (mainloop, ready) = (mainloop.clone(), ready.clone());
            move |id, _seq, res, message| {
                tracing::warn!(id, res, message, "pipewire core error — stream sink ends");
                let _ = ready.try_send(Err(anyhow!("create the stream sink: {message}")));
                mainloop.quit();
            }
        })
        .register();
    let (node, _node_listener) = create_null_sink(&core, name, CHANNELS, rate_hz)?;
    let _removed = node
        .upcast_ref()
        .add_listener_local()
        .removed({
            let mainloop = mainloop.clone();
            move || mainloop.quit()
        })
        .register();
    *created.borrow_mut() = Some(core.sync(0).context("pw stream sink sync")?);
    mainloop.run();
    tracing::debug!(name, "pipewire stream sink removed");
    Ok(())
}
