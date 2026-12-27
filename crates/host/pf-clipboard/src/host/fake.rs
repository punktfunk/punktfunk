//! A clipboard in memory, for the coordinator's tests.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::{ClipEvent, WIRE_FILES, WIRE_TEXT};

/// One compositor's clipboard: what a host app copied there, and what the session put on it.
#[derive(Default)]
pub struct Board {
    copied: Vec<u8>,
    /// The copy is files, and `copied` their `text/uri-list`.
    files: bool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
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
            copied: text.to_vec(),
            ..Board::default()
        })
    }

    /// A clipboard a file manager copied `paths` to.
    pub(crate) fn holding_files(paths: &[std::path::PathBuf]) -> Arc<Board> {
        Arc::new(Board {
            copied: pf_filemount::uri_list(paths).into_bytes(),
            files: true,
            ..Board::default()
        })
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
        let held = !self.0.copied.is_empty();
        let kind = if self.0.files { WIRE_FILES } else { WIRE_TEXT };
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
        Ok(self.0.copied.clone())
    }
}

impl Drop for FakeClipboard {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().dropped = true;
    }
}
