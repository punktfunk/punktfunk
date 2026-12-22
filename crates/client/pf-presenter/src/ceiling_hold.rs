//! Spaces tearing presents so a variable-refresh panel keeps following a stream that runs at
//! the panel's top rate.
//!
//! A tearing present shows whole on such a panel when it goes out at least one shortest refresh
//! after the present before it: the panel is then waiting, and refreshes at once. A stream a
//! hair faster than the panel never leaves that room. The panel runs on its own clock and every
//! present cuts the picture somewhere, for as long as the two rates stay that close.
//!
//! The gap from a present to the next vblank reads which of the two is happening: near zero
//! while the panel follows, anywhere in the refresh while it does not. [`CeilingHold`] keeps
//! one refresh between presents, and a little more while the gap is wide, until the presents
//! reach the vblank. A stream faster than the panel then gives up a frame when it is a whole
//! refresh ahead, as it does under V-Sync.
//!
//! On a fixed panel the gap comes down the same way, passes through zero and starts over, so
//! only some presents meet the vblank. That ends the hold: it cannot keep a tear off a fixed
//! panel.
//!
//! Pure; `PaceState::step` waits for [`CeilingHold::until_ns`]. The tests present to a model of
//! both panels.

/// Presents without a missing frame before a gap says which panel this is. The hold has closed
/// most of the widest gap by then, and a rough stream still gets that far.
const SETTLED: u32 = 15;
/// Gaps per verdict on the panel, a second at 60 Hz.
const JUDGED: u32 = 60;

#[derive(Default)]
pub(crate) struct CeilingHold {
    /// When the last present was due to go out; 0 before the first.
    last_ns: u64,
    /// When the last present did go out.
    sent_ns: u64,
    /// Present to next vblank, smoothed over 4 presents.
    gap_ns: u64,
    /// Presents since the last missing frame.
    run: u32,
    /// Gaps of settled presents since the last verdict, and how many met the vblank.
    judged: u32,
    met: u32,
    fixed: bool,
}

impl CeilingHold {
    /// The earliest instant the next present may go out; 0 when nothing holds it. Only a stream
    /// within 3 % of the mode's rate meets the panel's top.
    pub(crate) fn until_ns(&self, source_ns: u64, mode_ns: u64) -> u64 {
        let at_top = source_ns.abs_diff(mode_ns) * 100 <= mode_ns * 3;
        if self.fixed || self.last_ns == 0 || !at_top {
            return 0;
        }
        self.last_ns + self.spacing_ns(mode_ns)
    }

    /// One refresh, and up to a twentieth more while the gap is wide, which closes the widest in
    /// half a second. A forty-eighth of a refresh is inside every panel's vblank: from there a
    /// five-thousandth, more than two clocks differ, keeps the presents from drifting out.
    fn spacing_ns(&self, mode_ns: u64) -> u64 {
        let wide = self.gap_ns.saturating_sub(mode_ns / 48) / 4;
        mode_ns + wide.clamp(mode_ns / 5_000, mode_ns / 20)
    }

    /// A present went out at `now_ns`, held until `until_ns` (0: not held). The loop wakes 0.3 to
    /// 0.5 ms late. The first forty-eighth of a refresh of that does not move the next present:
    /// the vblank hides it, and counting it would run the picture slower than the panel.
    ///
    /// A missing frame unsettles the gaps: a variable panel left waiting refreshes by itself, and
    /// the next present then meets it as it would a fixed one.
    pub(crate) fn note_present(&mut self, now_ns: u64, until_ns: u64, mode_ns: u64) {
        let missing = now_ns.saturating_sub(self.sent_ns) > mode_ns * 5 / 4;
        self.run = if missing { 0 } else { self.run + 1 };
        self.sent_ns = now_ns;
        self.last_ns = until_ns.max(now_ns.saturating_sub(mode_ns / 48));
    }

    /// A held present met its vblank `gap_ns` after it was ready. `true` when the panel proves
    /// fixed, which ends the hold: a panel that follows takes four in five settled presents or
    /// more within an eighth of a refresh, a fixed one two in five or fewer.
    pub(crate) fn note_gap(&mut self, gap_ns: u64, mode_ns: u64) -> bool {
        self.gap_ns = (self.gap_ns * 3 + gap_ns.min(mode_ns)) / 4;
        if self.fixed || self.run < SETTLED {
            return false;
        }
        self.judged += 1;
        self.met += u32::from(gap_ns < mode_ns / 8);
        if self.judged < JUDGED {
            return false;
        }
        self.fixed = self.met * 2 < self.judged;
        (self.judged, self.met) = (0, 0);
        self.fixed
    }

    /// What the log says of the hold: `""` while nothing is held.
    pub(crate) fn label(&self, source_ns: u64, mode_ns: u64) -> &'static str {
        match (self.fixed, self.until_ns(source_ns, mode_ns)) {
            (true, _) => "fixed",
            (false, 0) => "",
            (false, _) if self.gap_ns < mode_ns / 8 => "following",
            (false, _) => "closing",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: u64 = 16_666_667;

    /// A panel scanning out every `P`, blank for the last 4 %. A variable one waits up to 25 ms
    /// for the next present; a present before the scanout ends does not count for that wait.
    struct Panel {
        /// The start of the newest scanout, ahead of the last present when that one came early.
        scan_ns: u64,
        variable: bool,
    }

    impl Panel {
        /// `(torn, gap to the next vblank)` of a present at `t`.
        fn present(&mut self, t: u64) -> (bool, u64) {
            const SEEN: u64 = 200_000;
            let longest = if self.variable { 25_000_000 } else { P };
            while self.scan_ns + longest <= t {
                self.scan_ns += longest;
            }
            if t >= self.scan_ns + P {
                self.scan_ns = t;
                return (false, SEEN);
            }
            if t >= self.scan_ns {
                self.scan_ns += P;
            }
            let gap = self.scan_ns - t;
            (gap > P / 25, gap + SEEN)
        }
    }

    #[derive(Debug)]
    struct Run {
        /// Torn presents per cent, from the fifth second on.
        torn: u64,
        dropped: u64,
        hold: &'static str,
    }

    /// A minute of a `source_ns` stream on the panel, each frame up to 0.4 ms off its beat and
    /// each present 0.2 to 0.5 ms late. `dips`: every third second loses one frame in four and
    /// the rest come up to 6 ms late, as from a host short of time.
    fn minute(source_ns: u64, variable: bool, held: bool, dips: bool) -> Run {
        let mut panel = Panel {
            scan_ns: 0,
            variable,
        };
        let mut hold = CeilingHold::default();
        let mut seed = 7u64;
        let mut noise = |upto: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % upto
        };
        let start = 1_000_000_000 + P / 2;
        let n = 60_000_000_000 / source_ns;
        let due: Vec<u64> = (0..n)
            .filter_map(|k| {
                let dip = dips && k * source_ns / 1_000_000_000 % 3 == 2;
                let late = noise(if dip { 6_000_000 } else { 400_000 });
                (!dip || k % 4 != 3).then_some(start + k * source_ns + late)
            })
            .collect();
        let (mut torn, mut counted, mut dropped) = (0, 0, 0);
        let mut k = 0;
        while k < due.len() {
            let until = if held { hold.until_ns(source_ns, P) } else { 0 };
            let out = due[k].max(until) + 200_000 + noise(300_000);
            while k + 1 < due.len() && until > 0 && due[k + 1] <= out {
                (k, dropped) = (k + 1, dropped + 1);
            }
            let (tore, gap) = panel.present(out);
            hold.note_present(out, until, P);
            if until > 0 {
                hold.note_gap(gap, P);
            }
            if out > start + 5_000_000_000 {
                torn += u64::from(tore);
                counted += 1;
            }
            k += 1;
        }
        Run {
            torn: torn * 100 / counted,
            dropped,
            hold: hold.label(source_ns, P),
        }
    }

    /// Off the panel's rate by this many millionths. Unheld, a stream a hair slower tears now
    /// and then and one at the rate or above it tears throughout. Held, none tears.
    #[test]
    fn a_stream_at_the_panels_top_rate_is_followed() {
        // `(faster by ppm, torn at least % unheld, dropped at most in the minute)`
        for (ppm, bare, dropped) in [
            (-1000i64, 0, 7),
            (-300, 20, 9),
            (0, 95, 10),
            (300, 95, 12),
            (1000, 95, 14),
        ] {
            let source = (P as i64 - P as i64 * ppm / 1_000_000) as u64;
            let r = minute(source, true, false, false);
            assert!(r.torn >= bare, "{ppm} ppm unheld: {r:?}");
            let r = minute(source, true, true, false);
            assert_eq!((r.torn, r.hold), (0, "following"), "{ppm} ppm");
            assert!(r.dropped <= dropped, "{ppm} ppm: {r:?}");
        }
    }

    /// Lost and late frames leave a variable panel to refresh by itself, which is no evidence of
    /// a fixed one.
    #[test]
    fn a_stream_that_drops_frames_keeps_the_hold() {
        for ppm in [-300i64, 0, 300] {
            let source = (P as i64 - P as i64 * ppm / 1_000_000) as u64;
            let bare = minute(source, true, false, true);
            let r = minute(source, true, true, true);
            assert_ne!(r.hold, "fixed", "{ppm} ppm: {r:?}");
            assert!(r.torn * 2 <= bare.torn, "{ppm} ppm: {r:?} against {bare:?}");
        }
    }

    #[test]
    fn a_fixed_panel_ends_the_hold() {
        for source in [P - P / 3_000, P, P + P / 3_000] {
            let r = minute(source, false, true, false);
            assert_eq!(r.hold, "fixed", "{source}: {r:?}");
            assert!(r.dropped <= 4, "{source}: {r:?}");
            let r = minute(source, false, true, true);
            assert_eq!(r.hold, "fixed", "{source} with dips: {r:?}");
        }
    }

    /// Two frames missing every third of a second, so no run of presents is long.
    #[test]
    fn a_rough_stream_still_tells_the_panels_apart() {
        for (variable, want) in [(false, true), (true, false)] {
            let mut panel = Panel {
                scan_ns: 0,
                variable,
            };
            let mut hold = CeilingHold::default();
            let mut fixed = false;
            for k in (0..1_800u64).filter(|k| k % 20 > 1) {
                let until = hold.until_ns(P, P);
                let out = (1_000_000_000 + k * P).max(until) + 300_000;
                let (_, gap) = panel.present(out);
                hold.note_present(out, until, P);
                fixed |= until > 0 && hold.note_gap(gap, P);
            }
            assert_eq!(fixed, want, "variable {variable}");
        }
    }

    #[test]
    fn a_stream_off_the_panels_rate_is_never_held() {
        for source in [P / 2, P * 95 / 100, P * 105 / 100, P * 2] {
            let r = minute(source, true, true, false);
            assert_eq!((r.dropped, r.hold), (0, ""), "{source}");
        }
    }
}
