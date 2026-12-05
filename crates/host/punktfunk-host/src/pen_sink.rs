//! One session's stylus: [`PenTracker`] diffs batches into transitions on a lazily
//! created [`VirtualPen`]. No ink, no device. The pen lifts before its tablet goes: at session
//! end, and while another user's session holds the desk ([`crate::inject::desk_is_ours`]).
//! Both planes feed it; the stroke timeout is the native plane's own. On Linux each new tablet,
//! and each new capture bring-up, pins the tablet to the streamed head where the compositor
//! maps tablets.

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
    /// The aim generation the tablet was last pinned for.
    #[cfg(target_os = "linux")]
    pinned: Option<u64>,
}

impl PenSink {
    /// A native session's sink; `offered` is its Welcome's `HOST_CAP_PEN`.
    pub(crate) fn new(offered: bool) -> PenSink {
        PenSink {
            tracker: PenTracker::default(),
            dev: None,
            create_failed: false,
            out: Vec::new(),
            withheld: !offered,
            #[cfg(target_os = "linux")]
            pinned: None,
        }
    }

    /// Builds the tablet on the first batch, unless withheld, then presents its transitions.
    /// While the desk is another user's, the pen lifts, the tablet goes and the tracker starts
    /// over, so its seq gate cannot hold back the client's later batches. A pen still in range
    /// enters again on a new tablet once the desk is ours.
    pub(crate) fn apply(&mut self, batch: &PenBatch) {
        if self.withheld {
            return;
        }
        if !crate::inject::desk_is_ours() {
            self.force_release();
            self.dev = None;
            self.tracker = PenTracker::default();
            #[cfg(target_os = "linux")]
            {
                self.pinned = None;
            }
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
        #[cfg(target_os = "linux")]
        self.pin();
        self.out.clear();
        self.tracker.apply(batch, &mut self.out);
        self.flush();
    }

    /// Pins the tablet to the streamed head once per tablet and capture bring-up.
    #[cfg(target_os = "linux")]
    fn pin(&mut self) {
        use crate::inject::pen::{PEN_NAME, PEN_PRODUCT, PEN_VENDOR};
        let Some(dev) = &self.dev else { return };
        let generation = crate::inject::aim_generation();
        if self.pinned != Some(generation) {
            self.pinned = Some(generation);
            let tablet = crate::vdisplay::TabletIdentity {
                vendor: PEN_VENDOR,
                product: PEN_PRODUCT,
                name: PEN_NAME,
                node: dev.event_node(),
            };
            crate::vdisplay::pin_tablet_to_streamed_head(tablet, crate::inject::stream_output);
        }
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

    /// Opens the seq gate of an idle sink: the next batch applies whatever its `seq`. A sink
    /// that took a batch since the grant returned already follows the client.
    pub(crate) fn restart(&mut self) {
        if !self.active() {
            self.tracker = PenTracker::default();
        }
    }

    fn flush(&mut self) {
        if let Some(dev) = self.dev.as_mut() {
            dev.apply_batch(&self.out);
        }
    }
}

impl Drop for PenSink {
    /// The pen lifts on its tablet before the tablet goes.
    fn drop(&mut self) {
        self.force_release();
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

    /// A pen in range keeps its stroke through a restart. Once lifted, a restart lets a batch
    /// from half the seq space ahead through.
    #[test]
    fn a_restart_opens_the_seq_gate_of_an_idle_pen() {
        let mut s = PenSink::new(false);
        let mut out = Vec::new();
        let hover = PenSample {
            state: PEN_IN_RANGE,
            ..Default::default()
        };
        s.tracker.apply(&PenBatch::new(10, &[hover]), &mut out);
        s.restart();
        assert!(s.active(), "a pen in range keeps its stroke");
        s.force_release();
        s.restart();
        let ahead = PenBatch::new(10u16.wrapping_add(0x8000), &[hover]);
        s.tracker.apply(&ahead, &mut out);
        assert!(s.active(), "the batch applies");
    }
}
