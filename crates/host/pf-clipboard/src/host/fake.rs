//! A clipboard in memory, for the coordinator's tests.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::{ClipEvent, WIRE_FILES, WIRE_TEXT};

/// One compositor's clipboard: what a host app copied there, and what the session put on it.
#[derive(Default)]
pub struct Board {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    copied: Vec<u8>,
    /// The copy is files, and `copied` their `text/uri-list`.
    files: bool,
    events: Option<UnboundedSender<ClipEvent>>,
    offer: Option<String>,
    offers: Vec<String>,
    hangs: bool,
    dropped: bool,
}

impl Board {
    /// A clipboard a host app copied `text` to; empty text is an empty clipboard.
    pub(crate) fn holding(text: &[u8]) -> Arc<Board> {
        Arc::new(Board {
            state: Mutex::new(State {
                copied: text.to_vec(),
                ..State::default()
            }),
        })
    }

    /// A clipboard a file manager copied `paths` to.
    pub(crate) fn holding_files(paths: &[std::path::PathBuf]) -> Arc<Board> {
        Arc::new(Board {
            state: Mutex::new(State {
                copied: pf_filemount::uri_list(paths).into_bytes(),
                files: true,
                ..State::default()
            }),
        })
    }

    /// Simulate a host app copying `text` onto the clipboard.
    pub(crate) fn copy_text(&self, text: &[u8]) {
        let mut s = self.state.lock().unwrap();
        s.copied = text.to_vec();
        s.files = false;
        s.offer = None;
        let mimes = (!text.is_empty())
            .then(|| WIRE_TEXT.to_string())
            .into_iter()
            .collect();
        if let Some(events) = &s.events {
            let _ = events.send(ClipEvent::Selection { mimes });
        }
    }

    /// Simulate a host app pasting `mime` from the client's active offer.
    pub(crate) async fn paste(&self, mime: &str) -> Vec<u8> {
        let events = self
            .state
            .lock()
            .unwrap()
            .events
            .clone()
            .expect("the board is open");
        #[cfg(target_os = "linux")]
        {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let _ = events.send(ClipEvent::Paste {
                mime: mime.to_string(),
                responder: super::PasteResponder::Channel(tx),
            });
            rx.await.expect("paste responder answered")
        }
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = events.send(ClipEvent::Paste {
                mime: mime.to_string(),
                responder: super::PasteResponder::Sync(tx),
            });
            tokio::task::spawn_blocking(move || rx.recv().expect("paste responder answered"))
                .await
                .expect("paste join")
        }
    }

    /// The compositor ends.
    pub(crate) fn close(&self) {
        let events = self.state.lock().unwrap().events.take();
        let _ = events.expect("the board is open").send(ClipEvent::Closed);
    }

    /// The compositor stops answering, or answers again.
    pub(crate) fn hang(&self, on: bool) {
        self.state.lock().unwrap().hangs = on;
    }

    /// Every first mime the client's offers brought here.
    pub(crate) fn offers(&self) -> Vec<String> {
        self.state.lock().unwrap().offers.clone()
    }

    pub(crate) async fn wait_offer(&self, want: Option<&str>) {
        self.wait(|s| s.offer.as_deref() == want).await;
    }

    pub(crate) async fn wait_dropped(&self) {
        self.wait(|s| s.dropped).await;
    }

    async fn wait(&self, pred: impl Fn(&State) -> bool) {
        for _ in 0..500 {
            if pred(&self.state.lock().unwrap()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the board did not change in five seconds");
    }
}

pub struct FakeClipboard(Arc<Board>);

impl FakeClipboard {
    /// `board` as a session opens it: what it holds is its first event. `None` opens nothing.
    pub(crate) fn open(
        board: Option<Arc<Board>>,
    ) -> anyhow::Result<(FakeClipboard, UnboundedReceiver<ClipEvent>)> {
        let board = board.ok_or_else(|| anyhow::anyhow!("no clipboard here"))?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let clip = FakeClipboard(board);
        let mimes = clip.current_wire_mimes();
        if !mimes.is_empty() {
            let _ = tx.send(ClipEvent::Selection { mimes });
        }
        clip.0.state.lock().unwrap().events = Some(tx);
        Ok((clip, rx))
    }

    pub(super) fn current_wire_mimes(&self) -> Vec<String> {
        let s = self.0.state.lock().unwrap();
        let held = !s.copied.is_empty();
        let kind = if s.files { WIRE_FILES } else { WIRE_TEXT };
        held.then(|| kind.to_string()).into_iter().collect()
    }

    pub(super) fn set_offer(&self, mimes: &[String]) -> anyhow::Result<()> {
        let mut s = self.0.state.lock().unwrap();
        s.offer = Some(mimes[0].clone());
        s.offers.push(mimes[0].clone());
        Ok(())
    }

    /// Blocks while the board hangs, ten seconds at most so a failed test still ends.
    pub(super) fn clear_offer(&self) -> anyhow::Result<()> {
        for _ in 0..1000 {
            if !self.0.state.lock().unwrap().hangs {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.0.state.lock().unwrap().offer = None;
        Ok(())
    }

    pub(super) fn read_current(&self) -> anyhow::Result<Vec<u8>> {
        Ok(self.0.state.lock().unwrap().copied.clone())
    }
}

impl Drop for FakeClipboard {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().dropped = true;
    }
}
