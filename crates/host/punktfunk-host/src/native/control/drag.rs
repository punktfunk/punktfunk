//! Files dragged out of this host (`design/clipboard-and-file-transfer.md` §9).
//!
//! A device whose pointer leaves the stream with a button held asks what is dragged there
//! ([`DragAsk`]). The covers ([`pf_clipboard::dragout`]) go up over the screens, and the
//! pointer's motion to the place it left goes in after them, never before: only that
//! motion puts a drag over a cover. The drag's files are kept for the device's asks and
//! named in the answer ([`DragFiles`]). The device says how its own drag of them ended
//! ([`DragEnd`]), and the button's release, next on the control stream, then ends the
//! host's drag that way.
//!
//! Whenever the device takes no files, the covers come down again and the same motion
//! goes in once more, so the compositor puts the drag back over the window below it: an
//! ask with no files, the pointer back on the stream, a release with no end named.

use super::*;
use pf_clipboard::dragout::{Covers, Seen};
use punktfunk_core::quic::{DragAsk, DragEnd, DragFiles, DRAG_BACK};

/// Covers that are not up within this long of the ask show no drag.
const MAP_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// A drag enters a cover with the pointer's motion, and its source then writes the file
/// list. A held button that drags nothing sends no word at all: this long after the
/// motion, the answer is no files.
const ANSWER_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

/// The compositor has what the covers were told within this long, or they are gone.
const SETTLE_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// One ask, from its [`DragAsk`] until its covers are gone.
pub(super) struct Drag {
    ask: DragAsk,
    covers: Covers,
    /// The device has its answer.
    answered: bool,
    /// The device named the end of its drag: the button's release ends the host's.
    ended: bool,
    /// When an ask still without an answer is answered with no files.
    by: tokio::time::Instant,
}

impl Drag {
    /// The pointer's motion to where it left the stream.
    fn motion(&self) -> InputEvent {
        InputEvent {
            kind: InputKind::MouseMoveAbs,
            _pad: [self.ask.screen, 0, 0],
            code: 0,
            x: self.ask.x as i32,
            y: self.ask.y as i32,
            flags: (self.ask.width << 16) | self.ask.height,
        }
    }
}

/// What happens to the open ask next. `Some(None)`: its covers are gone. `None`: its time
/// for an answer is up. Never, with no ask open.
pub(super) async fn next(drag: &mut Option<Drag>) -> Option<Option<Seen>> {
    let Some(drag) = drag else {
        return std::future::pending().await;
    };
    let (answered, by) = (drag.answered, drag.by);
    let due = async {
        match answered {
            true => std::future::pending().await,
            false => tokio::time::sleep_until(by).await,
        }
    };
    tokio::select! {
        seen = drag.covers.seen.recv() => Some(seen),
        () = due => None,
    }
}

/// Waits until the compositor has what `covers` were told, or they are gone.
async fn settled(covers: &mut Covers) {
    let settled = async {
        while let Some(seen) = covers.seen.recv().await {
            if seen == Seen::Settled {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(SETTLE_WAIT, settled).await;
}

fn no_files(ask: u32) -> DragFiles {
    DragFiles {
        ask,
        seq: 0,
        count: 0,
    }
}

impl ControlTask {
    /// What answers an ask, while this session's device may take a drag: the host's
    /// setting takes files, and the device holds the Clipboard right and may move the
    /// pointer.
    fn drags(&self) -> Option<pf_clipboard::Drags> {
        let drags = self.task.clip.drags.as_ref()?;
        let moves = punktfunk_core::quic::classify(InputKind::MouseMoveAbs).bit();
        let may = self.task.session_grants.load(Ordering::Relaxed) & moves != 0;
        (may && drags.plane.drags()).then(|| drags.clone())
    }

    async fn inject(&mut self, ev: InputEvent) {
        let task = &self.task;
        offer_edge(
            ev,
            &task.session_grants,
            &task.input_tx,
            &task.counters,
            &mut self.denied,
        )
        .await;
    }

    pub(super) async fn on_drag_ask(&mut self, ask: DragAsk) -> Step {
        self.uncover().await;
        let covers = self.drags().and_then(|drags| (drags.map)().ok());
        let Some(covers) = covers else {
            return self.send(&no_files(ask.ask)).await;
        };
        self.drag = Some(Drag {
            ask,
            covers,
            answered: false,
            ended: false,
            by: tokio::time::Instant::now() + MAP_WAIT,
        });
        Ok(())
    }

    /// [`next`]'s news of the open ask.
    pub(super) async fn on_drag_next(&mut self, next: Option<Option<Seen>>) -> Step {
        let Some(drag) = self.drag.as_mut() else {
            return Ok(());
        };
        match next {
            Some(Some(Seen::Mapped)) => {
                drag.by = tokio::time::Instant::now() + ANSWER_WAIT;
                let motion = drag.motion();
                self.inject(motion).await;
                Ok(())
            }
            Some(Some(Seen::Files(list))) if !drag.answered => {
                let ask = drag.ask.ask;
                let copied = pf_clipboard::copies::named(&list);
                let count = u32::try_from(copied.len()).unwrap_or(u32::MAX);
                let Some(drags) = self.drags().filter(|_| count > 0) else {
                    return self.answer_no_files().await;
                };
                let seq = drags.plane.keep_dragged(copied);
                if let Some(drag) = self.drag.as_mut() {
                    drag.answered = true;
                }
                self.send(&DragFiles { ask, seq, count }).await
            }
            Some(Some(_)) => Ok(()),
            // The covers are gone by themselves: no layer shell, or the drag is over.
            Some(None) => {
                let Some(drag) = self.drag.take() else {
                    return Ok(());
                };
                if !drag.ended {
                    self.inject(drag.motion()).await;
                }
                match drag.answered {
                    true => Ok(()),
                    false => self.send(&no_files(drag.ask.ask)).await,
                }
            }
            None => self.answer_no_files().await,
        }
    }

    /// Answers the open ask with no files and gives the drag back.
    async fn answer_no_files(&mut self) -> Step {
        let Some(ask) = self.drag.as_ref().map(|drag| drag.ask.ask) else {
            return Ok(());
        };
        self.uncover().await;
        self.send(&no_files(ask)).await
    }

    pub(super) async fn on_drag_end(&mut self, end: DragEnd) -> Step {
        let drag = self.drag.as_mut();
        let Some(drag) = drag.filter(|drag| drag.ask.ask == end.ask && !drag.ended) else {
            return Ok(());
        };
        if end.end == DRAG_BACK || !drag.answered {
            self.uncover().await;
            return Ok(());
        }
        drag.ended = true;
        drag.covers.end(end.end);
        // The release is next on this stream: the compositor has the end before it.
        settled(&mut drag.covers).await;
        Ok(())
    }

    /// The button is released. With no end named, the host's drag gets the release as if
    /// nobody had asked.
    pub(super) async fn on_drag_release(&mut self) -> Step {
        match self.drag.as_ref().map(|drag| (drag.ended, drag.answered)) {
            Some((false, false)) => self.answer_no_files().await,
            Some((false, true)) => {
                self.uncover().await;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Takes the covers down while the host's drag may still be in flight, then lets the
    /// pointer's motion through again. Covers whose end the device named come down alone.
    async fn uncover(&mut self) {
        let Some(mut drag) = self.drag.take() else {
            return;
        };
        if drag.ended {
            return;
        }
        drag.covers.end(DRAG_BACK);
        settled(&mut drag.covers).await;
        let motion = drag.motion();
        drop(drag);
        self.inject(motion).await;
    }
}
