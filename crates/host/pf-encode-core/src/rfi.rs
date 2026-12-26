//! Slot-family RFI recovery **policy** for the backends that answer a loss with a
//! re-reference to a known-good older frame instead of an IDR: AMF and QSV (the two-slot
//! [`crate::ltr::LtrMirror`]), Vulkan Video (app-owned DPB slot table) and native VAAPI
//! (the libva session's slot ring).
//!
//! Policy only. Callers feed **currently-trusted** `(slot, wire)` pairs and apply
//! the returned taints through their own persistent marker. How a force is applied
//! and how distrust is stored (`LtrMirror` sets its `tainted` flag, Vulkan blanks
//! `RefSlots::wire` to `-1`, VAAPI calls the session's `distrust`) stays in the backend; the
//! caller-side filter is what makes those schemes equivalent under one pure function.
//!
//! Decline is also the backend's: each of these four drops a queued force, because the caller
//! decides when the keyframe comes. NVENC's range policy is
//! [`super::nvenc_core::plan_range_recovery`].
//!
//! [`plan_frame`] ranks what those candidates ask of one frame, for every backend. It takes
//! them resolved and owns only the wave between frames, so the rule above holds.

pub struct SlotPlan {
    /// Slots with `wire >= loss_first`. Persist the distrust in the backend marker:
    /// without it, the next loss treats these as pre-loss anchors.
    pub tainted: u32,
    /// Newest trusted `(slot, wire)` strictly older than the loss. `None` → the
    /// caller declines and recovers via its keyframe path.
    pub anchor: Option<(usize, i64)>,
}

/// The newest trusted `(slot, wire)` the client confirmed: what a frame references while the
/// link loses packets ([`crate::codec::Encoder::set_reference_floor`]). `None` when none is
/// resident; the caller keeps its ordinary chain, never an IDR.
pub fn pick_acked(refs: &[(usize, i64)], acked: &crate::codec::Acked) -> Option<(usize, i64)> {
    let mut best: Option<(usize, i64)> = None;
    for &(slot, wire) in refs {
        if acked.contains(wire) && best.is_none_or(|(_, b)| wire > b) {
            best = Some((slot, wire));
        }
    }
    best
}

/// Taint and pick from one snapshot of currently-trusted `(slot, wire)` pairs
/// (caller already dropped previously-distrusted entries). `wire >= loss_first`
/// taints; `wire < loss_first` is the only eligible anchor, so this call cannot
/// pick a slot it just tainted. `acked` also bounds the anchor to the frames the client
/// confirmed; the taint still covers every slot from the loss on.
pub fn plan_slot_recovery(
    refs: &[(usize, i64)],
    loss_first: i64,
    acked: Option<&crate::codec::Acked>,
) -> SlotPlan {
    // Callers gate `first < 0` before they get here; `-1`/`None` sentinels are
    // "untrusted". Plain `assert`: `--release` lint runs, and a compiled-out
    // check would drop taints instead of failing.
    assert!(
        loss_first >= 0,
        "loss_first must be validity-gated by the caller"
    );
    let mut tainted = 0u32;
    for &(slot, wire) in refs {
        if wire >= loss_first {
            assert!(slot < 32, "slot table exceeds the u32 taint mask");
            tainted |= 1 << slot;
        }
    }
    SlotPlan {
        tainted,
        anchor: pick_recovery(refs, loss_first, acked),
    }
}

/// The anchor for a loss from `loss_first`: the newest trusted frame before it, and one the
/// client confirmed while the encoder holds confirmed references.
pub fn pick_recovery(
    refs: &[(usize, i64)],
    loss_first: i64,
    acked: Option<&crate::codec::Acked>,
) -> Option<(usize, i64)> {
    match acked {
        Some(a) => {
            let confirmed: Vec<(usize, i64)> = refs
                .iter()
                .copied()
                .filter(|&(_, w)| a.contains(w))
                .collect();
            pick_anchor(&confirmed, loss_first)
        }
        None => pick_anchor(refs, loss_first),
    }
}

/// Newest trusted `wire` strictly older than the loss. Ties keep the first
/// `refs` entry (callers feed ascending slot order).
/// Vulkan re-picks at frame-build against the table as it stands then.
pub fn pick_anchor(refs: &[(usize, i64)], loss_first: i64) -> Option<(usize, i64)> {
    let mut best: Option<(usize, i64)> = None;
    for &(slot, wire) in refs {
        if wire < loss_first && best.is_none_or(|(_, b)| wire > b) {
            best = Some((slot, wire));
        }
    }
    best
}

/// Frames back a confirmed long-term reference may reach on an LTR backend (AMF, QSV,
/// NVENC): Vulkan Video's DPB depth. Past it the frame takes the chain.
pub const LTR_ACKED_REACH: i64 = 8;

/// One frame's long-term step while the encoder holds confirmed references: force the newest
/// slot the client confirmed when it lies within [`LTR_ACKED_REACH`], and mark this frame into
/// a free slot, round robin from `next`, so a later frame has a newer candidate once the
/// client confirms it. The newest confirmed slot is not free within [`KEEP_REACH`]: it anchors
/// a loss whose report comes later than the reach. Another slot is free when empty, out of
/// reach, or at or below the newest confirmed frame: superseded, or lost. A frame still
/// awaiting its confirmation keeps its slot. `slots` holds each slot's wire, `None` when
/// empty or tainted. Returns the slot to mark and the `(slot, wire)` to force.
pub fn ltr_acked_step(
    slots: &[Option<i64>],
    acked: &crate::codec::Acked,
    cur: i64,
    next: usize,
) -> (Option<usize>, Option<(usize, i64)>) {
    let reach = |w: i64| cur - w <= LTR_ACKED_REACH;
    let held: Vec<(usize, i64)> = slots
        .iter()
        .enumerate()
        .filter_map(|(s, w)| w.map(|w| (s, w)))
        .collect();
    let pin = pick_acked(&held, acked).filter(|&(_, w)| cur - w < KEEP_REACH);
    let force = pin.filter(|&(_, w)| reach(w));
    let free = |s: usize| match slots[s] {
        None => true,
        Some(w) => pin.is_none_or(|(p, _)| p != s) && (!reach(w) || w <= acked.last),
    };
    let n = slots.len();
    let mark = (0..n).map(|k| (next + k) % n).find(|&s| free(s));
    (mark, force)
}

/// Slot for the next LTR mark: the first one holding no trusted picture, else `next`, the
/// round robin. Marking over a slot a loss emptied keeps the last clean LTR for the next loss.
pub fn mark_slot(trusted: &[bool], next: usize) -> usize {
    trusted.iter().position(|&t| !t).unwrap_or(next)
}

/// Frames back a kept picture may reach: inside every codec's reference distance (AV1's 8-bit
/// order hints reach 127 back) and a round trip at 240 fps.
pub const KEEP_REACH: i64 = 64;
/// Frames a candidate waits before it becomes the pin when the client sends no
/// confirmations.
pub const KEEP_ROTATE: i64 = 8;

/// The two pictures a backend keeps out of its ring so a loss finds an anchor however long
/// the report took: `pin`, the newest the client confirmed, and `candidate`, the one awaiting
/// confirmation. The client confirms only what it decoded clean, so the pin predates every
/// loss it has not recovered from. A confirmed candidate becomes the pin and the next frame
/// the candidate, so the pin trails the confirmations by a round trip at any frame rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    pub pin: Option<i64>,
    pub candidate: Option<i64>,
    /// The newest pin the client confirmed; any other pin rotated in unconfirmed.
    confirmed: Option<i64>,
}

impl Kept {
    /// Fold frame `cur` before it is coded. `held(w)`: the backend still holds `w` as a
    /// trusted, clean picture. `keepable`: `cur` will be one. `true`: keep `cur` as the new
    /// candidate. Without confirmations the candidate becomes the pin after [`KEEP_ROTATE`]
    /// frames; with them, once confirmed or once no pin is left. Stalled confirmations, as
    /// after a loss, so keep the confirmed pin for the whole reach.
    pub fn step(
        &mut self,
        cur: i64,
        keepable: bool,
        acked: Option<&crate::codec::Acked>,
        held: impl Fn(i64) -> bool,
    ) -> bool {
        let live = |w: i64| cur - w < KEEP_REACH && held(w);
        self.pin = self.pin.filter(|&w| live(w));
        self.candidate = self.candidate.filter(|&w| live(w));
        if let Some(c) = self.candidate {
            let rotate = match acked {
                Some(a) => a.contains(c) || self.pin.is_none(),
                None => cur - c >= KEEP_ROTATE,
            };
            if rotate {
                (self.pin, self.candidate) = (Some(c), None);
            }
        }
        if let Some(pin) = self.pin.filter(|&w| acked.is_some_and(|a| a.contains(w))) {
            self.confirmed = Some(pin);
        }
        if self.candidate.is_some() || !keepable {
            return false;
        }
        self.candidate = Some(cur);
        true
    }

    /// The `(slot, wire)` of the pin among the trusted `refs`, once the client confirmed it.
    /// [`crate::codec::Acked`] names 17 frames and the pin trails the newest confirmation by up
    /// to a round trip, so [`pick_acked`] and [`pick_recovery`] miss it on a long path.
    pub fn confirmed_pin(&self, refs: &[(usize, i64)]) -> Option<(usize, i64)> {
        let pin = self.pin.filter(|_| self.pin == self.confirmed)?;
        refs.iter().copied().find(|&(_, w)| w == pin)
    }

    /// Whether `wire` is one of the two kept pictures.
    pub fn holds(&self, wire: i64) -> bool {
        self.pin == Some(wire) || self.candidate == Some(wire)
    }
}

/// What a wave frame's AU tells the client. Both ends carry the recovery point; the close
/// also carries the close bit, so a client that knows it lifts on a close after a start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaveMark {
    None,
    Start,
    Close,
}

impl WaveMark {
    /// `EncodedFrame::recovery_point`: either end of the wave.
    pub fn point(self) -> bool {
        self != WaveMark::None
    }

    /// `EncodedFrame::recovery_close`: the close alone.
    pub fn close(self) -> bool {
        self == WaveMark::Close
    }
}

/// An on-demand intra refresh wave in flight, the rung between an RFI anchor and the IDR:
/// where no anchor survives, the picture heals over `cycle` frames with no bitrate spike.
/// `index` is the frame about to be encoded. The start AU and the close AU carry
/// `recovery_point`, which the client counts as its two-mark lift; every wave picture but the
/// close is part dirty and never an RFI anchor. The backend places the stripe (Vulkan, VAAPI)
/// or the driver does (NVENC); the bookkeeping here is the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wave {
    pub cycle: u32,
    pub index: u32,
}

impl Wave {
    pub fn start(cycle: u32) -> Wave {
        Wave { cycle, index: 0 }
    }

    /// This frame closes the wave: the picture is fully swept once it is encoded.
    pub fn closes(self) -> bool {
        self.index + 1 >= self.cycle
    }

    /// This frame's AU carries `recovery_point`: the start and the close.
    pub fn marks(self) -> bool {
        self.index == 0 || self.closes()
    }

    /// The mark this frame's AU carries. A `spoiled` wave (a loss inside its sweep) closes
    /// unmarked: its close is not whole, and the wave queued behind it carries the lift.
    pub fn mark(self, spoiled: bool) -> WaveMark {
        if self.index == 0 {
            WaveMark::Start
        } else if self.closes() && !spoiled {
            WaveMark::Close
        } else {
            WaveMark::None
        }
    }

    /// Past the frame just encoded; `None` once the wave closed.
    pub fn next(self) -> Option<Wave> {
        (!self.closes()).then_some(Wave {
            cycle: self.cycle,
            index: self.index + 1,
        })
    }

    /// A loss reported mid-wave spoils the close when a lost frame sits at or past the
    /// start frame: stripes swept before it still reference it. A loss before the start is
    /// swept away by the close. `span_start` is the start frame's timestamp once submitted;
    /// until then the start is `next_ts`, after every frame that could have been lost.
    pub fn spoiled_by(self, span_start: Option<i64>, next_ts: i64, last_lost: i64) -> bool {
        let start = span_start.filter(|_| self.index > 0).unwrap_or(next_ts);
        last_lost >= start
    }

    /// Row-based stripe for this frame: `(first_row, rows)`, one region per frame plus one
    /// row of overlap for the deblocking filter, clipped to the picture. `rows` is the
    /// picture height in the driver's row unit.
    pub fn stripe(self, rows: u32) -> (u32, u32) {
        let region = rows.div_ceil(self.cycle.max(1));
        let first = (region * self.index).min(rows);
        (first, (region + 1).min(rows - first))
    }
}

/// Frames per wave: a quarter second at most (the freeze the client holds during the wave),
/// one row per frame at most, the driver's ceiling, never below 2, and then the number of
/// whole regions the rows make at that size: a cycle that does not divide the rows would
/// refresh nothing on its last indices and close late. `pinned` is [`pinned_cycle`].
pub fn wave_cycle(rows: u32, fps: u32, max_cycle: u32, pinned: Option<u32>) -> u32 {
    let rows = rows.max(2);
    let wanted = pinned
        .unwrap_or((fps / 4).max(2))
        .min(rows)
        .min(max_cycle)
        .max(2);
    rows.div_ceil(rows.div_ceil(wanted)).max(2)
}

/// What a frame predicts from. `Anchor` and `Acked` both ship `recovery_anchor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameRef {
    Idr,
    /// A trusted picture older than the loss: the answer to an RFI.
    Anchor,
    /// The newest picture the client confirmed ([`crate::codec::Encoder::set_reference_floor`]).
    Acked,
    /// The previous picture.
    Chain,
}

/// What a loss with no anchor does to a wave in flight. The mechanism decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidWave {
    /// The sweep restarts at the top: the backend places each stripe and keeps the dirty
    /// state itself (Vulkan Video).
    Restart,
    /// The sweep runs out and a fresh one queues behind it: the driver ignores a re-force
    /// mid-sweep (NVENC) or tracks each reference's refreshed rows itself (iHD HEVC).
    Queue,
}

/// How one backend recovers, as data: [`plan_frame`] never asks which backend it serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecoveryPolicy {
    /// Frames per wave ([`wave_cycle`]). `None` while the session cannot wave.
    pub cycle: Option<u32>,
    pub mid_wave: MidWave,
    /// An anchor or a confirmed reference abandons a wave in flight. `false` where the driver
    /// sweeps on once asked (NVENC): the wave keeps the frame, the anchor goes untagged and a
    /// confirmed reference waits for the close.
    pub abandons: bool,
}

/// What asks for the next frame. The backend resolves each candidate against its own slot
/// table, range or mirror; [`plan_frame`] ranks them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pending {
    /// An IDR is owed: the first frame, a keyframe request, a rebuild.
    pub idr: bool,
    /// A loss has an anchor.
    pub anchor: bool,
    /// The encoder holds confirmed references and one is resident.
    pub acked: bool,
    /// A loss is armed and unanswered: the backend resolves it at frame-build (Vulkan Video).
    /// A backend that answers at the report calls [`Recovery::lose`] there instead.
    pub loss: bool,
}

/// The wave between two frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    pub wave: Option<Wave>,
    /// A loss landed inside the sweep: its close ships unmarked and stays dirty.
    pub spoiled: bool,
    /// A fresh wave starts on the frame after the close.
    pub queued: bool,
    /// The rest of a sweep an IDR cut short, on a driver that finishes it all the same
    /// ([`RecoveryPolicy::abandons`]). It ships no mark and heals no loss behind that IDR.
    pub tail: Option<Wave>,
}

impl Recovery {
    /// A loss no anchor answers: start a wave, or do to the one in flight what [`MidWave`]
    /// says. `spoils` is [`Wave::spoiled_by`], or `true` where the backend cannot tell. The
    /// tail of a sweep counts as one in flight, already spoiled. `None`: the session cannot
    /// wave, and the caller keyframes.
    pub fn lose(self, policy: &RecoveryPolicy, spoils: bool) -> Option<Recovery> {
        let cycle = policy.cycle?;
        Some(match (self.wave.or(self.tail), policy.mid_wave) {
            (wave @ Some(_), MidWave::Queue) => Recovery {
                wave,
                spoiled: self.spoiled || spoils || self.wave.is_none(),
                queued: true,
                tail: None,
            },
            _ => Recovery {
                wave: Some(Wave::start(cycle)),
                ..Recovery::default()
            },
        })
    }
}

/// One frame's recovery, decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePlan {
    pub refs: FrameRef,
    /// This frame's place in a wave; `None` outside one.
    pub wave: Option<Wave>,
    pub mark: WaveMark,
    /// The picture is part dirty: never an RFI anchor.
    pub dirty: bool,
    /// The state for the frame after this one.
    pub next: Recovery,
}

/// Which request wins the next frame: an IDR, then a loss's anchor, then a confirmed
/// reference, then the wave. An IDR drops every other ask and the wave with it; a driver that
/// sweeps on ([`RecoveryPolicy::abandons`]) still finishes its sweep ([`Recovery::tail`]). An
/// anchor or a confirmed reference is clean on its own, so it abandons a wave in flight unless
/// the driver sweeps on. An armed loss with no answer starts a wave, or takes the IDR where the
/// session has none. A wave picture is never an anchor: a loss the wave answers still damages
/// it, and the close lifts the freeze.
pub fn plan_frame(state: Recovery, pending: Pending, policy: &RecoveryPolicy) -> FramePlan {
    // Index 0 never reached the driver: there is no sweep to finish.
    let sweeping = state.wave.filter(|w| w.index > 0 && !policy.abandons);
    let clean = |refs| FramePlan {
        refs,
        wave: None,
        mark: WaveMark::None,
        dirty: false,
        next: Recovery {
            tail: sweeping.or(state.tail).and_then(Wave::next),
            ..Recovery::default()
        },
    };
    if pending.idr {
        return clean(FrameRef::Idr);
    }
    let lone = state.wave.is_none() || policy.abandons;
    if pending.anchor && lone {
        return clean(FrameRef::Anchor);
    }
    if pending.acked && lone {
        return clean(FrameRef::Acked);
    }
    let state = match pending.loss.then(|| state.lose(policy, false)) {
        Some(None) => return clean(FrameRef::Idr),
        Some(Some(waving)) => waving,
        None => state,
    };
    let Some(wave) = state.wave else {
        return clean(FrameRef::Chain);
    };
    let mut next = Recovery {
        wave: wave.next(),
        ..state
    };
    if next.wave.is_none() {
        next.spoiled = false;
        if std::mem::take(&mut next.queued) {
            next.wave = Some(Wave::start(wave.cycle));
        }
    }
    FramePlan {
        refs: FrameRef::Chain,
        wave: Some(wave),
        mark: wave.mark(state.spoiled),
        dirty: !wave.closes() || state.spoiled,
        next,
    }
}

/// `PUNKTFUNK_INTRA_REFRESH=0` keeps the IDR on every backend. The same knob at `1` opts the
/// Windows periodic wave in (`policy::intra_refresh_requested`); unset is this wave alone.
pub fn wave_enabled() -> bool {
    crate::knobs::get().intra_refresh != 2
}

/// `PUNKTFUNK_IR_PERIOD_FRAMES=<frames>` pins the cycle for a measurement: the one wave-length
/// knob, shared with the periodic wave's length (`policy::intra_refresh_period`).
pub fn pinned_cycle() -> Option<u32> {
    match crate::knobs::get().ir_period_frames {
        n if n >= 2 => Some(u32::from(n)),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod plan_tests;

#[cfg(test)]
mod tests {
    use super::{
        ltr_acked_step, mark_slot, pick_acked, pick_anchor, pick_recovery, plan_slot_recovery,
        wave_cycle, Kept, Wave, KEEP_REACH, KEEP_ROTATE, LTR_ACKED_REACH,
    };

    /// Two LTR slots marked at 840 and 870. A loss at 869 anchors on 840 and empties 870's
    /// slot, so the mark at 900 lands there and a loss at 900 still anchors on 840.
    #[test]
    fn a_mark_refills_the_slot_a_loss_emptied() {
        let mut wires = [840i64, 870];
        let plan = plan_slot_recovery(&view(&wires), 869, None);
        assert_eq!(plan.anchor, Some((0, 840)));
        apply(&mut wires, plan.tainted);
        let slot = mark_slot(&wires.map(|w| w >= 0), 0);
        assert_eq!(slot, 1, "the round robin would overwrite 840");
        wires[slot] = 900;
        assert_eq!(
            plan_slot_recovery(&view(&wires), 900, None).anchor,
            Some((0, 840))
        );
        assert_eq!(
            mark_slot(&[true, true], 1),
            1,
            "every slot trusted: the round robin"
        );
    }

    /// Rows cap the cycle (1080p = 17 CTB rows), a quarter second caps it at 60 fps, the
    /// driver ceiling and the pin override, never below 2.
    #[test]
    fn wave_cycle_caps() {
        // 17 rows in two-row regions: 9 frames, not the 15 a quarter second would allow.
        assert_eq!(wave_cycle(17, 60, 256, None), 9);
        assert_eq!(wave_cycle(17, 120, 256, None), 17);
        assert_eq!(wave_cycle(34, 120, 256, None), 17);
        assert_eq!(wave_cycle(17, 60, 8, None), 6);
        assert_eq!(wave_cycle(17, 60, 256, Some(4)), 4);
        assert_eq!(wave_cycle(17, 60, 256, Some(0)), 2);
        assert_eq!(wave_cycle(1, 60, 256, None), 2);
        assert_eq!(wave_cycle(4, 60, 256, None), 4);
        assert_eq!(wave_cycle(16, 60, 256, None), 8);
    }

    /// A loss at or past the start frame spoils the close; one before it does not. Before
    /// the start frame is submitted every already-sent frame is before the start.
    #[test]
    fn wave_spoiled_by_a_loss_inside_its_span_only() {
        let pending = Wave::start(23);
        assert!(!pending.spoiled_by(None, 120, 119));
        assert!(
            !pending.spoiled_by(Some(90), 120, 119),
            "a stale span is not this wave"
        );
        let running = Wave {
            cycle: 23,
            index: 2,
        };
        assert!(!running.spoiled_by(Some(120), 122, 119));
        assert!(running.spoiled_by(Some(120), 122, 120));
        assert!(running.spoiled_by(Some(120), 122, 121));
    }

    /// Marks on the start and the close only, dirty until the close, stripes that walk the
    /// picture with one overlap row and never past its end.
    #[test]
    fn wave_marks_and_stripes() {
        let mut w = Some(Wave::start(4));
        let mut seen = Vec::new();
        while let Some(wave) = w {
            seen.push((wave.index, wave.marks(), wave.closes(), wave.stripe(4)));
            w = wave.next();
        }
        assert_eq!(
            seen,
            [
                (0, true, false, (0, 2)),
                (1, false, false, (1, 2)),
                (2, false, false, (2, 2)),
                (3, true, true, (3, 1)),
            ]
        );
        // 17 rows over 9 frames: two rows per region plus the overlap, the last one clipped.
        assert_eq!(Wave { cycle: 9, index: 0 }.stripe(17), (0, 3));
        assert_eq!(Wave { cycle: 9, index: 7 }.stripe(17), (14, 3));
        assert_eq!(Wave { cycle: 9, index: 8 }.stripe(17), (16, 1));
        // A two-frame wave both starts and closes within two frames.
        assert!(Wave::start(2).marks() && !Wave::start(2).closes());
        assert!(Wave::start(2).next().unwrap().closes());
    }

    fn view(wires: &[i64]) -> Vec<(usize, i64)> {
        wires
            .iter()
            .enumerate()
            .filter_map(|(s, &w)| (w >= 0).then_some((s, w)))
            .collect()
    }

    fn apply(wires: &mut [i64], tainted: u32) {
        for (s, w) in wires.iter_mut().enumerate() {
            if tainted & (1 << s) != 0 {
                *w = -1;
            }
        }
    }

    fn acked(last: i64, mask: u16) -> crate::codec::Acked {
        crate::codec::Acked { last, mask }
    }

    /// The reference is the newest resident frame the client confirmed, never a lost one
    /// below it, and a loss's anchor is one too, while the taint still covers the loss.
    #[test]
    fn the_newest_confirmed_resident_frame_is_the_reference() {
        // Slots hold 15..=22; 21 and 22 are in flight, 20 is the newest confirmed and 18 lost.
        let a = acked(20, 0b1101);
        assert!(a.contains(20) && a.contains(19) && a.contains(17) && !a.contains(18));
        let wires = [15i64, 16, 17, 18, 19, 20, 21, 22];
        assert_eq!(pick_acked(&view(&wires), &a), Some((5, 20)));
        let gone = [15i64, 16, 17, 18, 19, -1, 21, 22];
        assert_eq!(pick_acked(&view(&gone), &a), Some((4, 19)));
        let sparse = [15i64, 16, 17, 18, -1, -1, 21, 22];
        assert_eq!(pick_acked(&view(&sparse), &a), Some((2, 17)), "18 was lost");
        assert_eq!(
            pick_acked(&view(&[30, 31]), &a),
            None,
            "nothing confirmed resident"
        );
        let plan = plan_slot_recovery(&view(&wires), 19, Some(&a));
        assert_eq!(
            plan.anchor,
            Some((2, 17)),
            "older than the loss and confirmed"
        );
        assert_eq!(plan.tainted, 0b1111_0000);
    }

    /// Under confirmed references a frame forces the newest confirmed slot in reach and marks
    /// only a free slot: a frame still awaiting its confirmation keeps its own.
    #[test]
    fn a_confirmed_ltr_is_forced_and_a_pending_one_is_kept() {
        let all = |last| acked(last, 0xffff);
        assert_eq!(
            ltr_acked_step(&[Some(9), Some(10)], &all(9), 11, 0),
            (None, Some((0, 9))),
            "10 awaits its confirmation"
        );
        assert_eq!(
            ltr_acked_step(&[Some(9), Some(10)], &all(10), 11, 1),
            (Some(0), Some((1, 10)))
        );
        assert_eq!(
            ltr_acked_step(&[Some(9), None], &all(9), 18, 0),
            (Some(1), None),
            "past the reach: the chain, and the confirmed slot stays"
        );
        assert_eq!(
            ltr_acked_step(&[Some(12), Some(13)], &all(9), 14, 1),
            (None, None)
        );
        assert_eq!(
            ltr_acked_step(&[Some(9), Some(10)], &acked(11, 0b10), 12, 0),
            (Some(1), Some((0, 9))),
            "10 was lost: never forced, and its slot is free"
        );
    }

    /// A link that goes dark for longer than the reach: the confirmations stop at frame 20,
    /// the frames past the reach take the chain, and the loss reported at 30 still finds 20.
    #[test]
    fn the_newest_confirmed_slot_outlives_the_reach_for_a_late_loss() {
        let stalled = acked(20, 0xffff);
        let mut slots = [Some(20), Some(21), Some(22)];
        for cur in 23..=29i64 {
            let (mark, force) = ltr_acked_step(&slots, &stalled, cur, 0);
            assert_eq!(mark, None, "frame {cur}: one slot anchors, two wait");
            assert_eq!(force.is_some(), cur - 20 <= LTR_ACKED_REACH, "frame {cur}");
        }
        // Past the reach a waiting slot is recycled, the confirmed one never.
        assert_eq!(ltr_acked_step(&slots, &stalled, 30, 0), (Some(1), None));
        slots[1] = Some(30);
        // The client lost 21..=28 and confirms 29 and 30.
        let back = acked(30, 0b10_0000_0001);
        assert!(back.contains(29) && back.contains(20) && !back.contains(21));
        let held: Vec<(usize, i64)> = slots.iter().flatten().copied().enumerate().collect();
        assert_eq!(pick_recovery(&held, 21, Some(&back)), Some((0, 20)));
        // It reaches no further back than any other kept picture.
        let lone = [Some(20), None, None];
        assert_eq!(
            ltr_acked_step(&lone, &stalled, 19 + KEEP_REACH, 0).0,
            Some(1)
        );
        assert_eq!(
            ltr_acked_step(&lone, &stalled, 20 + KEEP_REACH, 0).0,
            Some(0)
        );
    }

    /// Two slots, confirmations two frames behind: once warm, every frame references one the
    /// client confirmed, two or three frames back.
    #[test]
    fn two_slots_hold_a_two_frame_round_trip() {
        let (mut slots, mut next) = ([None; 2], 0);
        for i in 0..40i64 {
            let (mark, force) = ltr_acked_step(&slots, &acked(i - 2, 0xffff), i, next);
            if i >= 6 {
                let (_, w) = force.expect("a confirmed slot in reach");
                assert!((2..=3).contains(&(i - w)), "frame {i} reaches {}", i - w);
            }
            if let Some(m) = mark {
                slots[m] = Some(i);
                next = (m + 1) % 2;
            }
        }
    }

    #[test]
    fn picks_newest_pre_loss() {
        let wires = [8i64, 9, 10, 11, 12, 5, 6, 7];
        assert_eq!(pick_anchor(&view(&wires), 9), Some((0, 8)));
        assert_eq!(pick_anchor(&view(&wires), 5), None);
        assert_eq!(pick_anchor(&view(&[-1, 3, -1, 4]), 5), Some((3, 4)));
        assert_eq!(pick_anchor(&view(&[-1; 8]), 5), None);
        // `wire == loss_first` is inside the corrupt window: strictly older only.
        assert_eq!(pick_anchor(&view(&[9, 8]), 9), Some((1, 8)));
        // Tie keeps the first `refs` entry: `>`, not `>=`.
        assert_eq!(pick_anchor(&[(2, 7), (5, 7)], 9), Some((2, 7)));
        assert_eq!(pick_anchor(&[], 9), None);
    }

    /// A slot from an earlier unrepaired loss must not become a later loss's
    /// "known-good" anchor: without persisted distrust it is still resident and
    /// below the second start, so the picker would serve it as `recovery_anchor`.
    #[test]
    fn taint_sweep_excludes_slots_from_an_earlier_loss() {
        // Loss at 4 taints 4..7; a second report at 6 still sees them resident.
        let tainted_wires = [4i64, 5, 6, 7];

        let unswept = [0i64, 1, 2, 3, 4, 5, 6, 7];
        let (_, picked_wire) = pick_anchor(&view(&unswept), 6).expect("unswept picks something");
        assert!(
            tainted_wires.contains(&picked_wire),
            "precondition: without the sweep the anchor comes from the earlier loss window"
        );

        let mut wires = unswept;
        let plan = plan_slot_recovery(&view(&wires), 4, None);
        assert_eq!(plan.tainted, 0b1111_0000);
        assert_eq!(plan.anchor, Some((3, 3)));
        apply(&mut wires, plan.tainted);
        assert_eq!(wires, [0, 1, 2, 3, -1, -1, -1, -1]);
        let (slot, wire) = pick_anchor(&view(&wires), 6).expect("clean wires remain");
        assert_eq!((slot, wire), (3, 3), "newest clean survivor is wire 3");

        // Post-recovery refill: a later loss at 10 may anchor on 9; do not over-taint.
        wires[4] = 8;
        wires[5] = 9;
        wires[6] = 10;
        wires[7] = 11;
        let plan = plan_slot_recovery(&view(&wires), 10, None);
        assert_eq!(plan.anchor, Some((5, 9)), "wire 9 is post-recovery, clean");
        apply(&mut wires, plan.tainted);

        let mut all = [5i64, 6, 7, 8, 9, 10, 11, 12];
        let plan = plan_slot_recovery(&view(&all), 5, None);
        assert_eq!(plan.tainted, 0b1111_1111);
        assert_eq!(plan.anchor, None);
        apply(&mut all, plan.tainted);
        assert_eq!(pick_anchor(&view(&all), 5), None);
    }

    /// Wholesale withdrawal (`Encoder::distrust_references`) has no loss range,
    /// so every resident ref is dropped. The next pick must decline rather than
    /// serve an anchor over unrepaired damage.
    #[test]
    fn distrusting_every_reference_makes_the_next_anchor_pick_decline() {
        let mut wires = [4i64, 5, 6, 7, -1, -1, -1, -1];
        assert_eq!(
            pick_anchor(&view(&wires), 9),
            Some((3, 7)),
            "precondition: this table would happily anchor"
        );

        apply(&mut wires, u32::MAX);
        assert_eq!(
            pick_anchor(&view(&wires), 9),
            None,
            "every reference withdrawn → no anchor, caller falls through to its keyframe path"
        );
        // Persisted: any later loss, not only this one, still finds nothing.
        assert_eq!(pick_anchor(&view(&wires), 100), None);
    }

    /// Withdrawal is per-slot, not the session: a slot re-marked with a fresh
    /// frame (after the IDR flush that emptied the table) is a legal anchor again.
    #[test]
    fn a_re_marked_slot_restores_anchor_trust_after_a_full_withdrawal() {
        let mut wires = [4i64, 5, 6, 7, -1, -1, -1, -1];
        apply(&mut wires, u32::MAX);
        assert_eq!(pick_anchor(&view(&wires), 20), None);

        wires[0] = 14;
        wires[1] = 15;
        assert_eq!(
            pick_anchor(&view(&wires), 20),
            Some((1, 15)),
            "a re-marked slot is trusted again — the suppression is a few frames, not the session"
        );
    }

    /// A report never arrives at the loss: the client waits for the next frame to
    /// spot the gap, and the ask crosses the link. The ring keeps rolling. A ring
    /// shallower than that latency has overwritten every pre-loss picture by the
    /// time the ask lands, so it declines every loss and the session pays an IDR.
    #[test]
    fn the_ring_must_outlast_the_loss_report() {
        // Slot `w % depth` holds wire `w`, the newest `depth` frames.
        let ring = |depth: usize, newest: i64| -> Vec<(usize, i64)> {
            (0..depth)
                .map(|back| {
                    let w = newest - back as i64;
                    ((w as usize) % depth, w)
                })
                .collect()
        };
        // 1440p100 over Wi-Fi: frames 10213 and 10214 are lost, the client sees the
        // gap at 10215, and the ask reaches the encoder around 10217.
        let (loss, when_asked) = (10_213i64, 10_217i64);
        assert_eq!(
            pick_anchor(&ring(4, when_asked), loss),
            None,
            "four slots hold 10214..10217 — the anchor is already evicted"
        );
        assert_eq!(
            pick_anchor(&ring(8, when_asked), loss),
            Some(((10_212usize) % 8, 10_212)),
            "eight slots still hold the picture before the loss"
        );
    }
    /// A client that confirms a candidate a round trip later makes it the pin; the next frame
    /// becomes the candidate, and nothing changes while one awaits its confirmation.
    #[test]
    fn a_confirmed_candidate_becomes_the_pin() {
        let mut k = Kept {
            pin: Some(2),
            ..Kept::default()
        };
        let held = |_| true;
        let acked = |last| Some(crate::codec::Acked { last, mask: 0xffff });
        assert!(k.step(10, true, None, held));
        assert!(!k.step(11, true, acked(9).as_ref(), held));
        assert!(k.step(14, true, acked(10).as_ref(), held));
        assert_eq!(
            k,
            Kept {
                pin: Some(10),
                candidate: Some(14),
                confirmed: Some(10),
            }
        );
        // A pin that is the anchor for every unrecovered loss: older than 14's own loss.
        assert_eq!(pick_anchor(&[(0, 10), (1, 14)], 14), Some((0, 10)));
    }

    /// Over a 32-frame round trip the newest confirmation outruns the pin by more than its mask
    /// names, and the pin still answers. A pin no confirmation reached, or a tainted one, does
    /// not.
    #[test]
    fn a_confirmed_pin_outlives_the_mask() {
        let mut k = Kept::default();
        let mut past_the_mask = 0;
        for cur in 0..300 {
            let a = acked(cur - 32, 0xffff);
            k.step(cur, true, Some(&a), |_| true);
            let refs: Vec<(usize, i64)> =
                k.pin.into_iter().chain(k.candidate).enumerate().collect();
            if cur < 32 {
                assert_eq!(k.confirmed_pin(&refs), None, "frame {cur}");
                continue;
            }
            assert_eq!(k.confirmed_pin(&refs), k.pin.map(|w| (0, w)), "frame {cur}");
            assert!(k.pin.is_some(), "frame {cur}");
            past_the_mask += usize::from(pick_recovery(&refs, a.last + 1, Some(&a)).is_none());
        }
        assert!(past_the_mask > 100, "{past_the_mask}");
        assert_eq!(k.confirmed_pin(&[]), None, "no longer trusted");
        k = Kept::default();
        for cur in 0..=KEEP_ROTATE {
            k.step(cur, true, None, |_| true);
        }
        assert_eq!((k.pin, k.confirmed_pin(&[(0, 0)])), (Some(0), None));
    }

    /// With no confirmations the candidate rotates every [`KEEP_ROTATE`] frames. Stalled ones
    /// keep the confirmed pin until it leaves the reach; only then does the candidate rotate.
    #[test]
    fn kept_pictures_rotate_without_confirmations_and_age_out() {
        let held = |_| true;
        let mut k = Kept::default();
        k.step(0, true, None, held);
        assert!(!k.step(KEEP_ROTATE - 1, true, None, held));
        assert!(k.step(KEEP_ROTATE, true, None, held));
        assert_eq!(k.pin, Some(0));

        let stalled = Some(crate::codec::Acked { last: 1, mask: 0 });
        let mut k = Kept {
            pin: Some(1),
            ..Kept::default()
        };
        assert!(k.step(2, true, stalled.as_ref(), held));
        assert!(!k.step(KEEP_REACH, true, stalled.as_ref(), held));
        assert_eq!(k.pin, Some(1), "a stall keeps the confirmed pin");
        assert!(k.step(KEEP_REACH + 1, true, stalled.as_ref(), held));
        assert_eq!(
            k.pin,
            Some(2),
            "the candidate rotates in once the pin ages out"
        );
        let mut k = Kept {
            pin: Some(1),
            ..Kept::default()
        };
        k.step(KEEP_REACH + 1, false, None, held);
        assert_eq!(k.pin, None, "a pin past the reach is dropped");
    }

    /// A picture the backend no longer holds (a taint, an IDR, an eviction) leaves the pair,
    /// and a frame that will not be clean is never kept.
    #[test]
    fn kept_pictures_follow_what_the_backend_holds() {
        let mut k = Kept {
            pin: Some(3),
            candidate: Some(5),
            ..Kept::default()
        };
        assert!(k.step(6, true, None, |w| w != 5));
        assert_eq!(
            k,
            Kept {
                pin: Some(3),
                candidate: Some(6),
                ..Kept::default()
            }
        );
        let mut k = Kept {
            pin: Some(3),
            ..Kept::default()
        };
        assert!(
            !k.step(7, false, None, |_| true),
            "a dirty wave frame is not kept"
        );
        assert!(k.holds(3) && !k.holds(7));
    }
}
