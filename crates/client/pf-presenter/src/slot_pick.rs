//! The paced drain's slot pick: the latch a frame is aimed at, and when the frame goes out.
//! Pure; `PaceState::step` hands it the latch clock and the frame store.
//!
//! A frame's aim is the first latch at least a lead past its due time, one frame per slot.
//! The lead is how far ahead of a latch a present is taken to make it: half a period plus
//! a margin that missed slots widen.
//!
//! Smoothness sends every frame a lead ahead of its aim. Latency sends a frame as early
//! as the presents before it allow: at its due time once they are on glass, else once
//! the latch the newest is aimed at has passed, and never with two still unshown. Two
//! presents inside one refresh reach the compositor as one, the newer replacing the older.
//! A lead over one refresh aims past the next latch: a frame then goes out at the latest a
//! refresh after the one before it. A frame held back by two unshown keeps its slot.
//!
//! Latency has two exceptions. A frame due more than a lead before the latch its
//! predecessor is still headed for takes that latch: the stream is a frame ahead of the
//! panel, and the older frame is the one to drop. A frame whose successor is due a lead
//! before its own aim waits for the successor: the stream runs above the panel rate.
//!
//! Pinned by the table tests below.

/// Slot-pick margin: 0.5 ms step, 8 ms cap (KWin on NVIDIA wants a period and a half).
pub(crate) const MARGIN_STEP_NS: u64 = 500_000;
pub(crate) const MARGIN_MAX_NS: u64 = 8_000_000;
/// Latency presents in flight at once: the one about to latch and the one after it. Mutter
/// shows more than that in order, one a refresh, and replaces none.
const IN_FLIGHT_MAX: usize = 2;

#[derive(Default)]
pub(crate) struct SlotPick {
    /// Lead past the half period, widened by missed slots.
    margin_ns: u64,
    /// The latch slot the last vended frame was aimed at.
    last_slot_ns: u64,
    /// When the last vended frame went out.
    sent_ns: u64,
    /// The pick before this one waited for one of two unshown presents.
    held: bool,
}

/// What a pick did with the store's front frame.
pub(crate) enum Pick<T> {
    Vend(T),
    /// Not yet: the frame goes out at this instant.
    At(u64),
    /// Nothing waits, or the store kept it.
    Empty,
}

/// When a picked frame goes out.
#[derive(Clone, Copy)]
pub(crate) enum Departure {
    /// A lead ahead of its aim: smoothness.
    AtLead,
    /// As early as the presents before it allow: latency. `in_flight`: presents the glass
    /// has yet to show. `source_period_ns`: the stream's frame interval, 0 when unknown.
    Early {
        in_flight: usize,
        source_period_ns: u64,
    },
}

impl SlotPick {
    pub(crate) fn margin_ns(&self) -> u64 {
        self.margin_ns
    }

    /// The latch the last vended frame was aimed at; 0 before the first.
    pub(crate) fn last_target_ns(&self) -> u64 {
        self.last_slot_ns
    }

    /// How far ahead of a latch a present is taken to make it: half a period plus the
    /// margin.
    pub(crate) fn lead_ns(&self, period_ns: u64) -> u64 {
        period_ns / 2 + self.margin_ns
    }

    /// The latch a frame due at `due_ns` is aimed at, and the instant it goes out.
    fn plan(
        &self,
        now_ns: u64,
        period_ns: u64,
        due_ns: u64,
        departure: Departure,
        slot_after: &impl Fn(u64) -> u64,
    ) -> (u64, u64) {
        let lead = self.lead_ns(period_ns);
        let last = self.last_slot_ns;
        let after = due_ns.saturating_add(lead).saturating_sub(1);
        let Departure::Early {
            in_flight,
            source_period_ns,
        } = departure
        else {
            let t = slot_after(after);
            let own = if t <= last { last + period_ns } else { t };
            return (own, own.saturating_sub(lead));
        };
        // More would queue. Wait for a present to resolve: that wakes the loop.
        if in_flight >= IN_FLIGHT_MAX {
            return (last, now_ns + period_ns);
        }
        let clear = in_flight == 0;
        // The clock's slots are latches only from its newest stamp on, and a late frame's
        // due time lies before it: reckon back from a slot ahead of now.
        let ahead_slot = slot_after(after.max(now_ns));
        let natural = ahead_slot - (ahead_slot - after - 1) / period_ns * period_ns;
        // Two frames never share a slot. One latch reckoned twice differs by the clock's
        // jitter, so within half a period it is the same latch.
        let own = if natural < last + period_ns / 2 {
            last + period_ns
        } else {
            natural
        };
        // An eighth of a period past the lead keeps a frame early by jitter in its own slot.
        // A frame short of the takeover lands a refresh later, and that refresh absorbs late
        // arrivals: a smaller slack gives it back, and more refreshes show the old frame again.
        let slack = lead + period_ns / 8;
        let ahead = due_ns.max(now_ns) + slack <= last;
        let (target, at) = if clear {
            (natural, due_ns)
        } else if ahead {
            (last, due_ns)
        } else {
            let mut free_ns = last.min(own.saturating_sub(lead));
            // With a lead over one refresh, a wait for `own - lead` can pass a whole refresh
            // in which nothing goes out. It ends a refresh after the frame before left.
            if lead > period_ns {
                free_ns = free_ns.min(self.sent_ns + period_ns);
            }
            (own, due_ns.max(free_ns))
        };
        let successor_in_time = source_period_ns > 0 && due_ns + source_period_ns + slack <= target;
        if successor_in_time {
            (target, at.max(target.saturating_sub(lead)))
        } else {
            (target, at)
        }
    }

    /// Vend the front frame, due at `front_due_ns`, once its instant has come; until then
    /// name the instant. `slot_after` is the latch clock's first slot after a time; `take`
    /// pops the store.
    pub(crate) fn pick<T>(
        &mut self,
        now_ns: u64,
        period_ns: u64,
        front_due_ns: Option<u64>,
        departure: Departure,
        slot_after: impl Fn(u64) -> u64,
        take: impl FnOnce() -> Option<T>,
    ) -> Pick<T> {
        let Some(due) = front_due_ns else {
            return Pick::Empty;
        };
        let (target, at) = self.plan(now_ns, period_ns, due, departure, &slot_after);
        if now_ns < at {
            self.held = matches!(departure, Departure::Early { in_flight, .. }
                if in_flight >= IN_FLIGHT_MAX);
            return Pick::At(at);
        }
        match take() {
            Some(frame) => {
                let lead = self.lead_ns(period_ns);
                // Latency, out later than a lead before its aim: booked at the latch it can
                // still make, so a late frame is no evidence against the lead. A held frame
                // keeps its aim: booked further, it leaves a refresh with no present.
                let late = !std::mem::take(&mut self.held)
                    && matches!(departure, Departure::Early { .. })
                    && now_ns + lead > target + period_ns / 8;
                self.last_slot_ns = if late {
                    slot_after(now_ns + lead - 1)
                } else {
                    target
                };
                self.sent_ns = now_ns;
                Pick::Vend(frame)
            }
            None => Pick::Empty,
        }
    }

    /// A vended frame went back to the store (the glass gate parked it, the presenter was
    /// busy): its slot is free again. `mark` is [`Self::last_target_ns`] from before the
    /// pick, so the retry aims at the same latch instead of one period later.
    pub(crate) fn rewind(&mut self, mark: u64) {
        self.last_slot_ns = mark;
    }

    /// A window closed: `misses` frames landed past their aimed latch — or were replaced
    /// before a latch took them, which is how a missed latch reads under MAILBOX — and
    /// `early` a slot before it. Two or more misses, outnumbering the early landings two to
    /// one, widen the margin a step; early landings outnumbering the misses two to one narrow
    /// it. A window split between the two says the stamps straddle a latch; nothing moves.
    /// `true` when it widened.
    pub(crate) fn note_window(&mut self, misses: u32, early: u32) -> bool {
        if misses > 1 && misses > early.saturating_mul(2) {
            let before = self.margin_ns;
            self.margin_ns = (self.margin_ns + MARGIN_STEP_NS).min(MARGIN_MAX_NS);
            return self.margin_ns > before;
        }
        if early > misses.saturating_mul(2) {
            self.margin_ns = self.margin_ns.saturating_sub(MARGIN_STEP_NS);
        }
        false
    }

    /// A new panel: the margin was sized by the old one's compositor.
    pub(crate) fn reset_margin(&mut self) {
        self.margin_ns = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    const MS: u64 = 1_000_000;
    /// A 100 Hz grid anchored at 0, as `LatchClock::next_slot_after` reckons it.
    const PERIOD: u64 = 10 * MS;

    fn slot_after(t: u64) -> u64 {
        (t / PERIOD + 1) * PERIOD
    }

    /// Latency, the present before still in flight.
    const IN_FLIGHT: Departure = Departure::Early {
        in_flight: 1,
        source_period_ns: 0,
    };

    /// A frame overdue past the clock's newest stamp is still aimed at a latch.
    #[test]
    fn an_overdue_latency_frame_is_aimed_on_the_grid() {
        let mut s = SlotPick::default();
        // `LatchClock::next_slot_after` with its newest stamp at 31 ms: off the grid before it.
        let clock = |t: u64| {
            if t < 31 * MS {
                t + PERIOD
            } else {
                slot_after(t)
            }
        };
        let on_glass = Departure::Early {
            in_flight: 0,
            source_period_ns: 0,
        };
        let now = 31 * MS + 600_000;
        let got = s.pick(now, PERIOD, Some(22 * MS), on_glass, clock, || Some(0u8));
        assert!(vended(got).is_some());
        assert_eq!(s.last_target_ns(), 40 * MS, "the latch it can still make");
    }

    fn vended<T>(p: Pick<T>) -> Option<T> {
        match p {
            Pick::Vend(f) => Some(f),
            _ => None,
        }
    }

    fn at<T>(p: Pick<T>) -> Option<u64> {
        match p {
            Pick::At(t) => Some(t),
            _ => None,
        }
    }

    /// A frame goes out a lead ahead of its aim — half a period before the latch — and
    /// never before its due time; until then the pick names the instant.
    #[test]
    fn a_frame_goes_out_a_lead_ahead_of_its_aim() {
        let mut s = SlotPick::default();
        let mut store: VecDeque<u64> = [12 * MS, 29 * MS].into();
        // (now ms, instant ms the pick names, vended due ms)
        for (now, want_at, want) in [
            (0, Some(15), None),
            (12, Some(15), None),
            (15, None, Some(12)),
            (20, Some(35), None),
            (34, Some(35), None),
            (35, None, Some(29)),
            (40, None, None),
        ] {
            let front = store.front().copied();
            let got = s.pick(
                now * MS,
                PERIOD,
                front,
                Departure::AtLead,
                slot_after,
                || store.pop_front(),
            );
            let (got_at, got) = match got {
                Pick::Vend(f) => (None, Some(f)),
                Pick::At(t) => (Some(t), None),
                Pick::Empty => (None, None),
            };
            assert_eq!(got_at, want_at.map(|t: u64| t * MS), "pick at {now} ms");
            assert_eq!(got, want.map(|d: u64| d * MS), "pick at {now} ms");
        }
    }

    /// The aim is the first latch at least a lead after the due time, and two frames
    /// never share one: the second aims a slot later.
    #[test]
    fn the_aim_is_the_first_latch_a_lead_after_due_one_per_slot() {
        let mut s = SlotPick::default();
        assert_eq!(s.lead_ns(PERIOD), PERIOD / 2, "half a period to start with");
        let mut store: VecDeque<u64> = [12 * MS, 13 * MS, 45 * MS].into();
        let mut pick = |s: &mut SlotPick, now: u64| {
            vended(s.pick(
                now * MS,
                PERIOD,
                store.front().copied(),
                Departure::AtLead,
                slot_after,
                || store.pop_front(),
            ))
        };
        assert_eq!(pick(&mut s, 15), Some(12 * MS));
        assert_eq!(
            s.last_target_ns(),
            20 * MS,
            "due 12 + lead 5 = 17 → the latch at 20"
        );
        assert_eq!(pick(&mut s, 24), None, "the next slot's frame waits for 25");
        assert_eq!(pick(&mut s, 25), Some(13 * MS));
        assert_eq!(
            s.last_target_ns(),
            30 * MS,
            "the slot after the one just taken"
        );
        assert_eq!(pick(&mut s, 45), Some(45 * MS));
        assert_eq!(
            s.last_target_ns(),
            50 * MS,
            "due 45 + 5 = 50; exactly on a latch counts"
        );
    }

    /// The clock re-anchors on every stamp, so the same latch reckoned a second time sits
    /// a few microseconds off. It is still the taken slot.
    #[test]
    fn a_latch_reckoned_twice_is_one_slot() {
        let mut s = SlotPick::default();
        let first = s.pick(
            15 * MS,
            PERIOD,
            Some(12 * MS),
            IN_FLIGHT,
            slot_after,
            || Some(0u8),
        );
        assert!(vended(first).is_some());
        assert_eq!(s.last_target_ns(), 20 * MS);
        let shifted = |t: u64| slot_after(t) + 20_000;
        let second = s.pick(15 * MS, PERIOD, Some(15 * MS), IN_FLIGHT, shifted, || {
            None::<u8>
        });
        assert_eq!(
            at(second),
            Some(20 * MS),
            "the slot after, not the taken one: it waits for that latch to pass"
        );
    }

    /// The latency departure, by the table. The present before each row's frame is aimed
    /// at the latch at 20 ms; `in_flight` counts unshown presents, `source` is the stream's frame
    /// interval. `Out(aim)`: the frame goes out now, booked at that latch.
    #[test]
    fn latency_sends_a_frame_as_early_as_the_present_before_it_allows() {
        #[derive(Debug, PartialEq)]
        enum Want {
            At(u64),
            Out(u64),
        }
        use Want::{At, Out};
        const US: u64 = 1_000;
        // (name, due, now, in_flight, source, want), times in µs
        let table: &[(&str, u64, u64, usize, u64, Want)] = &[
            (
                "on glass: at its due time",
                22_000,
                21_000,
                0,
                0,
                At(22_000),
            ),
            (
                "on glass: out, aimed a lead past due",
                22_000,
                22_000,
                0,
                0,
                Out(30_000),
            ),
            (
                "in flight, its latch passed: out",
                22_000,
                22_000,
                1,
                0,
                Out(30_000),
            ),
            (
                "in flight: waits for that latch",
                17_000,
                17_000,
                1,
                0,
                At(20_000),
            ),
            (
                "in flight: out once that latch passed",
                17_000,
                20_000,
                1,
                0,
                Out(30_000),
            ),
            (
                "a frame ahead: takes that latch",
                13_000,
                13_000,
                1,
                0,
                Out(20_000),
            ),
            (
                "too late to take it: waits",
                13_000,
                14_500,
                1,
                0,
                At(20_000),
            ),
            (
                "early by jitter: keeps its own slot",
                14_000,
                14_000,
                1,
                0,
                At(20_000),
            ),
            (
                "successor in time: waits a lead short",
                16_000,
                16_000,
                0,
                5_000,
                At(25_000),
            ),
            (
                "stream at the panel rate: out",
                16_000,
                16_000,
                0,
                10_000,
                Out(30_000),
            ),
            (
                "two in flight: waits for one to resolve",
                22_000,
                22_000,
                2,
                0,
                At(32_000),
            ),
            (
                "late: booked at the latch it can make",
                12_000,
                19_000,
                0,
                0,
                Out(30_000),
            ),
        ];
        for (name, due, now, in_flight, source, want) in table {
            let mut s = SlotPick::default();
            let on_glass = Departure::Early {
                in_flight: 0,
                source_period_ns: 0,
            };
            let before = s.pick(12 * MS, PERIOD, Some(12 * MS), on_glass, slot_after, || {
                Some(0u8)
            });
            assert!(vended(before).is_some());
            assert_eq!(s.last_target_ns(), 20 * MS);
            let departure = Departure::Early {
                in_flight: *in_flight,
                source_period_ns: source * US,
            };
            let picked = s.pick(
                now * US,
                PERIOD,
                Some(due * US),
                departure,
                slot_after,
                || Some(1u8),
            );
            let got = match picked {
                Pick::At(t) => At(t / US),
                Pick::Vend(_) => Out(s.last_target_ns() / US),
                Pick::Empty => panic!("{name}: nothing picked"),
            };
            assert_eq!(&got, want, "{name}");
        }
    }

    /// Misses widen the margin a step per window up to the cap; early landings narrow it
    /// down to nothing; a window split between the two leaves it.
    #[test]
    fn the_margin_follows_the_window() {
        let mut s = SlotPick::default();
        // (misses, early, widened, margin after) in µs
        let table: &[(u32, u32, bool, u64)] = &[
            (0, 0, false, 0),
            (1, 0, false, 0),
            (2, 0, true, 500),
            (9, 4, true, 1_000),
            (5, 3, false, 1_000),
            (0, 1, false, 500),
            (0, 1, false, 0),
            (0, 5, false, 0),
        ];
        for &(misses, early, widened, margin_us) in table {
            assert_eq!(s.note_window(misses, early), widened, "{misses}/{early}");
            assert_eq!(s.margin_ns(), margin_us * 1000, "{misses}/{early}");
        }
        for _ in 0..20 {
            s.note_window(3, 0);
        }
        assert_eq!(s.margin_ns(), MARGIN_MAX_NS);
        assert!(!s.note_window(3, 0), "capped");
        assert_eq!(s.lead_ns(PERIOD), PERIOD / 2 + MARGIN_MAX_NS);
        s.reset_margin();
        assert_eq!(s.lead_ns(PERIOD), PERIOD / 2);
    }

    /// A frame the gate parks is picked again on the next pass; given its mark back, the
    /// retry aims at the same latch, not one period later per retry.
    #[test]
    fn a_parked_frame_keeps_its_aim_across_retries() {
        let mut s = SlotPick::default();
        let mut store: VecDeque<u64> = [12 * MS].into();
        for retry in 0..3u64 {
            let mark = s.last_target_ns();
            let now = 15 * MS + retry * 200_000;
            let got = vended(s.pick(
                now,
                PERIOD,
                store.front().copied(),
                Departure::AtLead,
                slot_after,
                || store.pop_front(),
            ));
            assert_eq!(got, Some(12 * MS), "retry {retry} vends the frame");
            assert_eq!(
                s.last_target_ns(),
                20 * MS,
                "retry {retry} aims at the latch at 20"
            );
            store.push_front(12 * MS);
            s.rewind(mark);
        }
        assert_eq!(
            at(s.pick(
                14 * MS,
                PERIOD,
                Some(12 * MS),
                Departure::AtLead,
                slot_after,
                || None::<u64>
            )),
            Some(15 * MS),
            "rewound, the frame still goes out at 15"
        );
    }

    /// Refreshes with a new frame out of 120, on a 120 Hz panel under a 120 fps stream whose
    /// frames are due `phase_ns` past a latch. A present shows at the first latch `need_ns`
    /// after it left, and its stamp comes 0.2 ms past that latch.
    fn shown_of_120(margin_ns: u64, phase_ns: u64, need_ns: u64) -> usize {
        const P: u64 = 8_333_333;
        const STAMP: u64 = 200_000;
        let grid = |t: u64| (t / P + 1) * P;
        let mut s = SlotPick {
            margin_ns,
            ..SlotPick::default()
        };
        let (mut now, mut due) = (P, P + phase_ns);
        let (mut store, mut in_flight) = (VecDeque::new(), VecDeque::new());
        let mut latches = Vec::new();
        while now < 260 * P {
            if in_flight.front().is_some_and(|&l| l + STAMP <= now) {
                in_flight.pop_front();
            }
            if due <= now {
                store.push_back(due);
                due += P;
            }
            let departure = Departure::Early {
                in_flight: in_flight.len(),
                source_period_ns: P,
            };
            let front = store.front().copied();
            let picked = s.pick(now, P, front, departure, grid, || {
                store.drain(..).next_back()
            });
            let mut wake = due;
            match picked {
                Pick::Vend(_) => {
                    let latch = grid(now + need_ns - 1);
                    in_flight.push_back(latch);
                    latches.push(latch / P);
                }
                Pick::At(at) => wake = wake.min(at),
                Pick::Empty => {}
            }
            let stamp = in_flight.front().map_or(u64::MAX, |&l| l + STAMP);
            now = wake.min(stamp).max(now + 1);
        }
        latches.dedup();
        latches.iter().filter(|l| (121..=240).contains(*l)).count()
    }

    /// A compositor that needs longer than one refresh misses every aim until the lead gets
    /// there. No margin on the way costs a frame, with the in-flight limit in force.
    #[test]
    fn no_margin_costs_a_frame_where_a_present_takes_over_a_refresh() {
        for need_ns in [12_500_000, 14 * MS] {
            for margin_ns in (0..=MARGIN_MAX_NS).step_by(MARGIN_STEP_NS as usize) {
                for phase_ns in (0..8).map(|ms| ms * MS) {
                    let shown = shown_of_120(margin_ns, phase_ns, need_ns);
                    assert_eq!(
                        shown, 120,
                        "margin {margin_ns}, due {phase_ns} past a latch, needs {need_ns}"
                    );
                }
            }
        }
    }
}
