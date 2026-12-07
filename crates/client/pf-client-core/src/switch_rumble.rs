//! A Switch Pro Controller's rumble reports from the host, for a client whose own pad is a Pro.
//! The host forwards each `0x10` report a game writes to its virtual Pro as a `HidRaw`. Written
//! to the pad through SDL's effect call, both bands play at the game's frequencies. [`report`]
//! takes the report out of the `HidRaw`, [`Pacer`] times the writes.

use std::time::{Duration, Instant};

/// A Switch rumble report: id `0x10`, packet number, 4 bytes per side.
pub const REPORT_LEN: usize = 10;
/// Both sides at rest.
pub const NEUTRAL: [u8; REPORT_LEN] = [0x10, 0, 0, 0x01, 0x40, 0x40, 0, 0x01, 0x40, 0x40];

/// The rumble report in a `HidRaw` output report's bytes, if they are one.
pub fn report(data: &[u8]) -> Option<[u8; REPORT_LEN]> {
    <[u8; REPORT_LEN]>::try_from(data)
        .ok()
        .filter(|r| r[0] == 0x10)
}

/// SDL writes an effect at once. A pad written faster than this can drop off Bluetooth.
const GAP: Duration = Duration::from_millis(30);
/// The pad stops a rumble that is not written again within 50 ms.
const REFRESH: Duration = Duration::from_millis(40);
/// Writers repeat a rumble every 40–50 ms, so a host quiet this long has stopped, or its
/// stop report was lost.
const HOLD: Duration = Duration::from_millis(150);

/// No band of either side moves a motor. Amplitude is byte 1's top 7 bits (high band) and
/// byte 3 above `0x40` plus byte 2's top bit (low band).
fn silent(report: &[u8; REPORT_LEN]) -> bool {
    report[2..]
        .chunks(4)
        .all(|s| s[1] & 0xFE == 0 && s[2] & 0x80 == 0 && s[3] <= 0x40)
}

/// The host's Switch rumble reports for one pad, paced for SDL's effect call: writes at
/// least [`GAP`] apart, the newest report wins, a playing report is written again every
/// [`REFRESH`], and [`HOLD`] after the host's last report the pad goes silent.
#[derive(Default)]
pub struct Pacer {
    /// The newest report not yet written.
    pending: Option<[u8; REPORT_LEN]>,
    /// The last report written, and when.
    written: Option<([u8; REPORT_LEN], Instant)>,
    /// When the host's last report arrived.
    heard: Option<Instant>,
}

impl Pacer {
    /// Queue a report from the host. The first waits one gap: taking the motors from SDL's
    /// own rumble may have just written a stop.
    pub fn take(&mut self, report: [u8; REPORT_LEN], now: Instant) {
        self.written.get_or_insert((NEUTRAL, now));
        self.pending = Some(report);
        self.heard = Some(now);
    }

    /// The report to write now, if any.
    pub fn due(&mut self, now: Instant) -> Option<[u8; REPORT_LEN]> {
        let (last, at) = self.written?;
        let since = now.duration_since(at);
        if since < GAP {
            return None;
        }
        let quiet = self.heard.is_some_and(|h| now.duration_since(h) >= HOLD);
        let next = match self.pending.take() {
            Some(report) => report,
            None if silent(&last) => return None,
            None if quiet => NEUTRAL,
            None if since >= REFRESH => last,
            None => return None,
        };
        self.written = Some((next, now));
        Some(next)
    }

    /// The last written report moves a motor.
    pub fn playing(&self) -> bool {
        self.written.is_some_and(|(last, _)| !silent(&last))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gap, newest-wins, refresh while playing, and silence once the host goes quiet.
    #[test]
    fn the_pacer_spaces_refreshes_and_ends_rumble() {
        let ms = |n: u64| Duration::from_millis(n);
        let t0 = Instant::now();
        let a = [0x10, 0, 0, 0x51, 0x40, 0x40, 0, 0x51, 0x40, 0x40];
        let b = [0x10, 0, 0x74, 0, 0x3D, 0x72, 0x74, 0, 0x3D, 0x72];
        let mut p = Pacer::default();
        assert_eq!(p.due(t0), None, "nothing taken");
        p.take(a, t0);
        assert_eq!(p.due(t0 + ms(10)), None, "the first waits one gap");
        p.take(b, t0 + ms(20));
        assert_eq!(p.due(t0 + ms(30)), Some(b), "newest wins");
        assert!(p.playing());
        assert_eq!(p.due(t0 + ms(60)), None, "inside the refresh");
        assert_eq!(p.due(t0 + ms(70)), Some(b), "refreshed");
        assert_eq!(p.due(t0 + ms(150)), Some(b));
        assert_eq!(p.due(t0 + ms(170)), None, "inside the gap");
        assert_eq!(p.due(t0 + ms(180)), Some(NEUTRAL), "the host went quiet");
        assert!(!p.playing());
        assert_eq!(p.due(t0 + ms(400)), None, "silence is not refreshed");
        p.take(NEUTRAL, t0 + ms(400));
        assert_eq!(p.due(t0 + ms(430)), Some(NEUTRAL), "a host stop is written");
        assert_eq!(p.due(t0 + ms(500)), None);
    }
}
