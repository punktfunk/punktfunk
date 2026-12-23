//! The client's feedback datagrams ([`FeedbackOut`]): the number each report window and each
//! recovery ask goes out under, when an open ask repeats and what answers it, and which decoded
//! frames the client acknowledges.
//!
//! It takes the frames and the clock from its caller and hands back a [`Feedback`] to send, so
//! it works over any transport and builds without the `quic` feature.

use crate::quic::v2::dgram::Feedback;
use std::time::{Duration, Instant};

/// `a` is ahead of `b` in half-space wrap order.
pub(crate) fn ahead_of(a: u32, b: u32) -> bool {
    a != b && a.wrapping_sub(b) < u32::MAX / 2
}

/// The frames the decoder took clean, in its order: an IDR, an anchor, a wave's close after an
/// unbroken sweep, or the frame right after a clean one. The newest and the sixteen before it
/// ride [`Feedback::acked`]; the host keeps one of these resident as the next loss's anchor.
/// On a decoder no wave heals, a wave's close is no clean frame.
#[derive(Default)]
struct AckChain {
    prev: Option<u32>,
    clean: bool,
    /// Every frame since a wave's start followed the one before it.
    sweep: bool,
    /// No wave heals this decoder ([`FeedbackOut::no_wave`]).
    no_wave: bool,
    last: Option<u32>,
    mask: u16,
    /// The frame that restarted the chain under the freeze. The lift acknowledges it.
    restart: Option<u32>,
}

impl AckChain {
    /// Fold one whole AU as the decoder takes it; `Some` when it decodes clean. The flags
    /// say what a frame leans on, not that the decoder could use it. A frame taken while
    /// the freeze is up (`held`), or one that ends a gap, is not acknowledged here, and no
    /// later acknowledgement vouches for it. The first one that restarts the chain waits
    /// for its own picture ([`Self::lifted`]). A loss leaves the pictures before it in the
    /// decoder, so their acknowledgements stand. A freeze on an unbroken chain is the
    /// decoder's own, so it forgets them.
    fn decoded(&mut self, index: u32, flags: u32, held: bool) -> Option<(u32, u16)> {
        if self.prev.is_some_and(|p| !ahead_of(index, p)) {
            return None;
        }
        let follows = self.prev.is_some_and(|p| p.wrapping_add(1) == index);
        self.prev = Some(index);
        use crate::packet::{USER_FLAG_RECOVERY_CLOSE as CLOSE, USER_FLAG_RECOVERY_POINT as POINT};
        let healed = flags & CLOSE != 0 && follows && self.sweep && !self.no_wave;
        self.sweep = if flags & POINT != 0 {
            flags & CLOSE == 0
        } else {
            follows && self.sweep
        };
        let fresh = flags
            & (u32::from(crate::packet::FLAG_SOF) | crate::packet::USER_FLAG_RECOVERY_ANCHOR)
            != 0;
        self.clean = fresh || healed || (follows && self.clean);
        let restart = self.restart.take();
        if !self.clean {
            return None;
        }
        if held || !follows {
            if fresh || healed {
                self.restart = restart.or(Some(index));
            } else if restart.is_none() {
                self.last = None;
            } else {
                self.restart = restart;
            }
            return None;
        }
        Some(self.ack(index))
    }

    /// An IDR or an anchor came out of the decoder under the freeze, `clean` when it lifted
    /// it. Decodes come in order, so it is the restart waiting here: acknowledged, or
    /// forgotten when the decoder could not use it. `None` when there is none, or a newer
    /// frame was acknowledged first.
    fn lifted(&mut self, clean: bool) -> Option<(u32, u16)> {
        let index = self.restart.take()?;
        if !clean || self.last.is_some_and(|l| !ahead_of(index, l)) {
            return None;
        }
        Some(self.ack(index))
    }

    /// Acknowledge `index`. The mask keeps the frames acknowledged up to sixteen before it;
    /// the ones a loss or the freeze skipped stay unset.
    fn ack(&mut self, index: u32) -> (u32, u16) {
        self.mask = match self.last.map(|l| index.wrapping_sub(l)) {
            Some(d @ 1..=16) => ((u32::from(self.mask) << d) | 1 << (d - 1)) as u16,
            _ => 0,
        };
        self.last = Some(index);
        (index, self.mask)
    }
}

/// How long an unanswered ask repeats. The answer costs a round trip and an encode; past
/// this the decoder's own backstop asks again under a new number.
const ASK_GIVE_UP: Duration = Duration::from_millis(500);

/// The client's feedback datagrams: a window number per report, an ask number per recovery
/// ask. Every datagram carries the levels: the last closed window with its fields, the link
/// rate and the shape, so a lost report reaches the host with the next ack or ask copy. An
/// ask repeats a frame interval apart until the frame that answers it arrives. A host acts
/// on each window and ask number once however many copies arrive.
pub struct FeedbackOut {
    /// The last closed window: its number (`0` before the first) and fields.
    report: Feedback,
    ask: u16,
    open: Option<OpenAsk>,
    link_kbps: u32,
    /// The shape every datagram asks for (`Feedback::shape`).
    shape: u8,
    /// The newest frame handed on. An answer is a frame after the one the ask saw.
    newest: Option<u32>,
    interval: Duration,
    acks: AckChain,
}

impl Default for FeedbackOut {
    fn default() -> Self {
        FeedbackOut {
            report: Feedback::default(),
            ask: 0,
            open: None,
            link_kbps: 0,
            shape: 0,
            newest: None,
            interval: Duration::from_micros(1_000_000 / 60),
            acks: AckChain::default(),
        }
    }
}

struct OpenAsk {
    invalidate: Option<(u32, u32)>,
    keyframe: bool,
    nack: Option<crate::quic::v2::dgram::Nack>,
    /// The newest frame when the ask went out.
    after: Option<u32>,
    next: Instant,
    until: Instant,
}

impl FeedbackOut {
    /// The stream's refresh: an open ask repeats once per frame.
    pub fn set_refresh(&mut self, hz: u32) {
        self.interval = Duration::from_micros(1_000_000 / u64::from(hz.clamp(30, 240)));
    }

    /// One report window, numbered: `report` holds only the window's fields. It is the level
    /// every datagram carries until the next window closes.
    pub fn window(&mut self, report: Feedback) -> Feedback {
        self.report = Feedback {
            window: self.report.window.wrapping_add(1).max(1),
            ..report
        };
        self.stamp()
    }

    /// The link rate, a level every datagram carries. `Some` when it changed: one datagram
    /// tells the host at once.
    pub fn link(&mut self, kbps: u32) -> Option<Feedback> {
        (self.link_kbps != kbps).then(|| {
            self.link_kbps = kbps;
            self.stamp()
        })
    }

    /// The shape the client asks for, a level the next datagram carries.
    pub fn shape(&mut self, shape: u8) {
        self.shape = shape;
    }

    /// Whether no wave heals the decoder in use ([`Feedback::no_wave`]): a level every
    /// datagram carries, and a wave's close then confirms nothing.
    pub fn no_wave(&mut self, no_wave: bool) {
        self.acks.no_wave = no_wave;
    }

    /// A new ask under a new number. It replaces the open one.
    pub fn ask(
        &mut self,
        invalidate: Option<(u32, u32)>,
        keyframe: bool,
        now: Instant,
    ) -> Feedback {
        self.open(invalidate, keyframe, None, now)
    }

    /// Shards of one frame to send again, as a new ask. Only that frame arriving whole
    /// answers it.
    pub fn nack(&mut self, nack: crate::quic::v2::dgram::Nack, now: Instant) -> Feedback {
        self.open(None, false, Some(nack), now)
    }

    fn open(
        &mut self,
        invalidate: Option<(u32, u32)>,
        keyframe: bool,
        nack: Option<crate::quic::v2::dgram::Nack>,
        now: Instant,
    ) -> Feedback {
        self.ask = self.ask.wrapping_add(1).max(1);
        self.open = Some(OpenAsk {
            invalidate,
            keyframe,
            nack,
            after: self.newest,
            next: now + self.interval,
            until: now + ASK_GIVE_UP,
        });
        self.stamp()
    }

    /// A frame was handed on. A keyframe answers any ask; a recovery anchor or point
    /// answers an RFI. Either only when it came after the ask.
    pub fn on_frame(&mut self, index: u32, flags: u32) {
        if self.newest.is_none_or(|n| ahead_of(index, n)) {
            self.newest = Some(index);
        }
        let Some(o) = &self.open else { return };
        if let Some(n) = o.nack {
            if index == n.frame {
                self.open = None;
            }
            return;
        }
        let key = flags & u32::from(crate::packet::FLAG_SOF) != 0;
        let anchor = flags
            & (crate::packet::USER_FLAG_RECOVERY_ANCHOR | crate::packet::USER_FLAG_RECOVERY_POINT)
            != 0;
        let after = o.after.is_none_or(|a| ahead_of(index, a));
        if after && (key || (anchor && !o.keyframe)) {
            self.open = None;
        }
    }

    /// The decoder took a whole AU: its acknowledgement when it decodes clean
    /// ([`AckChain`]). Carries the levels, the last window among them, never an ask.
    pub fn decoded(&mut self, index: u32, flags: u32, held: bool) -> Option<Feedback> {
        let acked = self.acks.decoded(index, flags, held)?;
        Some(Feedback {
            acked: Some(acked),
            ..self.levels()
        })
    }

    /// An IDR or an anchor decoded under the freeze: the acknowledgement of the frame it
    /// lifted on ([`AckChain::lifted`]).
    pub fn lifted(&mut self, clean: bool) -> Option<Feedback> {
        let acked = self.acks.lifted(clean)?;
        Some(Feedback {
            acked: Some(acked),
            ..self.levels()
        })
    }

    /// An ask is open, so [`Self::resend`] has a copy coming due.
    pub fn asking(&self) -> bool {
        self.open.is_some()
    }

    /// An RFI or keyframe ask is open and nothing answered it yet. A NACK would replace it,
    /// and its copies would stop before the host has it.
    pub fn recovery_unanswered(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.nack.is_none())
    }

    /// The open ask's next copy, when one is due. An ask nothing answered closes at
    /// [`ASK_GIVE_UP`].
    pub fn resend(&mut self, now: Instant) -> Option<Feedback> {
        let o = self.open.as_mut()?;
        if now >= o.until {
            self.open = None;
            return None;
        }
        if now < o.next {
            return None;
        }
        o.next = now + self.interval;
        Some(self.stamp())
    }

    /// What the last datagram said, again: the host acts on its numbers once, so a copy only
    /// shows it where the client is.
    pub fn again(&self) -> Feedback {
        self.stamp()
    }

    /// The last closed window, the link rate, the shape and whether a wave heals.
    fn levels(&self) -> Feedback {
        Feedback {
            link_kbps: self.link_kbps,
            shape: self.shape,
            no_wave: self.acks.no_wave,
            ..self.report
        }
    }

    /// The levels and the open ask.
    fn stamp(&self) -> Feedback {
        let mut fb = self.levels();
        if let Some(o) = &self.open {
            fb.ask = self.ask;
            fb.invalidate = o.invalidate;
            fb.keyframe = o.keyframe;
            fb.nack = o.nack;
        }
        fb
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::{FLAG_PIC, FLAG_SOF, USER_FLAG_RECOVERY_ANCHOR};

    fn ms(t0: Instant, n: u64) -> Instant {
        t0 + Duration::from_millis(n)
    }

    /// An RFI repeats once a frame interval under one number while frames go by unanswered,
    /// and falls silent when the anchor after it arrives. A window carries the open ask and
    /// the link rate, and no ask once it closed.
    #[test]
    fn an_ask_repeats_each_frame_until_its_anchor_arrives() {
        let t0 = Instant::now();
        let mut out = FeedbackOut::default();
        out.set_refresh(60);
        out.link(940_000).expect("a new level goes out");
        assert_eq!(out.link(940_000), None, "an unchanged one does not");
        out.on_frame(10, FLAG_PIC.into());
        let first = out.ask(Some((7, 9)), false, t0);
        assert_eq!(
            (first.ask, first.invalidate, first.window),
            (1, Some((7, 9)), 0)
        );
        assert_eq!(out.resend(ms(t0, 10)), None, "not inside the interval");
        let mut copies = 0;
        for f in 11..15u32 {
            out.on_frame(f, FLAG_PIC.into());
            let c = out
                .resend(ms(t0, 17 * u64::from(f - 10)))
                .expect("a copy per frame");
            assert_eq!(
                (c.ask, c.invalidate, c.link_kbps),
                (1, Some((7, 9)), 940_000)
            );
            copies += 1;
        }
        assert_eq!(copies, 4);
        out.on_frame(15, FLAG_PIC as u32 | USER_FLAG_RECOVERY_ANCHOR);
        assert_eq!(
            out.resend(ms(t0, 120)),
            None,
            "silent once the anchor arrived"
        );
        let w = out.window(Feedback {
            loss_ppm: 300,
            packets_received: 9,
            ..Default::default()
        });
        assert_eq!(
            (w.window, w.ask, w.loss_ppm, w.link_kbps),
            (1, 0, 300, 940_000)
        );
    }

    /// The decoder's clean frames are acknowledged with the sixteen before them; a gap
    /// stops them until an anchor or an IDR, and a straggler never counts.
    #[test]
    fn a_clean_chain_is_acknowledged_and_a_gap_breaks_it_until_an_anchor() {
        use crate::packet::FLAG_SOF;
        let mut out = FeedbackOut::default();
        let mut acked = |i, f| out.decoded(i, f, false).and_then(|fb| fb.acked);
        assert_eq!(acked(5, 0), None, "nothing clean before an IDR");
        assert_eq!(acked(6, FLAG_SOF as u32), Some((6, 0)));
        assert_eq!(acked(7, 0), Some((7, 0b1)));
        assert_eq!(acked(8, 0), Some((8, 0b11)));
        assert_eq!(acked(10, 0), None, "9 never came");
        assert_eq!(acked(9, 0), None, "a straggler");
        assert_eq!(acked(11, 0), None, "still on the broken chain");
        assert_eq!(acked(13, USER_FLAG_RECOVERY_ANCHOR), None, "it ends a gap");
        assert_eq!(acked(14, 0), Some((14, 0b1110_0000)), "with 8, 7 and 6");
        assert_eq!(acked(15, 0), Some((15, 0b1_1100_0001)));
        assert_eq!(acked(40, USER_FLAG_RECOVERY_ANCHOR), None);
    }

    /// A frame taken while the freeze is up is not acknowledged, and the acknowledgements
    /// after the lift do not vouch for it.
    #[test]
    fn nothing_is_acknowledged_while_the_freeze_holds() {
        let mut chain = AckChain::default();
        chain.decoded(1, u32::from(crate::packet::FLAG_SOF), false);
        assert_eq!(chain.decoded(2, 0, false), Some((2, 0)));
        assert_eq!(chain.decoded(3, 0, false), Some((3, 0b1)));
        // 4 is lost. The anchor and the frame after it are taken before the anchor's picture.
        assert_eq!(chain.decoded(5, USER_FLAG_RECOVERY_ANCHOR, true), None);
        assert_eq!(chain.decoded(6, 0, true), None);
        assert_eq!(
            chain.lifted(true),
            Some((5, 0b110)),
            "the anchor, with 3 and 2"
        );
        assert_eq!(chain.lifted(true), None, "once");
        assert_eq!(chain.decoded(7, 0, false), Some((7, 0b11010)), "not 6");
        assert_eq!(chain.decoded(8, 0, false), Some((8, 0b110101)));
    }

    /// The decoder's own freeze on an unbroken chain takes back what was acknowledged before
    /// it. A lift with no restart acknowledges nothing, and a late lift never steps back.
    #[test]
    fn a_freeze_the_decoder_raised_forgets_the_frames_before_it() {
        let mut chain = AckChain::default();
        chain.decoded(1, u32::from(crate::packet::FLAG_SOF), false);
        assert_eq!(chain.decoded(2, 0, false), Some((2, 0)));
        assert_eq!(chain.decoded(3, 0, true), None);
        assert_eq!(chain.lifted(true), None, "no restart");
        assert_eq!(
            chain.decoded(4, u32::from(crate::packet::FLAG_SOF), true),
            None
        );
        assert_eq!(chain.lifted(true), Some((4, 0)), "not 2");
        assert_eq!(chain.decoded(5, 0, false), Some((5, 0b1)));
        // An anchor taken under the freeze, then a frame acknowledged before the lift is told.
        assert_eq!(chain.decoded(7, USER_FLAG_RECOVERY_ANCHOR, true), None);
        assert_eq!(
            chain.decoded(8, 0, false),
            Some((8, 0b1100)),
            "the anchor went unsaid"
        );
        assert_eq!(chain.lifted(true), None);
    }

    /// The anchor that ends a gap is taken before its gap raises the freeze. Its own picture
    /// acknowledges it, with the frames before the loss. One the decoder could not use is
    /// forgotten, and a later one taken under the same freeze does not stand in for it.
    #[test]
    fn the_anchor_that_ends_a_gap_waits_for_its_own_picture() {
        let mut chain = AckChain::default();
        chain.decoded(1, u32::from(crate::packet::FLAG_SOF), false);
        assert_eq!(chain.decoded(2, 0, false), Some((2, 0)));
        assert_eq!(chain.decoded(3, 0, false), Some((3, 0b1)));
        // 4 is lost.
        assert_eq!(chain.decoded(5, USER_FLAG_RECOVERY_ANCHOR, false), None);
        assert_eq!(chain.lifted(true), Some((5, 0b110)), "with 3 and 2");
        assert_eq!(chain.decoded(6, 0, false), Some((6, 0b1101)));
        // 7 is lost, and the decoder refuses the anchor after it.
        assert_eq!(chain.decoded(8, USER_FLAG_RECOVERY_ANCHOR, false), None);
        assert_eq!(chain.decoded(9, USER_FLAG_RECOVERY_ANCHOR, true), None);
        assert_eq!(chain.lifted(false), None, "8 was refused");
        assert_eq!(chain.lifted(true), None, "9 was never the restart");
        assert_eq!(chain.decoded(10, 0, false), Some((10, 0b1101_1000)));
    }

    /// A wave's close restarts the chain once the client saw its start and every frame after
    /// it; a gap inside the sweep leaves the close unconfirmed.
    #[test]
    fn a_whole_wave_restarts_the_chain() {
        use crate::packet::{USER_FLAG_RECOVERY_CLOSE as CLOSE, USER_FLAG_RECOVERY_POINT as POINT};
        let mut out = FeedbackOut::default();
        let mut acked = |i, f| out.decoded(i, f, false).and_then(|fb| fb.acked);
        assert_eq!(acked(5, 0), None, "a broken chain");
        assert_eq!(acked(6, POINT), None, "the start leans on the damage");
        assert_eq!(acked(7, 0), None);
        assert_eq!(acked(8, POINT | CLOSE), Some((8, 0)));
        assert_eq!(acked(9, 0), Some((9, 0b1)));
        assert_eq!(acked(20, 0), None, "a gap");
        assert_eq!(acked(21, POINT), None);
        assert_eq!(acked(23, 0), None, "22 never came");
        assert_eq!(acked(24, POINT | CLOSE), None, "the sweep had a gap");
        // A decoder no wave heals confirms nothing until an anchor or an IDR, and says so.
        out.no_wave(true);
        let mut acked = |i, f| out.decoded(i, f, false).and_then(|fb| fb.acked);
        assert_eq!(acked(30, POINT), None);
        assert_eq!(
            acked(31, POINT | CLOSE),
            None,
            "its decoder dropped the wave"
        );
        assert_eq!(acked(32, 0), None);
        let fb = out
            .decoded(33, USER_FLAG_RECOVERY_ANCHOR, false)
            .expect("an anchor");
        assert_eq!((fb.acked, fb.no_wave), (Some((33, 0)), true));
    }

    /// A NACK repeats like any ask until its own frame arrives; frames after it answer
    /// nothing. The RFI after it replaces it whole.
    #[test]
    fn a_nack_repeats_until_its_frame_arrives() {
        let t0 = Instant::now();
        let mut out = FeedbackOut::default();
        let n = crate::quic::v2::dgram::Nack::new(40, &[5, 6]).unwrap();
        let first = out.nack(n, t0);
        assert_eq!(
            (first.ask, first.nack, first.invalidate),
            (1, Some(n), None)
        );
        out.on_frame(41, u32::from(FLAG_SOF));
        let copy = out
            .resend(ms(t0, 17))
            .expect("a later keyframe answers nothing");
        assert_eq!(copy.nack, Some(n));
        out.on_frame(40, FLAG_PIC.into());
        assert_eq!(out.resend(ms(t0, 34)), None, "its frame arrived");
        let rfi = out.ask(Some((40, 40)), false, ms(t0, 40));
        assert_eq!(
            (rfi.ask, rfi.nack, rfi.invalidate),
            (2, None, Some((40, 40)))
        );
    }

    /// An RFI ask stays unanswered until its anchor is handed on. A NACK is no recovery ask.
    #[test]
    fn a_recovery_ask_is_unanswered_until_its_anchor() {
        let t0 = Instant::now();
        let mut out = FeedbackOut::default();
        assert!(!out.recovery_unanswered());
        out.ask(Some((5, 5)), false, t0);
        out.on_frame(6, FLAG_PIC.into());
        assert!(out.recovery_unanswered(), "a plain frame answers nothing");
        out.on_frame(7, USER_FLAG_RECOVERY_ANCHOR);
        assert!(!out.recovery_unanswered());
        out.nack(crate::quic::v2::dgram::Nack::new(8, &[1]).unwrap(), t0);
        assert!(!out.recovery_unanswered());
    }

    /// Every other datagram lost: the copy one interval later still carries the ask. A
    /// keyframe ask ignores an anchor and closes on the keyframe; one nothing answers stops
    /// at the bound. A newer ask takes over under the next number.
    #[test]
    fn a_lost_copy_is_covered_within_an_interval_and_the_cadence_stops() {
        let t0 = Instant::now();
        let mut out = FeedbackOut::default();
        out.set_refresh(120);
        let _lost = out.ask(None, true, t0);
        let next = out
            .resend(ms(t0, 9))
            .expect("a second copy one interval on");
        assert!(next.keyframe && next.ask == 1);
        out.on_frame(1, USER_FLAG_RECOVERY_ANCHOR);
        assert!(
            out.resend(ms(t0, 18)).is_some(),
            "an anchor does not answer a keyframe ask"
        );
        out.on_frame(2, u32::from(FLAG_SOF));
        assert_eq!(out.resend(ms(t0, 27)), None);

        let rfi = out.ask(Some((40, 40)), false, ms(t0, 30));
        assert_eq!(
            (rfi.ask, rfi.keyframe, rfi.invalidate),
            (2, false, Some((40, 40)))
        );
        out.on_frame(1, u32::from(FLAG_SOF));
        assert!(
            out.resend(ms(t0, 40)).is_some(),
            "a frame from before the ask answers nothing"
        );
        assert_eq!(
            out.resend(ms(t0, 30) + ASK_GIVE_UP),
            None,
            "the cadence stops"
        );
        assert_eq!(out.window(Feedback::default()).ask, 0);
    }

    /// The last closed window rides every datagram until the next one closes: acks, ask
    /// copies and link changes repeat it, so a lost report costs one datagram.
    #[test]
    fn every_datagram_carries_the_last_window() {
        let t0 = Instant::now();
        let mut out = FeedbackOut::default();
        let fields = |f: Feedback| {
            let positions = (f.head, f.mid, f.tail, f.sock_drops);
            (f.window, f.loss_ppm, f.packets_received, positions)
        };
        out.decoded(0, 0, false);
        let first = out.decoded(1, u32::from(FLAG_SOF), false).expect("an IDR");
        assert_eq!(fields(first), fields(Feedback::default()), "no window yet");
        for n in 1..=2u32 {
            let report = Feedback {
                loss_ppm: 300 * n,
                packets_received: 9 * u64::from(n),
                head: n,
                mid: n + 1,
                tail: n + 2,
                sock_drops: n + 3,
                ..Default::default()
            };
            let level = fields(Feedback {
                window: n,
                ..report
            });
            assert_eq!(fields(out.window(report)), level);
            let ack = out.decoded(1 + n, 0, false).expect("the next clean frame");
            assert_eq!(fields(ack), level, "an ack");
            let t = ms(t0, 100 * u64::from(n));
            out.ask(Some((5, 5)), false, t);
            let copy = out.resend(ms(t, 20)).expect("a copy");
            assert_eq!((fields(copy), copy.ask), (level, n as u16), "an ask copy");
            let link = out.link(1_000 * n).expect("a new rate");
            assert_eq!(fields(link), level, "a link change");
        }
    }

    /// On the wire 0 means no window and no ask, so a number that wraps goes on to 1.
    #[test]
    fn a_number_that_wraps_skips_0() {
        let mut out = FeedbackOut::default();
        out.report.window = u32::MAX;
        out.ask = u16::MAX;
        assert_eq!(out.window(Feedback::default()).window, 1);
        assert_eq!(out.ask(Some((5, 5)), false, Instant::now()).ask, 1);
    }
}
