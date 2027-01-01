//! The paced drain's step: per pass, the window presents at its aim, parks the present
//! behind the glass gate, or waits. Pure over the slot pick and the gate; the run loop
//! samples the window's [`PaceFacts`] and each side's [`SideFacts`], calls
//! [`PaceState::step`] and performs the [`PaceAction`].
//!
//! A lone side keeps its own departure: smoothness a lead ahead of its aim, latency as early
//! as the present before it allows. With several sides the window presents once per latch
//! slot, a lead ahead of it, and every side whose frame is due by then puts it in; the
//! others show their last picture. No side's frame waits for another side's.
//!
//! [`PaceState::wait`] is how long the loop sleeps after any pass, read as its wake: the
//! wake and the present decision share one rule, so neither can oversleep a frame past the
//! instant it goes out.
//!
//! Pinned by the table tests below.

use crate::present_pace::{Cadence, PresentGate, SourcePacer};
use crate::slot_pick::{Departure, Pick, SlotPick};
use crate::vk::BusyOn;
use std::time::Duration;

/// The housekeeping sleep of a loop with nothing due.
const TICK: Duration = Duration::from_millis(15);
/// Short waits sleep in slices (`wait_event`), so this is what a due time may slip by.
const FLOOR: Duration = Duration::from_micros(200);

/// What one pass knows of the window when it decides.
pub(crate) struct PaceFacts {
    pub(crate) now_ns: u64,
    /// The latch clock's period.
    pub(crate) period_ns: u64,
    /// Presents in flight that the glass has not shown yet.
    pub(crate) outstanding: usize,
    /// The session paces at all; the arrival presenter does not.
    pub(crate) pacing: bool,
    /// The present mode queues (the FIFO family).
    pub(crate) fifo: bool,
    /// A glass clock reports the presents.
    pub(crate) glass: bool,
    /// Its stamps are the vblank waiter's estimate.
    pub(crate) estimated: bool,
    /// A stamp has anchored the latch clock: its slots are real latches.
    pub(crate) anchored: bool,
    /// The refresh verdict pacing follows.
    pub(crate) verdict: Cadence,
}

/// What one pass knows of a side.
pub(crate) struct SideFacts {
    /// When the side's front frame is due; `None`: its store is empty.
    pub(crate) front_due_ns: Option<u64>,
    /// The side's stream's frame interval; 0 when unknown.
    pub(crate) source_period_ns: u64,
    /// The intents as the side's pacer resolved them this pass.
    pub(crate) smoothing: bool,
    pub(crate) paces_latency: bool,
    pub(crate) free_running: bool,
}

impl SideFacts {
    /// A paced intent on an anchored grid: the side's frames are aimed at latch slots.
    pub(crate) fn on_grid(&self, anchored: bool) -> bool {
        (self.smoothing || self.paces_latency) && !self.free_running && anchored
    }
}

/// One side in a pass. The caller hands it in with no frame.
pub(crate) struct SideStep<'a, T> {
    pub(crate) facts: SideFacts,
    /// Pops the side's store by its own due rule.
    pub(crate) take: &'a mut dyn FnMut() -> Option<T>,
    /// The frame the pass took for the present; `None`: the side shows its last picture.
    pub(crate) frame: Option<T>,
}

/// What a pass does with the window's present. Its frames are in the sides.
pub(crate) enum PaceAction {
    /// Present now. `aim_ns` is the latch it is aimed at; 0 off the grid.
    Vend { aim_ns: u64 },
    /// The glass gate holds it: each frame back to its side's store, its aim kept.
    Park,
    /// Nothing goes out this pass; [`PaceState::wait`] says for how long.
    Wait,
}

/// What holds the present between two passes.
#[derive(Default)]
enum Hold {
    #[default]
    Free,
    Parked,
    Busy(BusyOn),
}

/// The step's memory between passes.
#[derive(Default)]
pub(crate) struct PaceState {
    /// [`SlotPick::last_target_ns`] before this pass's pick; a frame put back rewinds to it.
    mark: u64,
    hold: Hold,
    /// The instant the front frame goes out, from this pass's pick; 0 when none waits.
    present_ns: u64,
}

impl PaceState {
    /// This pass's decision, one present for every side. A lone side with a paced intent on
    /// an anchored grid aims its frame at a latch slot, one frame per slot: smoothness sends
    /// it a lead ahead of the slot, latency as early as the present before it allows. With
    /// several sides an anchored window aims a present at a slot a lead ahead of it, planned
    /// from the earliest front frame; an older front plans for the next latch it can still
    /// make. Off the grid the present takes whatever the stores release. Each side's `take`
    /// runs once the present goes; `slot_after` is the latch clock's next slot.
    pub(crate) fn step<T>(
        &mut self,
        slots: &mut SlotPick,
        gate: &mut PresentGate,
        f: &PaceFacts,
        sides: &mut [SideStep<'_, T>],
        slot_after: impl Fn(u64) -> u64,
    ) -> PaceAction {
        self.hold = Hold::Free;
        self.present_ns = 0;
        self.mark = slots.last_target_ns();
        let (on_grid, departure, front_due_ns) = match &*sides {
            [s] => {
                let departure = if s.facts.smoothing {
                    Departure::AtLead
                } else {
                    Departure::Early {
                        in_flight: f.outstanding,
                        source_period_ns: s.facts.source_period_ns,
                    }
                };
                (s.facts.on_grid(f.anchored), departure, s.facts.front_due_ns)
            }
            _ => {
                let floor = f.now_ns.saturating_sub(slots.lead_ns(f.period_ns));
                let front = sides.iter().filter_map(|s| s.facts.front_due_ns).min();
                (f.anchored, Departure::AtLead, front.map(|d| d.max(floor)))
            }
        };
        let mut take = || {
            let mut any = false;
            for s in sides.iter_mut() {
                s.frame = (s.take)();
                any |= s.frame.is_some();
            }
            any.then_some(())
        };
        let taken = if on_grid {
            match slots.pick(
                f.now_ns,
                f.period_ns,
                front_due_ns,
                departure,
                slot_after,
                take,
            ) {
                Pick::Vend(()) => true,
                Pick::At(present_ns) => {
                    self.present_ns = present_ns;
                    false
                }
                Pick::Empty => false,
            }
        } else {
            take().is_some()
        };
        if !taken {
            return PaceAction::Wait;
        }
        if gated(f) && !gate.open(f.outstanding, f.now_ns) {
            slots.rewind(self.mark);
            self.hold = Hold::Parked;
            return PaceAction::Park;
        }
        let aim_ns = if on_grid { slots.last_target_ns() } else { 0 };
        PaceAction::Vend { aim_ns }
    }

    /// The presenter found `on` busy for the present. `returned`: a frame went back to its
    /// store, so the slot is free again.
    pub(crate) fn note_busy(&mut self, slots: &mut SlotPick, on: BusyOn, returned: bool) {
        if returned {
            slots.rewind(self.mark);
        }
        self.hold = Hold::Busy(on);
    }

    /// The presenter holds this pass's present for a retry.
    pub(crate) fn is_busy(&self) -> bool {
        matches!(self.hold, Hold::Busy(_))
    }

    /// The loop's sleep. The presenter's fence wait is the pace, so a busy fence turns
    /// straight around; a full swapchain needs a refresh to pass. A parked present sleeps to
    /// the tick: the waiter's wake reopens the gate, the stale force-open the tick. A present
    /// whose pick named an instant sleeps to it, a paced front frame to its due time, at
    /// least the floor; anything else, the tick. `front_due_ns` is the earliest front frame
    /// of a paced side, `paced` whether any side paces.
    pub(crate) fn wait(&self, now_ns: u64, front_due_ns: Option<u64>, paced: bool) -> Duration {
        let at = match self.hold {
            Hold::Busy(BusyOn::Fence) => return Duration::ZERO,
            Hold::Busy(BusyOn::Acquire) => return Duration::from_millis(1),
            Hold::Parked => return TICK,
            Hold::Free if self.present_ns > 0 => self.present_ns,
            Hold::Free => match front_due_ns {
                Some(due) if paced => due,
                _ => return TICK,
            },
        };
        Duration::from_nanos(at.saturating_sub(now_ns)).clamp(FLOOR, TICK)
    }
}

/// The FIFO glass budget applies: one undisplayed present in flight, so the swapchain's
/// own FIFO never becomes a standing queue. An estimate counts only at the mode rate,
/// where that queue stands two deep; under variable refresh nothing queues.
fn gated(f: &PaceFacts) -> bool {
    f.pacing
        && f.fifo
        && f.glass
        && (!f.estimated || f.verdict == Cadence::Fixed)
        && f.verdict != Cadence::Variable
}

/// The pick waits until the GPU has drawn the last present: a latency frame is due on a
/// variable panel, where no slot holds it. Picked before that wait, the frame ages through it
/// while newer ones land. On a grid the slot pick holds the frame in its store. `fifo`: the
/// present mode queues, and its pick does not wait.
pub(crate) fn waits_for_gpu(
    fifo: bool,
    pacer: &SourcePacer,
    front_due_ns: Option<u64>,
    now_ns: u64,
) -> bool {
    let off_grid = pacer.paces_latency() && pacer.free_running();
    !fifo && off_grid && front_due_ns.is_some_and(|due| due <= now_ns)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::present_pace::{pull_in, FrameStore};

    const US: u64 = 1_000;
    /// A 100 Hz grid anchored at 0, as `LatchClock::next_slot_after` reckons it.
    const PERIOD: u64 = 10_000 * US;

    fn slot_after(t: u64) -> u64 {
        (t / PERIOD + 1) * PERIOD
    }

    /// The session's intent, resolved by a real pacer from the verdict and the stamps.
    #[derive(Clone, Copy)]
    enum Intent {
        /// Smoothness on a measured grid.
        Smooth,
        /// Smoothness on a measured VRR panel.
        SmoothVrr,
        /// Smoothness on the vblank waiter's estimate, under this verdict.
        SmoothEstimated(Cadence),
        /// Smoothness before the first glass stamp: no grid yet.
        SmoothUnanchored,
        /// Latency on a fixed grid.
        Latency,
        /// Latency on a measured VRR panel.
        LatencyVrr,
        /// Latency with no glass clock at all.
        LatencyNoGrid,
    }

    /// A frame is `(id, due)`: µs in the table, ns in the store.
    type Frame = (u32, i64);
    const fn in_ns((id, due_us): Frame) -> Frame {
        (id, due_us * 1_000)
    }

    #[derive(Debug, PartialEq)]
    enum Want {
        /// Frame id, aim µs.
        Vend(u32, u64),
        Park,
        Wait,
    }

    struct Pass {
        now_us: u64,
        outstanding: usize,
        /// Taken in before the pass.
        lands: Option<Frame>,
        /// The presenter comes back busy on the vended frame.
        busy: Option<BusyOn>,
        want: Want,
        /// The loop's sleep after the pass, µs.
        wake_us: u64,
    }

    fn pass(now_us: u64, outstanding: usize, want: Want, wake_us: u64) -> Pass {
        Pass {
            now_us,
            outstanding,
            lands: None,
            busy: None,
            want,
            wake_us,
        }
    }

    struct Row {
        name: &'static str,
        intent: Intent,
        /// The store before the first pass.
        frames: &'static [Frame],
        /// Overrides the gate's facts: `(pacing, fifo)`.
        gate: (bool, bool),
        /// The stream's frame interval, µs; 0: unknown.
        source_us: u64,
        passes: Vec<Pass>,
    }

    /// The run loop's take: at a slot under latency the newest due frame wins, else the
    /// store's own rule.
    fn taker(
        store: &mut FrameStore<Frame>,
        newest: bool,
        now: u64,
    ) -> impl FnMut() -> Option<Frame> + '_ {
        let due = move |f: &Frame| f.1 <= now as i64;
        move || {
            if newest {
                store.take_newest_due(due)
            } else {
                store.take(due)
            }
        }
    }

    /// Drive the step through a row's passes, as the one side of the window, and perform
    /// each action as the run loop does.
    fn run(row: Row) {
        let smoothing = !matches!(
            row.intent,
            Intent::Latency | Intent::LatencyVrr | Intent::LatencyNoGrid
        );
        let (verdict, estimated) = match row.intent {
            Intent::Smooth | Intent::Latency => (Cadence::Fixed, false),
            Intent::SmoothVrr | Intent::LatencyVrr => (Cadence::Variable, false),
            Intent::SmoothEstimated(v) => (v, true),
            Intent::SmoothUnanchored | Intent::LatencyNoGrid => (Cadence::Unknown, false),
        };
        let glass = !matches!(row.intent, Intent::LatencyNoGrid);
        let anchored = glass && !matches!(row.intent, Intent::SmoothUnanchored);
        let mut pacer = SourcePacer::new(false, true);
        // The shell's grid: glass stamps that are not an estimate.
        pacer.follow(verdict, glass && !estimated, smoothing);
        let mut store: FrameStore<Frame> = FrameStore::new(if smoothing { 2 } else { 0 });
        store.set_paced(pacer.paces_latency());
        for &f in row.frames {
            store.submit(in_ns(f));
        }
        let (mut pace, mut slots) = (PaceState::default(), SlotPick::default());
        let mut gate = PresentGate::default();
        let paced = smoothing || pacer.paces_latency();
        let front_due = |s: &FrameStore<Frame>| s.front().map(|f| f.1.max(0) as u64);
        for (i, p) in row.passes.into_iter().enumerate() {
            if let Some(f) = p.lands {
                store.submit(in_ns(f));
            }
            let now = p.now_us * US;
            let facts = PaceFacts {
                now_ns: now,
                period_ns: PERIOD,
                outstanding: p.outstanding,
                pacing: row.gate.0,
                fifo: row.gate.1,
                glass,
                estimated,
                anchored,
                verdict,
            };
            let side = SideFacts {
                front_due_ns: front_due(&store),
                source_period_ns: row.source_us * US,
                smoothing,
                paces_latency: pacer.paces_latency(),
                free_running: pacer.free_running(),
            };
            let newest = side.on_grid(anchored) && !smoothing;
            let (action, frame) = {
                let mut take = taker(&mut store, newest, now);
                let mut sides = [SideStep {
                    facts: side,
                    take: &mut take,
                    frame: None,
                }];
                let action = pace.step(&mut slots, &mut gate, &facts, &mut sides, slot_after);
                let [SideStep { frame, .. }] = sides;
                (action, frame)
            };
            let got = match (action, frame) {
                (PaceAction::Vend { aim_ns }, Some(frame)) => {
                    if let Some(on) = p.busy {
                        store.put_back(frame);
                        pace.note_busy(&mut slots, on, true);
                    } else {
                        gate.note_present(now);
                    }
                    Want::Vend(frame.0, aim_ns / US)
                }
                (PaceAction::Park, Some(frame)) => {
                    store.put_back(frame);
                    Want::Park
                }
                (PaceAction::Wait, None) => Want::Wait,
                _ => panic!("{}: pass {i}: a present without its frame", row.name),
            };
            assert_eq!(got, p.want, "{}: pass {i}", row.name);
            assert_eq!(pace.is_busy(), p.busy.is_some(), "{}: pass {i}", row.name);
            let wake = pace.wait(now, front_due(&store), paced);
            assert_eq!(
                wake.as_micros() as u64,
                p.wake_us,
                "{}: the sleep after pass {i}",
                row.name
            );
        }
    }

    /// Each row names what it pins.
    #[test]
    fn the_paced_drain_steps_by_the_table() {
        use Intent::*;
        use Want::*;
        const GATED: (bool, bool) = (true, true);
        let tick = TICK.as_micros() as u64;
        let rows = [
            Row {
                name: "a frame sleeps to its present instant, a lead ahead of its aim",
                intent: Smooth,
                frames: &[(0, 12_000)],
                gate: GATED,
                source_us: 0,
                // Due 12 + lead 5 = 17 → the latch at 20; out at 15.
                passes: vec![
                    pass(12_000, 0, Wait, 3_000),
                    pass(15_000, 0, Vend(0, 20_000), tick),
                ],
            },
            Row {
                name: "no anchor yet: the frame goes out at its due time, unaimed",
                intent: SmoothUnanchored,
                frames: &[(0, 12_000)],
                gate: GATED,
                source_us: 0,
                passes: vec![
                    pass(11_000, 0, Wait, 1_000),
                    pass(12_000, 0, Vend(0, 0), tick),
                ],
            },
            Row {
                name: "a far due time sleeps one tick",
                intent: Smooth,
                frames: &[(0, 40_000)],
                gate: GATED,
                source_us: 0,
                passes: vec![pass(12_000, 0, Wait, tick)],
            },
            Row {
                name: "past its present instant the open gate vends it at once",
                intent: Smooth,
                frames: &[(0, 12_000)],
                gate: GATED,
                source_us: 0,
                passes: vec![pass(17_000, 0, Vend(0, 20_000), tick)],
            },
            Row {
                name: "one frame per slot; the next sleeps to its own instant",
                intent: Smooth,
                frames: &[(0, 12_000), (1, 13_000)],
                gate: GATED,
                source_us: 0,
                // Frame 1 would aim at 20 too: it takes 30 and goes out at 25.
                passes: vec![
                    pass(15_000, 0, Vend(0, 20_000), 200),
                    pass(15_200, 0, Wait, 9_800),
                    pass(25_000, 0, Vend(1, 30_000), tick),
                ],
            },
            Row {
                name: "R4-1: the closed gate parks it, keeps its aim, sleeps to the tick",
                intent: Smooth,
                frames: &[(0, 12_000)],
                gate: GATED,
                source_us: 0,
                passes: vec![
                    pass(15_000, 1, Park, tick),
                    pass(15_200, 1, Park, tick),
                    pass(18_000, 0, Vend(0, 20_000), tick),
                ],
            },
            Row {
                name: "busy on the fence: it goes back, its aim kept, the loop turns around",
                intent: Smooth,
                frames: &[(0, 12_000)],
                gate: GATED,
                source_us: 0,
                passes: vec![
                    Pass {
                        busy: Some(BusyOn::Fence),
                        ..pass(15_000, 0, Vend(0, 20_000), 0)
                    },
                    pass(15_100, 0, Vend(0, 20_000), tick),
                ],
            },
            Row {
                name: "busy on acquire: the loop waits a millisecond",
                intent: Smooth,
                frames: &[(0, 12_000)],
                gate: GATED,
                source_us: 0,
                passes: vec![
                    Pass {
                        busy: Some(BusyOn::Acquire),
                        ..pass(15_000, 0, Vend(0, 20_000), 1_000)
                    },
                    pass(16_000, 0, Vend(0, 20_000), tick),
                ],
            },
            Row {
                name: "R4-7: estimated stamps vend at the due time, no aim, no gate",
                intent: SmoothEstimated(Cadence::Unknown),
                frames: &[(0, 12_000)],
                gate: GATED,
                source_us: 0,
                passes: vec![
                    pass(11_000, 1, Wait, 1_000),
                    pass(12_000, 1, Vend(0, 0), tick),
                ],
            },
            Row {
                name: "estimated stamps on a fixed panel gate, still with no aim",
                intent: SmoothEstimated(Cadence::Fixed),
                frames: &[(0, 12_000)],
                gate: GATED,
                source_us: 0,
                passes: vec![
                    pass(12_000, 1, Park, tick),
                    pass(12_500, 0, Vend(0, 0), tick),
                ],
            },
            Row {
                name: "free-running on measured VRR vends at the due time, ungated",
                intent: SmoothVrr,
                frames: &[(0, 12_345)],
                gate: GATED,
                source_us: 0,
                passes: vec![
                    pass(12_000, 1, Wait, 345),
                    pass(12_345, 1, Vend(0, 0), tick),
                ],
            },
            Row {
                name: "no frame sleeps the tick",
                intent: Smooth,
                frames: &[],
                gate: GATED,
                source_us: 0,
                passes: vec![pass(12_000, 0, Wait, tick)],
            },
            Row {
                name: "latency with no glass clock vends on arrival, whatever its due time",
                intent: LatencyNoGrid,
                frames: &[(0, 90_000)],
                gate: GATED,
                source_us: 0,
                passes: vec![pass(12_000, 0, Vend(0, 0), tick)],
            },
            Row {
                name: "latency on a fixed grid goes out at its due time, aimed like smoothing",
                intent: Latency,
                frames: &[(0, 12_000)],
                gate: (true, false),
                source_us: 0,
                passes: vec![
                    pass(11_000, 0, Wait, 1_000),
                    pass(12_000, 0, Vend(0, 20_000), tick),
                ],
            },
            Row {
                name: "a successor early by jitter waits for the latch of the present before",
                intent: Latency,
                frames: &[(0, 12_000), (1, 14_000)],
                gate: (true, false),
                source_us: 0,
                passes: vec![
                    pass(12_000, 0, Vend(0, 20_000), 2_000),
                    pass(14_000, 1, Wait, 6_000),
                    pass(20_000, 1, Vend(1, 30_000), tick),
                ],
            },
            Row {
                name: "once the present before it is on glass a waiting frame goes out",
                intent: Latency,
                // Frame 0 made the latch before its aim, so the aimed one is free.
                frames: &[(0, 6_000), (1, 14_500)],
                gate: (true, false),
                source_us: 0,
                passes: vec![
                    pass(6_000, 0, Vend(0, 20_000), 8_500),
                    pass(14_500, 1, Wait, 5_500),
                    pass(15_000, 0, Vend(1, 20_000), tick),
                ],
            },
            Row {
                name: "a frame ahead of the panel takes the latch of the present before",
                intent: Latency,
                frames: &[(0, 12_000), (1, 13_000)],
                gate: (true, false),
                source_us: 0,
                passes: vec![
                    pass(12_000, 0, Vend(0, 20_000), 1_000),
                    pass(13_000, 1, Vend(1, 20_000), tick),
                ],
            },
            Row {
                name: "of several frames due the newest goes out",
                intent: Latency,
                frames: &[(0, 12_000), (1, 13_000), (2, 14_000)],
                gate: GATED,
                source_us: 0,
                passes: vec![pass(15_000, 0, Vend(2, 20_000), tick)],
            },
            Row {
                name: "a stream above the panel rate waits for the newer frame",
                intent: Latency,
                frames: &[(0, 16_000)],
                gate: (true, false),
                source_us: 5_000,
                // Due 16 + lead 5 → the latch at 30; the next frame is due by 25.
                passes: vec![
                    pass(16_000, 0, Wait, 9_000),
                    Pass {
                        lands: Some((1, 21_000)),
                        ..pass(25_000, 0, Vend(1, 30_000), tick)
                    },
                ],
            },
            Row {
                name: "a parked frame goes out ahead of a successor not yet due",
                intent: Latency,
                frames: &[(0, 0)],
                gate: GATED,
                source_us: 0,
                // Due 0 + lead 5 → the latch at 10.
                passes: vec![
                    pass(5_000, 1, Park, tick),
                    Pass {
                        lands: Some((1, 20_000)),
                        ..pass(6_000, 0, Vend(0, 10_000), 14_000)
                    },
                ],
            },
            Row {
                name: "paced latency holds a lone frame to its due time; a successor frees it",
                intent: LatencyVrr,
                frames: &[(0, 12_000)],
                gate: GATED,
                source_us: 0,
                passes: vec![
                    pass(11_000, 0, Wait, 1_000),
                    Pass {
                        lands: Some((1, 20_000)),
                        ..pass(11_500, 0, Vend(0, 0), 8_500)
                    },
                    pass(20_000, 0, Vend(1, 0), tick),
                ],
            },
            Row {
                name: "an arrival session never gates",
                intent: Smooth,
                frames: &[(0, 12_000)],
                gate: (false, true),
                source_us: 0,
                passes: vec![pass(15_000, 1, Vend(0, 20_000), tick)],
            },
            Row {
                name: "a mode that cannot queue never gates",
                intent: Smooth,
                frames: &[(0, 12_000)],
                gate: (true, false),
                source_us: 0,
                passes: vec![pass(15_000, 1, Vend(0, 20_000), tick)],
            },
        ];
        for row in rows {
            run(row);
        }
    }

    /// 120 fps on a variable panel at 9 ms of GPU a frame, through the shell's order: intake,
    /// the wait for the GPU, intake, the step, the present's own wait. The GPU never rests,
    /// and each frame goes out before its successor lands.
    #[test]
    fn a_slow_gpu_gets_the_newest_frame_on_a_variable_panel() {
        const SOURCE: u64 = 8_333 * US;
        const DRAW: u64 = 9_000 * US;
        let mut pacer = SourcePacer::new(false, true);
        pacer.follow(Cadence::Variable, true, false);
        let mut store: FrameStore<Frame> = FrameStore::new(0);
        store.set_paced(pacer.paces_latency());
        let (mut pace, mut slots) = (PaceState::default(), SlotPick::default());
        let mut gate = PresentGate::default();
        let lands = |id: u32| u64::from(id) * SOURCE;
        let mut next = 0;
        let mut intake = |store: &mut FrameStore<Frame>, now: u64| {
            while lands(next) <= now {
                store.submit((next, lands(next) as i64));
                next += 1;
            }
            next
        };
        let front_due = |s: &FrameStore<Frame>| s.front().map(|f| f.1 as u64);
        // When the GPU is done with the last present, and each frame's age as it goes out.
        let (mut now, mut drawn, mut ages) = (0, 0, Vec::new());
        while now < 120 * SOURCE {
            let mut ahead = intake(&mut store, now);
            if waits_for_gpu(false, &pacer, front_due(&store), now) {
                now = now.max(drawn);
                ahead = intake(&mut store, now);
            }
            let facts = PaceFacts {
                now_ns: now,
                period_ns: SOURCE,
                outstanding: 2,
                pacing: true,
                fifo: false,
                glass: true,
                estimated: false,
                anchored: true,
                verdict: Cadence::Variable,
            };
            let side = SideFacts {
                front_due_ns: front_due(&store),
                source_period_ns: SOURCE,
                smoothing: false,
                paces_latency: pacer.paces_latency(),
                free_running: pacer.free_running(),
            };
            let mut take = taker(&mut store, side.on_grid(true), now);
            let mut sides = [SideStep {
                facts: side,
                take: &mut take,
                frame: None,
            }];
            pace.step(&mut slots, &mut gate, &facts, &mut sides, slot_after);
            let [SideStep { frame, .. }] = sides;
            let Some((id, _)) = frame else {
                now = lands(ahead);
                continue;
            };
            now = now.max(drawn);
            ages.push(now - lands(id));
            drawn = now + DRAW;
        }
        let oldest_us = ages.iter().max().map(|age| age / US);
        assert!(
            oldest_us < Some(SOURCE / US),
            "a frame {oldest_us:?} us old"
        );
        assert!(ages.len() as u64 >= 120 * SOURCE / DRAW, "{}", ages.len());
    }

    /// The grid, FIFO, smoothness and a frame not yet due keep the pick ahead of the GPU wait.
    #[test]
    fn only_a_due_latency_frame_off_the_grid_waits_for_the_gpu() {
        use Cadence::*;
        // (verdict, smoothing, fifo, due) → waits, at 10.
        for (verdict, smoothing, fifo, due, want) in [
            (Variable, false, false, Some(10), true),
            (Variable, false, false, Some(11), false),
            (Variable, false, false, None, false),
            (Variable, false, true, Some(10), false),
            (Variable, true, false, Some(10), false),
            (Fixed, false, false, Some(10), false),
            (Fixed, true, false, Some(10), false),
            (Unknown, false, false, Some(10), false),
        ] {
            let mut pacer = SourcePacer::new(false, true);
            pacer.follow(verdict, true, smoothing);
            assert_eq!(
                waits_for_gpu(fifo, &pacer, due, 10),
                want,
                "{verdict:?}, smoothing {smoothing}, fifo {fifo}, due {due:?}"
            );
        }
    }

    /// With several sides, a front frame overdue past a lead is aimed at the next latch it
    /// can still make, not at one already gone.
    #[test]
    fn an_overdue_side_aims_at_a_latch_still_ahead() {
        let facts = PaceFacts {
            now_ns: 95_000 * US,
            period_ns: PERIOD,
            outstanding: 0,
            pacing: true,
            fifo: true,
            glass: true,
            estimated: false,
            anchored: true,
            verdict: Cadence::Fixed,
        };
        let side = |front_due_ns| SideFacts {
            front_due_ns,
            source_period_ns: 0,
            smoothing: true,
            paces_latency: false,
            free_running: false,
        };
        let (mut a, mut b) = (|| Some((0, 0)), || None);
        let mut sides = [
            SideStep {
                facts: side(Some(0)),
                take: &mut a,
                frame: None,
            },
            SideStep {
                facts: side(None),
                take: &mut b,
                frame: None,
            },
        ];
        let (mut pace, mut slots) = (PaceState::default(), SlotPick::default());
        let mut gate = PresentGate::default();
        match pace.step(&mut slots, &mut gate, &facts, &mut sides, slot_after) {
            PaceAction::Vend { aim_ns } => assert_eq!(aim_ns, 100_000 * US),
            _ => panic!("the overdue frame goes out"),
        }
        assert_eq!(sides.map(|s| s.frame), [Some((0, 0)), None]);
    }

    /// 60 fps on a 60 Hz grid. For a second and a half the frames land only in batches
    /// 130 ms apart, and their due times run out past every store's depth. In the second
    /// after, most refreshes still get a frame at every depth and arrival phase. A store
    /// that only drops its oldest frame shows none.
    #[test]
    fn after_late_batches_every_store_keeps_the_picture_moving() {
        const P60: u64 = 16_666_667;
        const BATCH: u64 = 130_000 * US;
        let slot_after = |t: u64| (t / P60 + 1) * P60;
        let late = 2_000_000 * US..3_500_000 * US;
        let lands = |k: u32, phase: u64| {
            let on_beat = u64::from(k) * P60 + phase + u64::from(k * 7 % 5) * 1_000 * US;
            match late.contains(&on_beat) {
                true => (on_beat / BATCH + 1) * BATCH,
                false => on_beat,
            }
        };
        for (capacity, phase) in (0..=3).flat_map(|c| (0..16).map(move |ms| (c, ms * 1_000 * US))) {
            let smoothing = capacity > 0;
            let mut pacer = SourcePacer::new(true, true);
            pacer.follow(Cadence::Fixed, true, smoothing);
            let mut store: FrameStore<Frame> = FrameStore::new(capacity);
            store.set_paced(pacer.paces_latency());
            let mut slots = SlotPick::default();
            let (mut k, mut now, mut aims) = (0u32, 0, Vec::<u64>::new());
            while now < 4_700_000 * US {
                while lands(k, phase) <= now {
                    let pts = u64::from(k) * P60;
                    let due = pacer.due_ns(smoothing, pts, lands(k, phase), P60 as i64);
                    store.submit_paced((k, due.unwrap()), |f| {
                        pull_in(&mut f.1, now as i64, P60 as i64)
                    });
                    k += 1;
                }
                // An ideal panel: a present is on glass at its aim.
                let departure = match smoothing {
                    true => Departure::AtLead,
                    false => Departure::Early {
                        in_flight: aims.iter().filter(|&&aim| aim > now).count(),
                        source_period_ns: P60,
                    },
                };
                let front = store.front().map(|f| f.1.max(0) as u64);
                let take = taker(&mut store, !smoothing, now);
                if let Pick::Vend(_) = slots.pick(now, P60, front, departure, slot_after, take) {
                    aims.push(slots.last_target_ns());
                }
                now += 250 * US;
            }
            // A frame that took over its predecessor's latch shows in its place.
            aims.dedup();
            let after = late.end + 100_000 * US..late.end + 1_100_000 * US;
            let shown = aims.iter().filter(|aim| after.contains(aim)).count();
            assert!(
                shown > 30,
                "buffer {capacity}, phase {phase}: {shown} of 60"
            );
        }
    }

    /// Two sides at 60 and 40 fps on a fixed 60 Hz grid, under either intent. Every refresh
    /// takes one present; the 60 fps side shows each frame on the refresh after it is due;
    /// the 40 fps side shows each frame for one or two refreshes. Every frame goes out at
    /// the latch it takes alone, so neither side's frame waits for the other side's.
    #[test]
    fn two_sides_share_one_present_per_refresh() {
        const P60: u64 = 16_666_667;
        // A frame lands this long before it is due: the cushion its pacer holds it for.
        const EARLY: u64 = 6_000 * US;
        let slot_after = |t: u64| (t / P60 + 1) * P60;
        // Each side's frames as `(id, due ns)`.
        let streams: [Vec<Frame>; 2] = [
            (0..60u32)
                .map(|k| (k, (u64::from(k) * P60 + 2_000 * US) as i64))
                .collect(),
            (0..40u32)
                .map(|j| (100 + j, (u64::from(j) * 25_000 * US + 3_000 * US) as i64))
                .collect(),
        ];
        for smoothing in [true, false] {
            let mut pacer = SourcePacer::new(false, true);
            pacer.follow(Cadence::Fixed, true, smoothing);
            let mut stores = [(); 2].map(|_| {
                let mut s: FrameStore<Frame> = FrameStore::new(if smoothing { 2 } else { 0 });
                s.set_paced(pacer.paces_latency());
                s
            });
            let (mut pace, mut slots) = (PaceState::default(), SlotPick::default());
            let mut gate = PresentGate::default();
            let lead = slots.lead_ns(P60);
            let mut landed = [0usize; 2];
            // Each present's aim and the frame it carried of each side.
            let mut presents: Vec<(u64, [Option<u32>; 2])> = Vec::new();
            let mut now = 0;
            while now < 61 * P60 {
                for (store, (frames, next)) in
                    stores.iter_mut().zip(streams.iter().zip(&mut landed))
                {
                    while let Some(&f) = frames.get(*next).filter(|f| f.1 as u64 <= now + EARLY) {
                        store.submit(f);
                        *next += 1;
                    }
                }
                let facts = PaceFacts {
                    now_ns: now,
                    period_ns: P60,
                    // An ideal panel: a present is on glass at its aim.
                    outstanding: presents.iter().filter(|p| p.0 > now).count(),
                    pacing: true,
                    fifo: true,
                    glass: true,
                    estimated: false,
                    anchored: true,
                    verdict: Cadence::Fixed,
                };
                let [fa, fb] = stores.each_ref().map(|s| SideFacts {
                    front_due_ns: s.front().map(|f| f.1 as u64),
                    source_period_ns: 0,
                    smoothing,
                    paces_latency: pacer.paces_latency(),
                    free_running: pacer.free_running(),
                });
                let newest = fa.on_grid(true) && !smoothing;
                let (action, carried) = {
                    let [sa, sb] = &mut stores;
                    let (mut ta, mut tb) = (taker(sa, newest, now), taker(sb, newest, now));
                    let mut sides = [
                        SideStep {
                            facts: fa,
                            take: &mut ta,
                            frame: None,
                        },
                        SideStep {
                            facts: fb,
                            take: &mut tb,
                            frame: None,
                        },
                    ];
                    let action = pace.step(&mut slots, &mut gate, &facts, &mut sides, slot_after);
                    (action, sides.map(|s| s.frame))
                };
                match action {
                    PaceAction::Vend { aim_ns } => {
                        gate.note_present(now);
                        for f in carried.iter().flatten() {
                            let alone = slot_after(f.1 as u64 + lead - 1);
                            assert_eq!(aim_ns, alone, "smoothing {smoothing}: frame {}", f.0);
                        }
                        presents.push((aim_ns, carried.map(|f| f.map(|f| f.0))));
                    }
                    PaceAction::Park => panic!("smoothing {smoothing}: parked at {now} ns"),
                    PaceAction::Wait => assert!(carried.iter().all(Option::is_none)),
                }
                let front = stores
                    .iter()
                    .filter_map(|s| s.front())
                    .map(|f| f.1 as u64)
                    .min();
                let wake = pace.wait(now, front, true).as_nanos() as u64;
                let lands = streams
                    .iter()
                    .zip(landed)
                    .filter_map(|(frames, next)| frames.get(next))
                    .map(|f| f.1 as u64 - EARLY)
                    .min()
                    .unwrap_or(u64::MAX);
                now = (now + wake).min(lands.max(now + 1));
            }
            let aims: Vec<u64> = presents.iter().map(|p| p.0).collect();
            let refreshes: Vec<u64> = (1..=60).map(|k| k * P60).collect();
            assert_eq!(
                aims, refreshes,
                "smoothing {smoothing}: one present per refresh"
            );
            let fast: Vec<Option<u32>> = presents.iter().map(|p| p.1[0]).collect();
            let every: Vec<Option<u32>> = (0..60).map(Some).collect();
            assert_eq!(fast, every, "smoothing {smoothing}: the 60 fps side");
            let slow: Vec<(u64, u32)> = presents
                .iter()
                .filter_map(|p| p.1[1].map(|id| (p.0, id)))
                .collect();
            let ids: Vec<u32> = slow.iter().map(|s| s.1).collect();
            assert_eq!(ids, (100..140).collect::<Vec<_>>(), "smoothing {smoothing}");
            for pair in slow.windows(2) {
                let held = (pair[1].0 - pair[0].0) / P60;
                assert!(
                    held == 1 || held == 2,
                    "smoothing {smoothing}: frame {} held {held} refreshes",
                    pair[0].1
                );
            }
        }
    }
}
