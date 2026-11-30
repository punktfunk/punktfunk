//! One session's stylus: [`PenTracker`] diffs batches into transitions on a lazily
//! created [`VirtualPen`]. No ink, no device; the tablet dies with the session, and while
//! another user's session holds the desk ([`crate::inject::desk_is_ours`]).
//! Both planes feed it; the stroke timeout is the native plane's own.

use crate::inject::pen::VirtualPen;
use punktfunk_core::quic::{PenBatch, PenTracker, PenTransition};

#[derive(Default)]
pub(crate) struct PenSink {
    tracker: PenTracker,
    dev: Option<VirtualPen>,
    /// Create failed once: never retry at 240 Hz. The tracker still consumes batches
    /// so its state stays coherent.
    create_failed: bool,
    /// Reused transition buffer (a batch yields a few).
    out: Vec<PenTransition>,
    /// A native session whose Welcome left out `HOST_CAP_PEN`: batches drop, no tablet is built.
    withheld: bool,
}

impl PenSink {
    /// A native session's sink; `offered` is its Welcome's `HOST_CAP_PEN`.
    pub(crate) fn new(offered: bool) -> PenSink {
        PenSink {
            withheld: !offered,
            ..PenSink::default()
        }
    }

    /// Builds the tablet on the first batch, unless withheld, then presents its transitions.
    /// While the desk is another user's, the tablet goes and the pen lifts; a pen still in
    /// range enters again on a new tablet once the desk is ours.
    pub(crate) fn apply(&mut self, batch: &PenBatch) {
        if self.withheld {
            return;
        }
        if !crate::inject::desk_is_ours() {
            self.dev = None;
            self.force_release();
            return;
        }
        if self.dev.is_none() && !self.create_failed {
            match VirtualPen::create() {
                Ok(d) => self.dev = Some(d),
                Err(e) => {
                    // The pen cap was advertised from the same probe; permissions can
                    // still change between then and first ink.
                    self.create_failed = true;
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        "pen: virtual tablet creation failed — dropping pen input this session"
                    );
                }
            }
        }
        self.out.clear();
        self.tracker.apply(batch, &mut self.out);
        self.flush();
    }

    /// Lift buttons, then tip, then proximity.
    pub(crate) fn force_release(&mut self) {
        self.out.clear();
        self.tracker.force_release(&mut self.out);
        self.flush();
    }

    pub(crate) fn active(&self) -> bool {
        self.tracker.is_active()
    }

    fn flush(&mut self) {
        if let Some(dev) = self.dev.as_mut() {
            dev.apply_batch(&self.out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::quic::{PenSample, PEN_IN_RANGE, PEN_TOUCHING};

    #[test]
    fn a_session_that_offered_no_pen_builds_no_tablet() {
        let mut s = PenSink::new(false);
        let tip = PenSample {
            state: PEN_IN_RANGE | PEN_TOUCHING,
            ..Default::default()
        };
        s.apply(&PenBatch::new(0, &[tip]));
        assert!(s.dev.is_none() && !s.create_failed, "no create was tried");
        assert!(!s.active(), "the batch drops");
    }
}
