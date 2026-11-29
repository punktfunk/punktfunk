//! A host's library changes, heard over the management tunnel. [`LibraryWatch`] holds one
//! `GET /api/v1/library/changes` open for a shell, which fetches the library again each time
//! [`LibraryWatch::next`] answers [`Next::Changed`].
//!
//! The watch resumes from the last seq it read (`?since=`), so a change made while it was
//! reconnecting still comes. A host from before the route answers 404 and the watch stops; a
//! shell opens one only when the library page carried `event_seq`.

use super::mgmt;
use crate::error::Result;
use crate::sse::Frame;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// The first wait before a reconnect, doubled each time up to [`LAST_RETRY`].
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(30);
/// How long a dial of the stream port may take.
const DIAL: Duration = Duration::from_secs(5);

/// What [`LibraryWatch::next`] saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// The library changed since the last `Changed`: fetch it again.
    Changed,
    /// Nothing within the timeout.
    Idle,
    /// The host has no library change route, or refuses this device on it. The watch stopped.
    Unsupported,
}

/// What a watch does after the host answered a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Read,
    Retry(Duration),
    Stop,
}

/// Where a watch is: the seq it resumes from, how many changes it heard, and the wait before its
/// next reconnect. Frames and answers in, waits out; no clock and no host.
#[derive(Debug)]
struct State {
    cursor: u64,
    changes: u64,
    retry: Duration,
    unsupported: bool,
}

impl State {
    fn new(since: u64) -> State {
        State {
            cursor: since,
            changes: 0,
            retry: FIRST_RETRY,
            unsupported: false,
        }
    }

    /// Every frame's `id:` is where to resume. A change, or a cursor the host could not serve
    /// (`dropped`), counts as one more change.
    fn frame(&mut self, frame: &Frame) {
        if let Some(seq) = frame.id.as_deref().and_then(|id| id.parse().ok()) {
            self.cursor = seq;
        }
        if matches!(frame.event.as_str(), "library.changed" | "dropped") {
            self.changes += 1;
        }
    }

    /// A 200 is read and starts the waits over. 401, 403 and 404 stop the watch: an older host,
    /// or a device this one no longer serves. Any other status is tried again later.
    fn answered(&mut self, status: u16) -> Answer {
        match status {
            200 => {
                self.retry = FIRST_RETRY;
                Answer::Read
            }
            401 | 403 | 404 => {
                self.unsupported = true;
                Answer::Stop
            }
            _ => Answer::Retry(self.lost()),
        }
    }

    /// The stream ended or never opened: the wait before the next try, which doubles the one
    /// after it.
    fn lost(&mut self) -> Duration {
        let wait = self.retry;
        self.retry = (self.retry * 2).min(LAST_RETRY);
        wait
    }
}

/// The watch's state with the shell's handle, and whether that handle is gone.
struct Inner {
    state: State,
    closed: bool,
}

struct Shared {
    inner: Mutex<Inner>,
    moved: Condvar,
}

impl Shared {
    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let r = f(&mut inner.state);
        self.moved.notify_all();
        r
    }

    /// Waits `wait`, or less if the handle closes. Whether it closed.
    fn sleep(&self, wait: Duration) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (inner, _) = (self.moved)
            .wait_timeout_while(inner, wait, |i| !i.closed)
            .unwrap_or_else(|e| e.into_inner());
        inner.closed
    }

    fn closed(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).closed
    }
}

/// The host a watch dials, as this device.
struct Target {
    host: String,
    port: u16,
    cert: String,
    key: String,
    pin: Option<[u8; 32]>,
}

/// One host's library changes, for one shell. Dropping it ends the watch.
pub struct LibraryWatch {
    shared: Arc<Shared>,
    close: tokio::sync::watch::Sender<bool>,
    /// The change count the last [`Next::Changed`] answered for.
    delivered: u64,
}

impl LibraryWatch {
    /// Watches `host:port`, the stream port, as `identity`, refusing any host but `pin`, from
    /// `since`: the `event_seq` of the library page the shell shows.
    pub fn open(
        host: &str,
        port: u16,
        identity: (&str, &str),
        pin: Option<[u8; 32]>,
        since: u64,
    ) -> Result<LibraryWatch> {
        let watch = LibraryWatch::detached(since);
        let target = Target {
            host: host.to_string(),
            port,
            cert: identity.0.to_string(),
            key: identity.1.to_string(),
            pin,
        };
        let shared = watch.shared.clone();
        let closed = watch.close.subscribe();
        std::thread::Builder::new()
            .name("punktfunk-library-watch".into())
            .spawn(move || run(&target, &shared, &closed))?;
        Ok(watch)
    }

    /// A watch no thread feeds: [`Self::open`] starts one on it.
    fn detached(since: u64) -> LibraryWatch {
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                state: State::new(since),
                closed: false,
            }),
            moved: Condvar::new(),
        });
        let (close, _) = tokio::sync::watch::channel(false);
        LibraryWatch {
            shared,
            close,
            delivered: 0,
        }
    }

    /// Waits up to `timeout` for a change. Any number of changes since the last `Changed` give
    /// one: a change that lands while the shell fetches is answered by the next call.
    pub fn next(&mut self, timeout: Duration) -> Next {
        let inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (inner, _) = (self.shared.moved)
            .wait_timeout_while(inner, timeout, |i| {
                i.state.changes == self.delivered && !i.state.unsupported
            })
            .unwrap_or_else(|e| e.into_inner());
        if inner.state.changes != self.delivered {
            self.delivered = inner.state.changes;
            Next::Changed
        } else if inner.state.unsupported {
            Next::Unsupported
        } else {
            Next::Idle
        }
    }

    /// The seq the watch resumes from: a shell that opens another watch on the same host later
    /// passes it as `since`.
    pub fn cursor(&self) -> u64 {
        let inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.state.cursor
    }
}

impl Drop for LibraryWatch {
    /// The thread is left to end on its own: one in a dial ends when the dial does.
    fn drop(&mut self) {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.closed = true;
        self.shared.moved.notify_all();
        drop(inner);
        let _ = self.close.send(true);
    }
}

/// Holds the stream open, and opens it again, until the handle closes or the host refuses.
fn run(target: &Target, shared: &Shared, closed: &tokio::sync::watch::Receiver<bool>) {
    let identity = (target.cert.as_str(), target.key.as_str());
    while !shared.closed() {
        let since = shared.with(|s| s.cursor);
        let path = format!("/api/v1/library/changes?since={since}");
        let opened = mgmt::open_stream(
            &target.host,
            target.port,
            identity,
            target.pin,
            DIAL,
            &path,
            closed,
        );
        let wait = match opened {
            Err(_) => shared.with(State::lost),
            Ok((status, body)) => match shared.with(|s| s.answered(status)) {
                Answer::Stop => return,
                Answer::Retry(wait) => wait,
                Answer::Read => {
                    for frame in crate::sse::frames(std::io::BufReader::new(body)) {
                        shared.with(|s| s.frame(&frame));
                    }
                    shared.with(State::lost)
                }
            },
        };
        if shared.sleep(wait) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(event: &str, id: Option<&str>) -> Frame {
        Frame {
            event: event.into(),
            id: id.map(Into::into),
            data: String::new(),
        }
    }

    #[test]
    fn every_id_moves_the_cursor_and_changes_count() {
        let mut s = State::new(5);
        s.frame(&frame("library.changed", Some("7")));
        s.frame(&frame("live", Some("9")));
        assert_eq!((s.cursor, s.changes), (9, 1), "live is no change");
        s.frame(&frame("dropped", Some("40")));
        assert_eq!((s.cursor, s.changes), (40, 2), "a lost cursor is a change");
        s.frame(&frame("library.changed", None));
        s.frame(&frame("x", Some("not a seq")));
        assert_eq!((s.cursor, s.changes), (40, 3));
    }

    #[test]
    fn waits_double_to_thirty_seconds_and_start_over_after_a_200() {
        let mut s = State::new(0);
        let waits: Vec<u64> = (0..7).map(|_| s.lost().as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30]);
        assert_eq!(s.answered(200), Answer::Read);
        assert_eq!(s.lost(), FIRST_RETRY);
        assert_eq!(s.answered(503), Answer::Retry(Duration::from_secs(2)));
        assert_eq!(s.answered(500), Answer::Retry(Duration::from_secs(4)));
        assert!(!s.unsupported, "a server error is tried again");
    }

    #[test]
    fn a_host_without_the_route_or_this_device_stops_the_watch() {
        for status in [401, 403, 404] {
            let mut s = State::new(0);
            assert_eq!(s.answered(status), Answer::Stop, "{status}");
            assert!(s.unsupported);
        }
    }

    /// Changes heard while the shell fetches are answered once, by the next call.
    #[test]
    fn changes_latch_until_next_answers_them() {
        let mut w = LibraryWatch::detached(3);
        let tick = Duration::from_millis(1);
        assert_eq!(w.next(tick), Next::Idle);
        w.shared
            .with(|s| s.frame(&frame("library.changed", Some("4"))));
        w.shared
            .with(|s| s.frame(&frame("library.changed", Some("5"))));
        assert_eq!(w.next(tick), Next::Changed);
        assert_eq!(w.next(tick), Next::Idle, "two changes, one fetch");
        assert_eq!(w.cursor(), 5);
        w.shared
            .with(|s| s.frame(&frame("library.changed", Some("6"))));
        w.shared.with(|s| s.answered(404));
        assert_eq!(w.next(tick), Next::Changed, "the last change comes first");
        assert_eq!(w.next(tick), Next::Unsupported);
    }

    /// A change heard on another thread wakes a waiting `next` before its timeout.
    #[test]
    fn a_change_wakes_a_waiting_next() {
        let mut w = LibraryWatch::detached(0);
        let shared = w.shared.clone();
        let feeder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            shared.with(|s| s.frame(&frame("library.changed", Some("1"))));
        });
        let started = std::time::Instant::now();
        assert_eq!(w.next(Duration::from_secs(10)), Next::Changed);
        assert!(started.elapsed() < Duration::from_secs(5));
        feeder.join().unwrap();
    }
}
