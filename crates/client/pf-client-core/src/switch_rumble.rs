//! A Switch Pro Controller's rumble reports from the host, for a client whose own pad is a Pro.
//! The host forwards the rumble a game writes to its virtual Pro as a `0x10` `HidRaw`. Written
//! to the pad as is, both bands play at the game's frequencies. [`report`] takes the report out
//! of the `HidRaw`, [`Pacer`] times the writes, and [`bands`] reads a report as amplitudes and
//! frequencies for a platform that takes those instead of bytes. [`encode`] goes the other way,
//! for a rumble this client makes itself.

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
/// SDL repeats a held rumble about every 50 ms, so a host quiet this long has stopped, or its
/// stop report was lost.
const HOLD: Duration = Duration::from_millis(150);

/// One side's high-band amplitude step, 0..=100: byte 1's top 7 bits.
fn high_step(side: &[u8]) -> u8 {
    (side[1] & 0xFE) / 2
}

/// One side's low-band amplitude step, 0..=100: byte 3 above `0x40`, doubled, plus byte 2's
/// top bit.
fn low_step(side: &[u8]) -> u8 {
    side[3].saturating_sub(0x40).saturating_mul(2) | (side[2] >> 7)
}

/// No band of either side moves a motor.
fn silent(report: &[u8; REPORT_LEN]) -> bool {
    report[2..]
        .chunks(4)
        .all(|s| high_step(s) == 0 && low_step(s) == 0)
}

/// One side of a report as amplitudes `0.0..=1.0` and frequencies in Hz, the values libnx's
/// `HidVibrationValue` takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bands {
    pub amp_low: f32,
    pub freq_low: f32,
    pub amp_high: f32,
    pub freq_high: f32,
}

/// Both sides of a report, `[left, right]`. A frequency code `c` is `10 × 2^(c / 32)` Hz: the
/// high band stores `(c − 0x60) × 4` in 9 bits (byte 0 and byte 1's bit 0), the low band
/// `c − 0x40` in byte 2's low 7 bits.
pub fn bands(report: &[u8; REPORT_LEN]) -> [Bands; 2] {
    let hz = |code: f32| 10.0 * (code / 32.0).exp2();
    let side = |s: &[u8]| {
        let high_code = u16::from(s[0]) | (u16::from(s[1] & 1) << 8);
        Bands {
            amp_low: amplitude(low_step(s)),
            freq_low: hz(f32::from(s[2] & 0x7F) + 64.0),
            amp_high: amplitude(high_step(s)),
            freq_high: hz(f32::from(high_code) / 4.0 + 96.0),
        }
    };
    [side(&report[2..6]), side(&report[6..10])]
}

/// The Switch's own amplitude table, in thousandths by step, as `hid-nintendo` and the host's
/// `switch_proto` carry it.
#[rustfmt::skip]
const AMPS: [u16; 101] = [
       0,   10,   12,   14,   17,   20,   24,   28,   33,   40,
      47,   56,   67,   80,   95,  112,  117,  123,  128,  134,
     140,  146,  152,  159,  166,  173,  181,  189,  198,  206,
     215,  225,  230,  235,  240,  245,  251,  256,  262,  268,
     273,  279,  286,  292,  298,  305,  311,  318,  325,  332,
     340,  347,  355,  362,  370,  378,  387,  395,  404,  413,
     422,  431,  440,  450,  460,  470,  480,  491,  501,  512,
     524,  535,  547,  559,  571,  584,  596,  609,  623,  636,
     650,  665,  679,  694,  709,  725,  741,  757,  773,  790,
     808,  825,  843,  862,  881,  900,  920,  940,  960,  981,
    1003,
];

/// An amplitude step as `0.0..=1.0`.
fn amplitude(step: u8) -> f32 {
    let thousandths = AMPS[usize::from(step).min(AMPS.len() - 1)];
    (f32::from(thousandths) / 1000.0).min(1.0)
}

/// The first step at least as strong as `amp`.
fn step(amp: f32) -> u8 {
    let want = (amp.clamp(0.0, 1.0) * 1000.0) as u16;
    AMPS.iter().position(|&a| a >= want).unwrap_or(100) as u8
}

/// A report that plays `sides`, `[left, right]`: what [`bands`] reads back. The pad takes
/// 41 to 626 Hz on the low band and 82 to 1253 Hz on the high one; a frequency outside is
/// clamped.
pub fn encode(sides: &[Bands; 2]) -> [u8; REPORT_LEN] {
    let code = |hz: f32| 32.0 * (hz.max(1.0) / 10.0).log2();
    let mut report = NEUTRAL;
    for (side, out) in sides.iter().zip(report[2..].chunks_mut(4)) {
        // The pad reads the high code in fours.
        let high =
            (((code(side.freq_high) - 96.0) * 4.0).round() as i32).clamp(4, 0x1FC) as u16 & !3;
        let low = ((code(side.freq_low) - 64.0).round() as i32).clamp(1, 0x7F) as u8;
        let (high_step, low_step) = (step(side.amp_high), step(side.amp_low));
        out[0] = high as u8;
        out[1] = (high_step * 2) | (high >> 8) as u8;
        out[2] = low | ((low_step & 1) << 7);
        out[3] = 0x40 + low_step / 2;
    }
    report
}

/// What SDL fills a Bluetooth rumble report up to.
const HALF_LEN: usize = 49;

/// `report` as one frame for each half of a Joy-Con pair, `[left, right]`, with packet number
/// `count`. A half gets its own side in both places, as SDL writes one, so it plays the same
/// whichever place it reads.
pub fn halves(report: &[u8; REPORT_LEN], count: u8) -> [[u8; HALF_LEN]; 2] {
    [2, 6].map(|side| {
        let mut frame = [0; HALF_LEN];
        frame[0] = report[0];
        frame[1] = count & 0x0F;
        frame[2..6].copy_from_slice(&report[side..side + 4]);
        frame[6..10].copy_from_slice(&report[side..side + 4]);
        frame
    })
}

/// The host's Switch rumble reports for one pad, paced for the pad: writes at least [`GAP`]
/// apart, the newest report wins, a playing report is written again every [`REFRESH`], and
/// [`HOLD`] after the host's last report the pad goes silent.
#[derive(Default)]
pub struct Pacer {
    /// The newest report not yet written.
    pending: Option<[u8; REPORT_LEN]>,
    /// The last report written, and when.
    written: Option<([u8; REPORT_LEN], Instant)>,
    /// When the host's last report arrived.
    heard: Option<Instant>,
    /// No write before this.
    not_before: Option<Instant>,
}

impl Pacer {
    /// A pacer that writes nothing before `t`: the writer the motors were taken from may still
    /// have writes in flight until then.
    pub fn not_before(t: Instant) -> Pacer {
        Pacer {
            not_before: Some(t),
            ..Pacer::default()
        }
    }

    /// Queue a report from the host.
    pub fn take(&mut self, report: [u8; REPORT_LEN], now: Instant) {
        self.pending = Some(report);
        self.heard = Some(now);
    }

    /// The report to write now, if any.
    pub fn due(&mut self, now: Instant) -> Option<[u8; REPORT_LEN]> {
        if self.not_before.is_some_and(|t| now < t) {
            return None;
        }
        let since = self.written.map(|(_, at)| now.duration_since(at));
        if since.is_some_and(|s| s < GAP) {
            return None;
        }
        let quiet = self.heard.is_some_and(|h| now.duration_since(h) >= HOLD);
        let next = match (self.pending.take(), self.written) {
            (Some(report), _) => report,
            (None, Some((last, _))) if !silent(&last) && quiet => NEUTRAL,
            (None, Some((last, _))) if !silent(&last) && since >= Some(REFRESH) => last,
            _ => return None,
        };
        self.written = Some((next, now));
        Some(next)
    }

    /// The last written report moves a motor.
    pub fn playing(&self) -> bool {
        self.written.is_some_and(|(last, _)| !silent(&last))
    }

    /// How long to wait before writing a stop for a pad that is playing, so the stop keeps the
    /// gap; `None` when the pad is silent.
    pub fn stop_wait(&self, now: Instant) -> Option<Duration> {
        let (last, at) = self.written?;
        (!silent(&last)).then(|| (at + GAP).saturating_duration_since(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SDL's classic encoding (`0x0074` / `0x3D`, ≈150 Hz both bands), the neutral side
    /// (160 / 320 Hz), and a high-band tick read back as libnx values.
    #[test]
    fn bands_read_frequencies_and_amplitudes() {
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let strong = [0x10, 0, 0x74, 0x00, 0x3D, 0x72, 0x00, 0x51, 0x40, 0x40];
        let [left, right] = bands(&strong);
        assert!(
            near(left.freq_low, 149.9) && near(left.freq_high, 149.9),
            "{left:?}"
        );
        assert_eq!((left.amp_low, left.amp_high), (1.0, 0.0));
        assert!(
            near(right.freq_low, 160.0) && near(right.freq_high, 320.0),
            "{right:?}"
        );
        assert_eq!((right.amp_low, right.amp_high), (0.0, 0.273));
        let [rest, _] = bands(&NEUTRAL);
        assert_eq!((rest.amp_low, rest.amp_high), (0.0, 0.0));
        assert!(silent(&NEUTRAL) && !silent(&strong));
    }

    /// A report read as bands encodes back to the same bytes, and silence encodes neutral.
    #[test]
    fn bands_encode_back_to_their_report() {
        let strong = [0x10, 0, 0x74, 0x00, 0x3D, 0x72, 0x00, 0x51, 0x40, 0x40];
        assert_eq!(encode(&bands(&strong)), strong);
        assert_eq!(encode(&bands(&NEUTRAL)), NEUTRAL);
        let tick = Bands {
            amp_low: 0.0,
            freq_low: 160.0,
            amp_high: 0.5,
            freq_high: 320.0,
        };
        let [left, _] = bands(&encode(&[tick; 2]));
        assert!((left.freq_high - 320.0).abs() < 1.0 && left.amp_low == 0.0);
        assert!((left.amp_high - 0.5).abs() < 0.02, "{left:?}");
    }

    /// Each half of a pair gets its own side twice and a packet number of four bits.
    #[test]
    fn a_pair_splits_into_its_halves() {
        let report = [0x10, 0, 1, 2, 3, 4, 5, 6, 7, 8];
        let [left, right] = halves(&report, 0x1F);
        assert_eq!(left[..10], [0x10, 0x0F, 1, 2, 3, 4, 1, 2, 3, 4]);
        assert_eq!(right[..10], [0x10, 0x0F, 5, 6, 7, 8, 5, 6, 7, 8]);
        assert!(left[10..].iter().chain(&right[10..]).all(|&b| b == 0));
    }

    /// Gap, newest-wins, refresh while playing, and silence once the host goes quiet.
    #[test]
    fn the_pacer_spaces_refreshes_and_ends_rumble() {
        let ms = |n: u64| Duration::from_millis(n);
        let t0 = Instant::now();
        let a = [0x10, 0, 0, 0x51, 0x40, 0x40, 0, 0x51, 0x40, 0x40];
        let b = [0x10, 0, 0x74, 0, 0x3D, 0x72, 0x74, 0, 0x3D, 0x72];
        let mut p = Pacer::not_before(t0 + ms(30));
        assert_eq!(p.due(t0), None, "nothing taken");
        p.take(a, t0);
        assert_eq!(p.due(t0 + ms(10)), None, "the first waits for its start");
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
        assert_eq!(p.stop_wait(t0 + ms(500)), None, "silent: nothing to stop");
        let mut q = Pacer::default();
        q.take(a, t0);
        assert_eq!(q.due(t0), Some(a), "no start time: at once");
        assert_eq!(
            q.stop_wait(t0 + ms(10)),
            Some(ms(20)),
            "a stop keeps the gap"
        );
    }
}
