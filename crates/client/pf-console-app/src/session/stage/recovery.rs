//! What the stage does when a picture cannot be trusted: which access units reach the decoder
//! after a loss, and the play-error policy.
//!
//! Core owns the rest of a loss. The pump reports each AU's arrival to it
//! (`NativeClient::recovery_on_au`), which returns the gap this module reads, asks the host to
//! repair the lost range and asks again with a keyframe if no restart comes. This module decides
//! what the decoder is fed until one does, by the decoder's class (`reanchor::AuAdmission`), and
//! what the pump reports of each picture the decoder took ([`decoded`]).

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use punktfunk_core::client::Decoded;
use punktfunk_core::packet::FLAG_SOF;
use punktfunk_core::reanchor::{AnchorEvidence, AuAdmission, LocalRecovery, Resume};

use crate::core::media::{NotReady, VideoSink, VideoSinkCaps};
use crate::session::StreamStats;

use super::{FrameFlags, SinkResult};

/// What [`Recovery::gate`] decided about this frame.
pub(super) enum HoldGate {
    /// Feed it.
    Feed,
    /// Feed it across a hole in the stream: a loss ends here. The timeline just jumped, so the
    /// caller re-anchors its mapping before feeding.
    Resume,
    /// Keep it off the decoder, and report this instead.
    Skip(SinkResult),
}

/// Which access units the decoder takes after a loss, and how long the picture stood still for it.
pub(super) struct Recovery {
    stats: Arc<StreamStats>,
    /// Core's receiver rule. A console decoder shows every picture it decodes, so a withheld AU is
    /// the only freeze there is: the screen keeps the last picture fed.
    rule: AuAdmission,
    /// The AU whose later pieces are withheld with its head.
    skipping: Option<u32>,
    /// The decoder refused an AU: the ones behind it may name it, so the next head counts as a gap.
    decoder_lost: bool,
    /// `Some` for exactly as long as AUs are withheld.
    hold_started: Option<Instant>,
    /// Holds BEGUN and total time held, both session totals the heartbeat differences. The live
    /// `holding` flag is a snapshot and cannot see a hold that started and ended between two
    /// heartbeats — which is exactly the shape a stutter report is about.
    holds: u64,
    held: Duration,
}

impl Recovery {
    pub(super) fn new(stats: Arc<StreamStats>) -> Self {
        // The stats outlive a decoder reload; a hold the old stage never lifted is not this one's.
        stats.holding.store(false, Ordering::Relaxed);
        Self {
            stats,
            rule: AuAdmission::default(),
            skipping: None,
            decoder_lost: false,
            hold_started: None,
            holds: 0,
            held: Duration::ZERO,
        }
    }

    pub(super) fn holding(&self) -> bool {
        self.hold_started.is_some()
    }

    fn begin_hold(&mut self) {
        self.stats.holding.store(true, Ordering::Relaxed);
        if self.hold_started.is_none() {
            self.hold_started = Some(Instant::now());
            self.holds += 1;
        }
    }

    pub(super) fn hold_totals(&self) -> (u64, Duration) {
        // A hold still running counts its time so far, or a long one would read as zero until it
        // lifted.
        let running = self.hold_started.map_or(Duration::ZERO, |t| t.elapsed());
        (self.holds, self.held + running)
    }

    /// Run before every feed. After a loss each AU is withheld until one the decoder restarts on:
    /// an IDR, the host's anchor, or on a lenient decoder a wave's start. A strict decoder keeps
    /// a wave off and asks for a keyframe: it would show the sweep with the picture half damaged.
    /// An intra-only decoder restarts on every AU. No flush on the way in: the queue holds good
    /// frames, and a flush can cost a decoder's audio plane.
    pub(super) fn gate(&mut self, flags: &FrameFlags, caps: VideoSinkCaps) -> HoldGate {
        if !flags.head {
            return if self.skipping == Some(flags.index) {
                HoldGate::Skip(SinkResult::Held)
            } else {
                HoldGate::Feed
            };
        }
        let gap = flags
            .gap
            .max(u32::from(std::mem::take(&mut self.decoder_lost)));
        let wire = if caps.intra_only {
            flags.wire | u32::from(FLAG_SOF)
        } else {
            flags.wire
        };
        let step = self
            .rule
            .note(flags.index, gap, wire, caps.decoder_class, None);
        self.skipping = step.withhold.then_some(flags.index);
        if step.withhold {
            if !self.holding() {
                tracing::warn!("loss (frame {}) — freezing", flags.index);
            }
            self.begin_hold();
            return HoldGate::Skip(if step.ask_keyframe {
                SinkResult::NeedKeyframe
            } else {
                SinkResult::Held
            });
        }
        if let Some(started) = self.hold_started.take() {
            let held = started.elapsed();
            tracing::info!(
                "resuming on {} after {:.0}ms, {} frame(s) withheld (frame {})",
                match step.ended.map(|e| e.by) {
                    Some(Resume::Idr) => "an IDR",
                    Some(Resume::Anchor) => "the anchor",
                    Some(Resume::WaveStart | Resume::Concealed) | None => "a decodable frame",
                },
                held.as_secs_f32() * 1000.0,
                step.ended.map_or(0, |e| e.withheld),
                flags.index,
            );
            self.stats.holding.store(false, Ordering::Relaxed);
            self.held += held;
        }
        if gap > 0 || step.ended.is_some() {
            HoldGate::Resume
        } else {
            HoldGate::Feed
        }
    }

    /// The decoder refused `flags`' AU. The caller asks for a keyframe; core spaces the asks.
    pub(super) fn on_play_error(
        &mut self,
        e: &anyhow::Error,
        flags: &FrameFlags,
        base_ns: u64,
        sink: &dyn VideoSink,
        caps: VideoSinkCaps,
    ) {
        tracing::warn!(
            "{} error (frame {}, pts {:.2}ms): {e:#}",
            sink.name(),
            flags.index,
            base_ns as f64 / 1e6,
        );
        // A decoder still opening (NotReady) gets neither loss response: a flush against it can
        // silence its audio plane for the session, and at frame 0 there is no picture to hold.
        // A real decode error loses this AU to the decoder: the AUs behind it are withheld like
        // the ones behind a network loss, until one it can restart on.
        if e.downcast_ref::<NotReady>().is_none() {
            if caps.flush {
                let _ = sink.flush();
            }
            self.decoder_lost = true;
            self.begin_hold();
        }
    }
}

/// What the pump hands core (`NativeClient::recovery_on_decoded`) once the decoder took a whole
/// AU with these wire flags. Core lifts its freeze on a restart and tells the host it landed. A
/// console decoder keeps no reference ledger, recovery SEI or decode order of its own; an
/// intra-only one decodes every picture as a keyframe.
pub(super) fn decoded(wire: u32, caps: VideoSinkCaps) -> Decoded {
    Decoded {
        flags: wire,
        keyframe: caps.intra_only,
        evidence: AnchorEvidence::Unavailable,
        local: LocalRecovery::NONE,
        decode_order: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::packet::{USER_FLAG_RECOVERY_ANCHOR, USER_FLAG_RECOVERY_POINT};
    use punktfunk_core::reanchor::DecoderClass;

    const P: u32 = 0;
    const IDR: u32 = FLAG_SOF as u32;
    const ANCHOR: u32 = USER_FLAG_RECOVERY_ANCHOR;
    const WAVE: u32 = USER_FLAG_RECOVERY_POINT;
    const STRICT: VideoSinkCaps = VideoSinkCaps::FEED_ONLY;

    /// What one AU's head came to.
    #[derive(Debug, PartialEq, Eq)]
    enum Seen {
        Fed,
        Resumed,
        Held,
        Asked,
    }

    fn head(index: u32, wire: u32, gap: u32) -> FrameFlags {
        FrameFlags {
            wire,
            gap,
            head: true,
            index,
            partial: false,
        }
    }

    fn seen(gate: HoldGate) -> Seen {
        match gate {
            HoldGate::Feed => Seen::Fed,
            HoldGate::Resume => Seen::Resumed,
            HoldGate::Skip(SinkResult::Held) => Seen::Held,
            HoldGate::Skip(SinkResult::NeedKeyframe) => Seen::Asked,
            HoldGate::Skip(_) => panic!("the gate answers held or asked"),
        }
    }

    /// Each `(wire flags, gap)` head in order, through one recovery on `caps`.
    fn run(caps: VideoSinkCaps, heads: &[(u32, u32)]) -> Vec<Seen> {
        let mut r = Recovery::new(Arc::default());
        (0u32..)
            .zip(heads)
            .map(|(index, &(wire, gap))| seen(r.gate(&head(index, wire, gap), caps)))
            .collect()
    }

    /// The host repairs a loss it was told of (core sends the lost range): the stage withholds
    /// and waits for the answer, an anchor or a keyframe, without asking for one itself.
    #[test]
    fn a_loss_under_a_strict_decoder_asks_no_keyframe_of_its_own() {
        use Seen::*;
        assert_eq!(
            run(STRICT, &[(P, 0), (P, 2), (P, 0), (P, 0)]),
            [Fed, Held, Held, Held]
        );
    }

    #[test]
    fn the_hold_lifts_on_an_idr_or_the_hosts_anchor() {
        use Seen::*;
        for restart in [IDR, ANCHOR] {
            assert_eq!(
                run(STRICT, &[(P, 1), (P, 0), (restart, 0), (P, 0)]),
                [Held, Held, Resumed, Fed],
                "restart flags {restart:#x}"
            );
        }
    }

    /// Core asks again if no restart comes; the stage keeps no timer of its own.
    #[test]
    fn a_long_hold_asks_nothing_on_a_timer() {
        let mut r = Recovery::new(Arc::default());
        let _ = r.gate(&head(1, P, 1), STRICT);
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(seen(r.gate(&head(2, P, 0), STRICT)), Seen::Held);
    }

    /// A strict decoder would show the wave's sweep over a damaged picture: it keeps the wave off
    /// and asks for a keyframe. A lenient one restarts on the wave's start.
    #[test]
    fn a_wave_start_restarts_only_a_lenient_decoder() {
        use Seen::*;
        let wave = [(P, 1), (WAVE, 0), (P, 0), (IDR, 0)];
        assert_eq!(run(STRICT, &wave), [Held, Asked, Asked, Resumed]);
        let lenient = VideoSinkCaps {
            decoder_class: DecoderClass::Lenient,
            ..STRICT
        };
        assert_eq!(run(lenient, &wave), [Held, Resumed, Fed, Fed]);
    }

    /// An intra-only decoder restarts on every AU: a loss only re-anchors the timeline.
    #[test]
    fn an_intra_only_decoder_takes_every_au_after_a_loss() {
        use Seen::*;
        let intra = VideoSinkCaps {
            intra_only: true,
            ..STRICT
        };
        assert_eq!(run(intra, &[(P, 0), (P, 3), (P, 0)]), [Fed, Resumed, Fed]);
    }

    #[test]
    fn the_later_pieces_of_a_withheld_au_stay_off_the_decoder() {
        let mut r = Recovery::new(Arc::default());
        assert_eq!(seen(r.gate(&head(5, P, 1), STRICT)), Seen::Held);
        let later = FrameFlags {
            head: false,
            ..head(5, P, 0)
        };
        assert_eq!(seen(r.gate(&later, STRICT)), Seen::Held);
        let other = FrameFlags {
            head: false,
            ..head(6, P, 0)
        };
        assert_eq!(seen(r.gate(&other, STRICT)), Seen::Fed);
    }

    /// A refused AU is lost to the decoder: the AUs behind it wait for a restart. A decoder still
    /// opening refused nothing it held.
    #[test]
    fn a_decode_error_holds_until_a_restart() {
        let sink = Closed;
        let mut r = Recovery::new(Arc::default());
        r.on_play_error(&NotReady.into(), &head(1, P, 0), 0, &sink, STRICT);
        assert!(!r.holding(), "a decoder still opening holds nothing");
        assert_eq!(seen(r.gate(&head(2, P, 0), STRICT)), Seen::Fed);

        r.on_play_error(&anyhow::anyhow!("decode"), &head(3, P, 0), 0, &sink, STRICT);
        assert!(r.holding());
        assert_eq!(seen(r.gate(&head(4, P, 0), STRICT)), Seen::Held);
        assert_eq!(seen(r.gate(&head(5, ANCHOR, 0), STRICT)), Seen::Resumed);
        assert!(!r.holding());
        assert_eq!(r.hold_totals().0, 1, "one hold begun");
    }

    /// Core hears of every picture the decoder took, so a restart lifts its freeze and reaches
    /// the host as an acknowledgement. An intra-only picture restarts decoding by itself.
    #[test]
    fn a_taken_au_is_reported_for_core_to_acknowledge() {
        let idr = decoded(IDR, STRICT);
        assert_eq!((idr.flags, idr.keyframe), (IDR, false));
        assert_eq!(idr.evidence, AnchorEvidence::Unavailable);
        let intra = VideoSinkCaps {
            intra_only: true,
            ..STRICT
        };
        assert!(decoded(P, intra).keyframe);
    }

    struct Closed;

    impl VideoSink for Closed {
        fn name(&self) -> &'static str {
            "closed"
        }
        fn caps(&self) -> VideoSinkCaps {
            STRICT
        }
        fn feed(&self, _: &[u8], _: u64, _: crate::core::media::FeedFlags) -> anyhow::Result<()> {
            anyhow::bail!("closed")
        }
    }
}
