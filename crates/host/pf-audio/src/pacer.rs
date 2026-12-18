/// Ceiling on a single pacing sleep. The capture channel is finite and `next_chunk` has to be
/// serviced; sleeping past a couple of frames would trade a burst on the wire for a drop at the
/// capturer, which is strictly worse (a drop is a click AND a permanent shift).
const PACE_MAX_SLEEP: std::time::Duration = std::time::Duration::from_millis(10);

/// The longest capture wait with nothing owed: ten wakes a second, and session teardown waits
/// at most this long for the audio thread.
const STOP_POLL: std::time::Duration = std::time::Duration::from_millis(100);
/// How far behind schedule the pacer may fall before it stops trying to catch up and simply
/// re-anchors. Chasing an old schedule after a stall would send a burst — the exact thing
/// pacing exists to prevent — so past this point the debt is forgiven, not repaid.
const PACE_REANCHOR: std::time::Duration = std::time::Duration::from_millis(100);
/// How long a stretch of capture with no hole in it times the capture clock. Arrival jitter at
/// its two ends moves one estimate by jitter / window, and the next window takes it back.
const RATE_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);
/// How far a slot may stray from one nominal frame to follow the capture clock. Real clocks sit
/// within ±100 ppm; past this the rate is wrong, and the hole and bonus rules carry it.
const RATE_FOLLOW_PPM: u128 = 500;

/// What the wire does in the slot [`Pacer::release`] was asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// Nothing is owed yet, or the hole is too young (or too old) to cover.
    Wait,
    /// A frame of real audio.
    Frame,
    /// Silence over a capture hole; `first` is the hole's first frame, which fades.
    Silence { first: bool },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Release {
    pub slot: Slot,
    /// How far past its slot this frame leaves, measured before a re-anchor forgives it.
    pub late: std::time::Duration,
    /// The schedule fell more than [`PACE_REANCHOR`] behind and restarted.
    pub reanchored: bool,
}

/// The send schedule. A capture quantum is not a frame: draining it into back-to-back datagrams
/// bursts 4–5 frames then silence. One frame leaves per slot, and a slot lasts one frame of the
/// capture clock ([`Pacer::follow_capture`]), so a capture clock off the host's neither holds
/// surplus nor runs dry. A source behind the schedule is covered with silence once the hole
/// reaches [`InfillPolicy::after`], or the schedule falls behind forever; a source ahead
/// (backlog past one chunk plus one frame) sends a second frame in the same slot, so surplus
/// drains at 2× instead of growing latency. Time is passed in.
///
/// [`InfillPolicy::after`]: crate::capture_policy::InfillPolicy::after
pub struct Pacer {
    due: Option<std::time::Instant>,
    /// One slot: `nominal` until a [`RATE_WINDOW`] has timed the capture clock.
    interval: std::time::Duration,
    /// One frame at the plane's nominal rate.
    nominal: std::time::Duration,
    /// The current stretch of steady capture.
    window: Option<RateWindow>,
    /// Interleaved samples in one protocol frame.
    frame_len: usize,
    infill: crate::capture_policy::InfillPolicy,
    /// Recent capture quantum, the bonus-send threshold with one frame on top.
    max_chunk: crate::capture_policy::RecentMax<usize>,
    last_chunk_at: std::time::Instant,
    /// Nothing is synthesized before the first real frame: there is no continuity to protect
    /// yet, and the wire clock has no anchor to continue from.
    sent_any: bool,
    bonus_taken: bool,
    /// Rate windows ended as lost audio since the last stats line.
    pub rate_resets: u64,
}

/// A stretch of capture timing the capture clock: `samples` interleaved samples since `start`.
#[derive(Clone, Copy, Debug)]
struct RateWindow {
    start: std::time::Instant,
    samples: usize,
    /// How far the last on-time chunk arrived behind the samples counted at the slot in force.
    on_time_lag_ns: i128,
    /// The last chunk arrived half a chunk or more behind that.
    behind: bool,
}

impl RateWindow {
    fn new(start: std::time::Instant) -> RateWindow {
        RateWindow {
            start,
            samples: 0,
            on_time_lag_ns: 0,
            behind: false,
        }
    }
}

impl Pacer {
    /// Holes are sized from this session's `frame_us`: PCM frames can be 1 ms, so Opus's 5 ms
    /// constants would be off by up to 5×.
    pub fn new(
        frame_us: u32,
        frame_len: usize,
        interval: std::time::Duration,
        now: std::time::Instant,
    ) -> Pacer {
        Pacer {
            due: None,
            interval,
            nominal: interval,
            window: None,
            frame_len,
            infill: crate::capture_policy::InfillPolicy::new(frame_us),
            max_chunk: Default::default(),
            last_chunk_at: now,
            sent_any: false,
            bonus_taken: false,
            rate_resets: 0,
        }
    }

    /// How long capture may block: until the next owed slot, or for a due slot with no audio,
    /// until the hole is old enough to cover. With nothing owed (before the first send, or with
    /// the infill budget spent) it is [`STOP_POLL`]: a silent loopback pushes no chunk at all,
    /// and the loop has to see `stop` before teardown's join gives up on it.
    pub fn wake_budget(&self, now: std::time::Instant, queued: usize) -> std::time::Duration {
        if self.infill.exhausted() || !self.sent_any {
            return STOP_POLL;
        }
        let ready_at = match self.due {
            Some(due) if queued >= self.frame_len => due,
            Some(due) => due.max(self.last_chunk_at + self.infill.after()),
            None => now + self.interval,
        };
        ready_at.saturating_duration_since(now).min(PACE_MAX_SLEEP)
    }

    /// A capture chunk of `len` samples lasting `quantum`, which also times the capture clock.
    /// `true` = the wire fell silent across the hole it ends: the partial frame and the
    /// redundancy predecessor both describe audio from before a discontinuity.
    pub fn on_chunk(
        &mut self,
        now: std::time::Instant,
        len: usize,
        quantum: std::time::Duration,
    ) -> bool {
        let broke = self.infill.chunk_arrived();
        self.last_chunk_at = now;
        self.max_chunk.note(len, now);
        // The graph's real buffer size, so the infill threshold is one chunk plus one frame and
        // never the middle of a legitimately long cycle.
        self.infill.note_quantum(quantum, now);
        self.follow_capture(now, len, quantum);
        broke
    }

    /// Once [`RATE_WINDOW`] of steady capture has arrived, a slot lasts the time `frame_len` of
    /// its samples took, within [`RATE_FOLLOW_PPM`] of nominal.
    ///
    /// A chunk half a chunk behind its samples is late; still behind on the next chunk, audio
    /// was lost, counted in `rate_resets`. Lost audio and a covered hole end the window and keep
    /// the slot: the audio lost would read as a slow clock, and its lag stays for the hole rule
    /// to cover. A window closes only on an on-time chunk, so a late capture wake moves no
    /// estimate. A window that started on a late chunk would time the clock fast and leave the
    /// schedule ahead for good.
    fn follow_capture(
        &mut self,
        now: std::time::Instant,
        len: usize,
        quantum: std::time::Duration,
    ) {
        let Some(mut w) = self.window else {
            self.window = Some(RateWindow::new(now));
            return;
        };
        w.samples += len;
        let span = now.duration_since(w.start);
        let counted = w.samples as u128 * self.interval.as_nanos() / self.frame_len as u128;
        let lag = span.as_nanos() as i128 - counted as i128;
        let behind = lag - w.on_time_lag_ns >= (quantum.as_nanos() / 2) as i128;
        if behind && w.behind {
            self.window = None;
            self.rate_resets += 1;
            return;
        }
        w.behind = behind;
        if !behind {
            w.on_time_lag_ns = lag;
        }
        if behind || span < RATE_WINDOW {
            self.window = Some(w);
            return;
        }
        let samples = (w.samples as u128).max(1);
        let ns = (span.as_nanos() * self.frame_len as u128 + samples / 2) / samples;
        let nominal = self.nominal.as_nanos();
        let slack = nominal * RATE_FOLLOW_PPM / 1_000_000;
        let ns = ns.clamp(nominal - slack, nominal + slack);
        self.interval = std::time::Duration::from_nanos(ns as u64);
        self.window = Some(RateWindow::new(now));
    }

    /// How far one slot sits from a nominal frame to follow the capture clock, in ppm.
    pub fn rate_ppm(&self) -> i64 {
        let nominal = self.nominal.as_nanos() as i128;
        ((self.interval.as_nanos() as i128 - nominal) * 1_000_000 / nominal) as i64
    }

    /// Start one wake's releases: at most one bonus frame per wake.
    pub fn wake(&mut self) {
        self.bonus_taken = false;
    }

    /// The slot due at `now`, with `queued` samples waiting. Silence consumes infill budget and
    /// restarts the capture-clock window.
    pub fn release(&mut self, now: std::time::Instant, queued: usize) -> Release {
        let mut late = std::time::Duration::ZERO;
        let mut reanchored = false;
        match self.due {
            Some(due) if due > now => {
                return Release {
                    slot: Slot::Wait,
                    late,
                    reanchored,
                }
            }
            Some(due) if now.duration_since(due) > PACE_REANCHOR => {
                reanchored = true;
                self.due = None;
            }
            Some(due) => late = now.duration_since(due),
            None => {}
        }
        let slot = if queued >= self.frame_len {
            Slot::Frame
        } else if !self.sent_any {
            Slot::Wait
        } else {
            // The hole is the longer of the time since the last chunk (the graph stopped) and
            // the schedule lag (the graph fed less than the schedule).
            let hole = now.duration_since(self.last_chunk_at).max(late);
            match self.infill.decide(hole) {
                crate::capture_policy::Infill::Silence => {
                    self.window = None;
                    Slot::Silence {
                        first: self.infill.covered() == self.infill.frame(),
                    }
                }
                _ => Slot::Wait,
            }
        };
        if slot != Slot::Wait {
            // A second frame in this slot when what is left after this one exceeds one chunk
            // plus one frame. Never twice in a row, never for silence.
            let left = queued.saturating_sub(self.frame_len);
            let bonus = slot == Slot::Frame
                && !self.bonus_taken
                && left >= self.max_chunk.get() + self.frame_len;
            self.due = match self.due {
                Some(due) if bonus => Some(due),
                other => Some(other.unwrap_or(now) + self.interval),
            };
            self.bonus_taken = bonus;
        }
        Release {
            slot,
            late,
            reanchored,
        }
    }

    /// A frame reached the wire.
    pub fn sent(&mut self) {
        self.sent_any = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const MS: fn(u64) -> Duration = Duration::from_millis;

    /// One frame per slot. A backlog past one chunk plus one frame drains two per slot, never
    /// three; nothing is owed before the first send.
    #[test]
    fn the_pacer_releases_a_frame_a_slot_and_drains_a_backlog_at_twice_that() {
        let t0 = Instant::now();
        let frame = 480; // 5 ms of 48 kHz stereo
        let mut p = Pacer::new(5_000, frame, MS(5), t0);
        assert_eq!(
            p.wake_budget(t0, 0),
            STOP_POLL,
            "nothing owed before the first send, but stop is still read"
        );
        assert_eq!(p.release(t0, 0).slot, Slot::Wait);
        p.on_chunk(t0, frame, MS(5));
        p.wake();
        assert_eq!(p.release(t0, frame).slot, Slot::Frame);
        p.sent();
        assert_eq!(
            p.release(t0, frame).slot,
            Slot::Wait,
            "the next slot is 5 ms out"
        );
        assert_eq!(p.wake_budget(t0, frame), MS(5));

        let t1 = t0 + MS(5);
        p.wake();
        assert_eq!(p.release(t1, 10 * frame).slot, Slot::Frame);
        assert_eq!(
            p.release(t1, 9 * frame).slot,
            Slot::Frame,
            "the bonus frame"
        );
        assert_eq!(
            p.release(t1, 8 * frame).slot,
            Slot::Wait,
            "never three in a slot"
        );
    }

    /// A hole is covered once it outlasts `after()` (10 ms here), fading on its first frame
    /// only; a stall past `PACE_REANCHOR` is forgiven, not repaid; past the 500 ms budget the
    /// wire goes quiet and the next chunk starts a new continuity.
    #[test]
    fn the_pacer_covers_a_hole_then_goes_quiet() {
        let t0 = Instant::now();
        let frame = 480;
        let mut p = Pacer::new(5_000, frame, MS(5), t0);
        p.on_chunk(t0, frame, MS(5));
        p.wake();
        assert_eq!(p.release(t0, frame).slot, Slot::Frame);
        p.sent();
        assert_eq!(
            p.release(t0 + MS(5), 0).slot,
            Slot::Wait,
            "a 5 ms hole is too young"
        );
        let first = Release {
            slot: Slot::Silence { first: true },
            late: MS(5),
            reanchored: false,
        };
        assert_eq!(p.release(t0 + MS(10), 0), first);
        let next = p.release(t0 + MS(10), 0).slot;
        assert_eq!(next, Slot::Silence { first: false });

        assert!(
            !p.on_chunk(t0 + MS(200), 10 * frame, MS(5)),
            "covered: no break"
        );
        p.wake();
        let r = p.release(t0 + MS(200), 10 * frame);
        assert!(r.reanchored, "a 185 ms stall re-anchors");
        assert_eq!((r.slot, r.late), (Slot::Frame, Duration::ZERO));

        let mut t = t0 + MS(200);
        let mut silent = 0;
        for _ in 0..200 {
            t += MS(5);
            if let Slot::Silence { .. } = p.release(t, 0).slot {
                silent += 1;
            }
        }
        assert_eq!(silent, 100, "500 ms of 5 ms frames");
        assert_eq!(
            p.wake_budget(t, 0),
            STOP_POLL,
            "a spent budget waits on capture, and still reads stop"
        );
        assert!(
            p.on_chunk(t, frame, MS(5)),
            "the next chunk starts a new continuity"
        );
    }

    /// What a drift replay measured: silence frames over the whole run, the rest over its
    /// second half.
    #[derive(Debug, Default, PartialEq, Eq)]
    struct DriftRow {
        /// Time a frame waits after its last sample arrived.
        mean_hold_us: u64,
        max_hold_us: u64,
        infills: u32,
        bonuses: u32,
        frames: u64,
    }

    /// The audio thread's wake loop on simulated time: 48 kHz stereo in `chunk`-sample chunks
    /// from a capture clock `ppm` off the host's, paced into 5 ms frames for `secs`. `miss`: the
    /// graph misses one cycle about every 30 s, and that chunk's audio is lost. `follow: false`
    /// keeps every slot nominal, the fixed wall-clock grid. `late_every`, when not zero: the
    /// capture thread wakes 7 ms late once every `late_every` chunks and 12 ms late every 150,
    /// taking every chunk ready by then as one, and no audio is lost.
    fn drift_replay(
        chunk: usize,
        ppm: i64,
        secs: u64,
        miss: bool,
        follow: bool,
        late_every: u64,
    ) -> DriftRow {
        const PER_SEC: u128 = 96_000;
        let frame = 480;
        let t0 = Instant::now();
        let arrival = |k: u64| {
            let ns = k as u128 * chunk as u128 * 1_000_000_000_000_000
                / (PER_SEC * (1_000_000 + ppm) as u128);
            t0 + Duration::from_nanos(ns as u64)
        };
        let quantum = Duration::from_nanos((chunk as u128 * 1_000_000_000 / PER_SEC) as u64);
        let period = 30 * PER_SEC as u64 / chunk as u64;
        let missed = |k: u64| miss && k > 0 && k % period == 0;
        let wake_delay = |k: u64| match k {
            _ if late_every == 0 => Duration::ZERO,
            k if k % 150 == 75 => MS(12),
            k if k % late_every == late_every / 2 => MS(7),
            _ => Duration::ZERO,
        };
        let mut p = Pacer::new(5_000, frame, MS(5), t0);
        // Each queued chunk's arrival and the samples left of it, oldest first.
        let mut queue = std::collections::VecDeque::<(Instant, usize)>::new();
        let (mut now, mut next, mut queued) = (t0, 0u64, 0usize);
        let steady = t0 + Duration::from_secs(secs / 2);
        let end = t0 + Duration::from_secs(secs);
        let (mut row, mut held_ns) = (DriftRow::default(), 0u128);
        while now < end {
            if missed(next) {
                next += 1;
            }
            let at = arrival(next) + wake_delay(next);
            let wake = p.wake_budget(now, queued);
            if at <= now + wake {
                now = now.max(at);
                let mut n = 1;
                while arrival(next + n) <= at {
                    n += 1;
                }
                next += n;
                let len = chunk * n as usize;
                let broke = p.on_chunk(now, len, quantum * n as u32);
                if !follow {
                    p.window = None;
                }
                if broke {
                    queue.clear();
                    queued = 0;
                }
                queue.push_back((now, len));
                queued += len;
            } else {
                now += wake;
            }
            p.wake();
            loop {
                match p.release(now, queued).slot {
                    Slot::Wait => break,
                    Slot::Frame => {
                        let (mut need, mut last) = (frame, now);
                        while need > 0 {
                            let (at, left) = queue.front_mut().unwrap();
                            let take = need.min(*left);
                            *left -= take;
                            need -= take;
                            last = *at;
                            if *left == 0 {
                                queue.pop_front();
                            }
                        }
                        queued -= frame;
                        if now >= steady {
                            let hold = now - last;
                            held_ns += hold.as_nanos();
                            row.max_hold_us = row.max_hold_us.max(hold.as_micros() as u64);
                            row.frames += 1;
                            row.bonuses += u32::from(p.bonus_taken);
                        }
                    }
                    Slot::Silence { .. } => {
                        queue.clear();
                        queued = 0;
                        row.infills += 1;
                    }
                }
                p.sent();
            }
        }
        row.mean_hold_us = (held_ns / u128::from(row.frames.max(1)) / 1_000) as u64;
        row
    }

    /// A capture clock 50 ppm off the host's either way, at a 5 ms and a 21 ms chunk, over 20
    /// minutes: no silence, and frames wait no longer than on time plus the half millisecond the
    /// first window lets build up. With a graph cycle missed every 30 s, an on-time clock paces
    /// exactly as the fixed grid, so each miss's lag is covered as before; drift adds or saves
    /// at most a few frames of silence on top, where the fixed grid moves it by twelve.
    #[test]
    fn a_drifting_capture_clock_neither_holds_surplus_nor_dips() {
        for chunk in [480, 2048] {
            let on_time = drift_replay(chunk, 0, 1200, false, true, 0);
            assert_eq!(on_time.infills, 0, "{on_time:?}");
            for ppm in [50, -50] {
                let row = drift_replay(chunk, ppm, 1200, false, true, 0);
                assert_eq!(row.infills, 0, "{chunk}/{ppm} ppm: {row:?}");
                assert!(
                    row.mean_hold_us <= on_time.mean_hold_us + 1_000,
                    "{chunk}/{ppm} ppm: {row:?}, on time {on_time:?}"
                );
            }
            let missing = drift_replay(chunk, 0, 1200, true, true, 0);
            assert_eq!(
                missing,
                drift_replay(chunk, 0, 1200, true, false, 0),
                "{chunk}"
            );
            for ppm in [50, -50] {
                let row = drift_replay(chunk, ppm, 1200, true, true, 0);
                assert!(
                    row.infills.abs_diff(missing.infills) <= 3,
                    "{chunk}/{ppm} ppm with misses: {row:?}, on time {missing:?}"
                );
            }
        }
    }

    /// A Windows loopback in 10 ms packets whose capture thread wakes late now and then, with
    /// no audio lost. A clock 50 ppm off is still followed: drift adds no silence and frames
    /// wait no longer than with an on-time clock and the same late wakes.
    #[test]
    fn late_capture_wakes_still_follow_a_drifting_clock() {
        let on_time = drift_replay(960, 0, 1200, false, true, 97);
        for ppm in [50, -50] {
            let row = drift_replay(960, ppm, 1200, false, true, 97);
            assert!(
                row.infills <= on_time.infills,
                "{ppm} ppm: {row:?}, on time {on_time:?}"
            );
            assert!(
                row.mean_hold_us <= on_time.mean_hold_us + 1_000,
                "{ppm} ppm: {row:?}, on time {on_time:?}"
            );
        }
    }

    /// A late capture wake every 10 or 20 s on a clock that matches the host's. A window that
    /// starts on a late chunk times the clock fast and leaves the schedule ahead for good, so
    /// following must cost no more silence than the fixed grid with the same wakes.
    #[test]
    fn a_rare_late_capture_wake_leaves_no_lasting_lag() {
        for every in [997, 1999] {
            let row = drift_replay(960, 0, 1200, false, true, every);
            let grid = drift_replay(960, 0, 1200, false, false, every);
            assert!(
                row.infills <= grid.infills,
                "{every}: {row:?}, grid {grid:?}"
            );
        }
    }

    /// Two chunks in a row a whole chunk behind their samples end the rate window once.
    #[test]
    fn lost_audio_ends_the_rate_window_and_is_counted() {
        let t0 = Instant::now();
        let mut p = Pacer::new(5_000, 480, MS(5), t0);
        for at in [0, 10, 30, 40] {
            p.on_chunk(t0 + MS(at), 960, MS(10));
        }
        assert_eq!((p.rate_resets, p.window.is_none()), (1, true));
        p.interval += Duration::from_nanos(1_000);
        assert_eq!(p.rate_ppm(), 200);
    }
}
