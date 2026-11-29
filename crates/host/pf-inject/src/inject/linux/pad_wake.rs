//! Wakes a session's input thread when one of its pads has a request waiting.
//!
//! A game's `EVIOCSFF` and a HID driver's GET_REPORT block until the input thread answers, and
//! that thread otherwise looks only every 1–4 ms. While a [`PadWake`] is installed on a thread,
//! each pad that thread builds adds its fd to one epoll set ([`watch`]), and the waker thread
//! calls `wake` whenever one of them turns readable. A pad's fd leaves the set when it closes.
//! A pad whose requests arrive on a thread of its own sounds a [`Ring`] instead. Nothing polls,
//! so a quiet pad costs no wakeup.

use rustix::event::{epoll, eventfd, EventfdFlags};
use std::cell::RefCell;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::sync::Arc;

thread_local! {
    /// The epoll set of the [`PadWake`] installed on this thread.
    static SET: RefCell<Option<Arc<OwnedFd>>> = const { RefCell::new(None) };
}

/// Epoll data of the stop eventfd; every pad fd carries [`PAD`].
const STOP: u64 = 0;
const PAD: u64 = 1;

/// The waker of the thread that installed it. Dropping it on that thread ends the watch and
/// joins the waker.
pub struct PadWake {
    stop: OwnedFd,
    waker: Option<std::thread::JoinHandle<()>>,
    /// The thread-local belongs to the installing thread, so the drop must run there.
    _here: std::marker::PhantomData<*const ()>,
}

impl PadWake {
    /// Watch the pads this thread builds from now on. `wake` runs on the waker thread, once per
    /// batch of readable pads.
    pub fn install(wake: impl Fn() + Send + 'static) -> std::io::Result<PadWake> {
        let set = Arc::new(epoll::create(epoll::CreateFlags::CLOEXEC)?);
        let stop = eventfd(0, EventfdFlags::CLOEXEC)?;
        epoll::add(
            &set,
            &stop,
            epoll::EventData::new_u64(STOP),
            epoll::EventFlags::IN,
        )?;
        let waker = {
            let set = set.clone();
            std::thread::Builder::new()
                .name("punktfunk1-padwake".into())
                .spawn(move || {
                    crate::boost_this_thread();
                    wait(&set, wake);
                })?
        };
        SET.with(|s| *s.borrow_mut() = Some(set));
        Ok(PadWake {
            stop,
            waker: Some(waker),
            _here: std::marker::PhantomData,
        })
    }
}

/// Block until a pad turns readable, run `wake`, repeat until the stop eventfd fires.
fn wait(set: &OwnedFd, wake: impl Fn()) {
    let mut events = Vec::with_capacity(8);
    loop {
        events.clear();
        match epoll::wait(set, rustix::buffer::spare_capacity(&mut events), None) {
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => {
                tracing::warn!(error = %e, "pad wake-up ended; pads answer on the poll");
                return;
            }
        }
        if events.iter().any(|e| {
            let data = e.data;
            data.u64() == STOP
        }) {
            return;
        }
        wake();
    }
}

impl Drop for PadWake {
    fn drop(&mut self) {
        SET.with(|s| s.borrow_mut().take());
        let _ = rustix::io::write(&self.stop, &1u64.to_ne_bytes());
        if let Some(waker) = self.waker.take() {
            let _ = waker.join();
        }
    }
}

/// Add a pad's fd to the set of the [`PadWake`] installed on this thread; a no-op on any other
/// thread. Edge-triggered: the waker hears each new request once, and the pump reads until
/// EAGAIN. The fd is not duplicated, so closing the pad takes it out of the set.
pub(crate) fn watch(fd: BorrowedFd<'_>) {
    SET.with(|s| {
        if let Some(set) = &*s.borrow() {
            let flags = epoll::EventFlags::IN | epoll::EventFlags::ET;
            if let Err(e) = epoll::add(set, fd, epoll::EventData::new_u64(PAD), flags) {
                tracing::debug!(error = %e, "pad not watched; it answers on the poll");
            }
        }
    });
}

/// A wake that a pad's own thread sounds: an eventfd in the set of the [`PadWake`] installed on
/// the thread that made it. Each write is a new edge, and nobody reads the counter. Closing it
/// drops a wake the waker has not taken, so a pad keeps its ring as long as it lives.
pub(crate) struct Ring(OwnedFd);

impl Ring {
    /// A ring for a pad this thread builds; `None` on a thread with no [`PadWake`].
    pub(crate) fn here() -> Option<Ring> {
        let fd = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).ok()?;
        let watched = SET.with(|s| {
            s.borrow().as_ref().is_some_and(|set| {
                let flags = epoll::EventFlags::IN | epoll::EventFlags::ET;
                epoll::add(set, &fd, epoll::EventData::new_u64(PAD), flags).is_ok()
            })
        });
        watched.then_some(Ring(fd))
    }

    pub(crate) fn sound(&self) {
        let _ = rustix::io::write(&self.0, &1u64.to_ne_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixDatagram;
    use std::time::Duration;

    /// A watched pad that turns readable wakes the thread at once, a closed one is forgotten,
    /// and an unwatched thread's pads wake nothing.
    #[test]
    fn a_readable_pad_wakes_its_thread() {
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = PadWake::install(move || {
            let _ = tx.send(());
        })
        .unwrap();
        let (pad, game) = UnixDatagram::pair().unwrap();
        watch(pad.as_fd());
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err(), "quiet");
        game.send(b"upload").unwrap();
        rx.recv_timeout(Duration::from_secs(2)).expect("woken");
        drop(pad);
        let _ = game.send(b"gone");
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());

        let elsewhere = std::thread::spawn(|| {
            let (pad, game) = UnixDatagram::pair().unwrap();
            watch(pad.as_fd());
            game.send(b"upload").unwrap();
        });
        elsewhere.join().unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        drop(wake);
    }

    /// A ring wakes its thread from any thread, again after each wake, and only where a waker
    /// runs.
    #[test]
    fn a_ring_wakes_its_thread_each_time() {
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = PadWake::install(move || {
            let _ = tx.send(());
        })
        .unwrap();
        // The ring comes back: closing its eventfd drops a wake the waker has not taken yet.
        let sound_elsewhere = |ring: Ring| {
            std::thread::spawn(move || {
                ring.sound();
                ring
            })
            .join()
            .unwrap()
        };
        let ring = Ring::here().expect("a ring on the installing thread");
        let ring = sound_elsewhere(ring);
        rx.recv_timeout(Duration::from_secs(2)).expect("first");
        let _ring = sound_elsewhere(ring);
        rx.recv_timeout(Duration::from_secs(2)).expect("second");
        assert!(std::thread::spawn(Ring::here).join().unwrap().is_none());
        drop(wake);
    }
}
