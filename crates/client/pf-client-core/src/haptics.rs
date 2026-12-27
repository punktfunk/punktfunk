//! The console's haptic cues, from a name to what an actuator plays.
//!
//! A [`MenuPulse`] says what happened. [`beats`] says how it feels: a few timed events, each
//! one click or a held buzz, with a strength and a sharpness from 0 to 1. A renderer per kind
//! of actuator turns the beats into what that actuator takes: [`motors`] for two spinning
//! motors, [`bands`] for the two frequency bands of a Switch pad, [`steam`] for a Steam
//! pad's pulse command, [`coils`] and [`speaker`] as PCM for a pad with voice coils. A
//! platform with a pattern player of its own takes the beats as they are.
//!
//! Every number here is a feel, tuned by hand on real pads. The console's Feel screen plays
//! each cue on the pad in hand.

use crate::menu_nav::MenuPulse;
use crate::switch_rumble::Bands;

/// One event of a pattern.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beat {
    /// Start, in ms after the cue.
    pub at_ms: u16,
    /// How long it is held, in ms. 0 is one click.
    pub len_ms: u16,
    /// Strength, 0..=1.
    pub intensity: f32,
    /// 0 is a dull thud, 1 a crisp tick.
    pub sharpness: f32,
}

/// Where a cue plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hands {
    /// The controller that acted.
    Pad,
    /// The device itself: a finger on its screen acted.
    Body,
}

/// One cue on its way to an actuator.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Feel {
    pub cue: MenuPulse,
    pub hands: Hands,
    /// -1 plays in the left hand, 1 in the right, 0 in both.
    pub pan: f32,
    /// Scales every beat's strength, 0..=1. A held direction's repeats play softer.
    pub gain: f32,
    /// The pad's own speaker plays the cue too. Not with a sound font of the main output
    /// ([`crate::menu_sound::Font`]): the cue would sound twice.
    pub ticks: bool,
}

impl Feel {
    /// `cue` at full strength in both hands of a controller.
    pub fn pad(cue: MenuPulse) -> Feel {
        Feel {
            cue,
            hands: Hands::Pad,
            pan: 0.0,
            gain: 1.0,
            ticks: true,
        }
    }

    /// The feel in one word per field: the cue, an adjusted value's percent, the pan, the gain,
    /// and `mute` where the pad's speaker stays silent.
    /// A shell in another language gets it with each cue and hands it back for the PCM or the
    /// pulses only this module renders.
    pub fn key(&self) -> String {
        let percent = match self.cue {
            MenuPulse::Adjust(percent) => percent,
            _ => 0,
        };
        let mute = if self.ticks { "" } else { " mute" };
        format!(
            "{} {percent} {} {}{mute}",
            self.cue.name(),
            self.pan,
            self.gain
        )
    }

    /// The feel a [`Feel::key`] names. The shell picked an actuator of the controller, so
    /// `hands` is always the pad.
    pub fn from_key(key: &str) -> Option<Feel> {
        let mut words = key.split(' ');
        let name = words.next()?;
        let percent = words.next()?.parse().ok()?;
        let cue = match MenuPulse::ALL.into_iter().find(|c| c.name() == name)? {
            MenuPulse::Adjust(_) => MenuPulse::Adjust(percent),
            cue => cue,
        };
        Some(Feel {
            cue,
            hands: Hands::Pad,
            pan: words.next()?.parse().ok()?,
            gain: words.next()?.parse().ok()?,
            ticks: words.next() != Some("mute"),
        })
    }
}

const fn click(at_ms: u16, intensity: f32, sharpness: f32) -> Beat {
    Beat {
        at_ms,
        len_ms: 0,
        intensity,
        sharpness,
    }
}

const fn held(at_ms: u16, len_ms: u16, intensity: f32, sharpness: f32) -> Beat {
    Beat {
        at_ms,
        len_ms,
        intensity,
        sharpness,
    }
}

/// How `cue` feels at full strength. A step ends well inside
/// [`crate::menu_nav::MENU_REPEAT_INTERVAL`], so a held direction's steps never overlap.
fn pattern(cue: MenuPulse) -> Vec<Beat> {
    match cue {
        MenuPulse::Move => vec![click(0, 0.45, 0.75)],
        MenuPulse::Confirm => vec![click(0, 0.8, 0.55)],
        // A bump and its softer echo, as a list recoils.
        MenuPulse::Boundary => vec![click(0, 0.7, 0.18), click(70, 0.35, 0.15)],
        MenuPulse::Back => vec![click(0, 0.5, 0.35)],
        MenuPulse::Tab => vec![click(0, 0.65, 0.5)],
        MenuPulse::Open => vec![held(0, 45, 0.25, 0.3), click(50, 0.6, 0.65)],
        MenuPulse::Key => vec![click(0, 0.3, 0.9)],
        // On rises, off falls.
        MenuPulse::Toggle(true) => vec![click(0, 0.45, 0.45), click(55, 0.65, 0.85)],
        MenuPulse::Toggle(false) => vec![click(0, 0.6, 0.8), click(55, 0.4, 0.35)],
        MenuPulse::Adjust(percent) => {
            let level = f32::from(percent.min(100)) / 100.0;
            vec![click(0, 0.4, 0.25 + 0.7 * level)]
        }
        MenuPulse::Hold => vec![
            held(0, 40, 0.2, 0.3),
            held(40, 40, 0.35, 0.4),
            held(80, 40, 0.5, 0.5),
            click(125, 0.9, 0.6),
        ],
        MenuPulse::Launch => vec![
            click(0, 0.6, 0.4),
            held(40, 110, 0.3, 0.35),
            held(150, 110, 0.5, 0.55),
            click(280, 1.0, 0.8),
        ],
        MenuPulse::Success => vec![click(0, 0.5, 0.6), click(110, 0.8, 0.85)],
        MenuPulse::Fail => vec![
            held(0, 60, 0.7, 0.15),
            held(110, 60, 0.7, 0.15),
            held(220, 60, 0.7, 0.15),
        ],
    }
}

/// The beats of `feel`, in time order, each strength scaled by the feel's gain.
pub fn beats(feel: &Feel) -> Vec<Beat> {
    let gain = feel.gain.clamp(0.0, 1.0);
    let mut beats = pattern(feel.cue);
    for b in &mut beats {
        b.intensity *= gain;
    }
    beats
}

/// One note of a tune.
struct Note {
    at_ms: u16,
    len_ms: u16,
    hz: f32,
    /// 0..=1.
    level: f32,
}

const fn note(at_ms: u16, len_ms: u16, hz: f32, level: f32) -> Note {
    Note {
        at_ms,
        len_ms,
        hz,
        level,
    }
}

/// G4 up to C5.
const LAUNCH_TUNE: [Note; 2] = [note(0, 90, 392.0, 0.6), note(110, 140, 523.3, 0.7)];
/// C5 up to E5.
const SUCCESS_TUNE: [Note; 2] = [note(0, 70, 523.3, 0.5), note(90, 110, 659.3, 0.6)];
/// G3 twice.
const FAIL_TUNE: [Note; 2] = [note(0, 90, 196.0, 0.7), note(140, 90, 196.0, 0.7)];

/// The tune a cue plays where an actuator holds a pitch: a Switch pad's high band, a pad's
/// speaker. Most cues have none and play their beats there.
fn tune(cue: MenuPulse) -> &'static [Note] {
    match cue {
        MenuPulse::Launch => &LAUNCH_TUNE,
        MenuPulse::Success => &SUCCESS_TUNE,
        MenuPulse::Fail => &FAIL_TUNE,
        _ => &[],
    }
}

/// How much of a beat each motor or band takes, `(low, high)`: all low up to sharpness 0.3,
/// all high from 0.7, both in between. The stronger of the two is always 1.
fn low_high(sharpness: f32) -> (f32, f32) {
    let low = ((0.7 - sharpness) / 0.4).clamp(0.0, 1.0);
    let high = ((sharpness - 0.3) / 0.4).clamp(0.0, 1.0);
    let top = low.max(high);
    (low / top, high / top)
}

/// The left and the right hand's share of a cue panned to `pan`. The far hand keeps a
/// fifth, so a panned cue never reads as a dead side.
fn side_gains(pan: f32) -> [f32; 2] {
    let pan = pan.clamp(-1.0, 1.0);
    [1.0 - 0.8 * pan.max(0.0), 1.0 + 0.8 * pan.min(0.0)]
}

/// Two motors' levels for a stretch of time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotorStep {
    pub at_ms: u16,
    pub ms: u16,
    /// The heavy motor, 0..=65535.
    pub low: u16,
    /// The light motor, 0..=65535.
    pub high: u16,
}

/// A menu cue at full motor power would rattle the pad.
const MOTOR_GAIN: f32 = 0.45;
/// A motor's click lasts this much longer at sharpness 0 than at 1: the heavy motor spins up
/// slowly.
const MOTOR_DULL_MS: f32 = 40.0;

/// `feel` for a pad with a heavy low motor and a light high one. A click lasts `floor_ms` at
/// least: the shortest run the pad's motors answer. The two motors sit in different grips,
/// so the pan is not played.
pub fn motors(feel: &Feel, floor_ms: u16) -> Vec<MotorStep> {
    beats(feel)
        .iter()
        .map(|b| {
            let (low, high) = low_high(b.sharpness);
            let level = |share: f32| (b.intensity * share * MOTOR_GAIN * 65535.0) as u16;
            let ms = match b.len_ms {
                0 => floor_ms + ((1.0 - b.sharpness) * MOTOR_DULL_MS) as u16,
                len => len.max(floor_ms),
            };
            MotorStep {
                at_ms: b.at_ms,
                ms,
                low: level(low),
                high: level(high),
            }
        })
        .collect()
}

/// A Switch pad's two bands on each side, `[left, right]`, for a stretch of time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandStep {
    pub at_ms: u16,
    pub ms: u16,
    pub sides: [Bands; 2],
}

/// A click on a Switch pad: the shortest stretch a Bluetooth pad's report rate can start
/// and stop.
const BAND_CLICK_MS: u16 = 30;

/// `feel` for a Joy-Con or a Switch Pro Controller. The bands stay near the actuator's two
/// resonances, 160 and 320 Hz, where it is strongest. A cue with a tune plays the tune on
/// the high band.
pub fn bands(feel: &Feel) -> Vec<BandStep> {
    let gains = side_gains(feel.pan);
    let tune = tune(feel.cue);
    if !tune.is_empty() {
        let gain = feel.gain.clamp(0.0, 1.0);
        return tune
            .iter()
            .map(|n| BandStep {
                at_ms: n.at_ms,
                ms: n.len_ms,
                sides: gains.map(|g| Bands {
                    amp_low: 0.0,
                    freq_low: 160.0,
                    amp_high: n.level * gain * g,
                    freq_high: n.hz,
                }),
            })
            .collect();
    }
    beats(feel)
        .iter()
        .map(|b| {
            let (low, high) = low_high(b.sharpness);
            BandStep {
                at_ms: b.at_ms,
                ms: if b.len_ms == 0 {
                    BAND_CLICK_MS
                } else {
                    b.len_ms
                },
                sides: gains.map(|g| Bands {
                    amp_low: b.intensity * low * g,
                    freq_low: 140.0 + 40.0 * b.sharpness,
                    amp_high: b.intensity * high * g,
                    freq_high: 280.0 + 80.0 * b.sharpness,
                }),
            }
        })
        .collect()
}

/// One pulse train of a Steam pad's haptic command `0x8F`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SteamStep {
    pub at_ms: u16,
    /// 0 the left trackpad, 1 the right, 2 both.
    pub side: u8,
    /// How long each pulse drives the actuator, in µs.
    pub on_us: u16,
    /// The rest between two pulses, in µs.
    pub off_us: u16,
    pub count: u16,
}

impl SteamStep {
    /// The feature report that plays it: report id 0, the command, its length, then the
    /// fields little-endian and a gain of 0 dB. The report numbers the right trackpad 0 and
    /// the left one 1.
    pub fn report(&self) -> [u8; 65] {
        let mut r = [0u8; 65];
        r[1] = 0x8F;
        r[2] = 8;
        r[3] = match self.side {
            0 => 1,
            1 => 0,
            both => both,
        };
        r[4..6].copy_from_slice(&self.on_us.to_le_bytes());
        r[6..8].copy_from_slice(&self.off_us.to_le_bytes());
        r[8..10].copy_from_slice(&self.count.to_le_bytes());
        r
    }

    /// The output report that plays it on a Steam Controller 2, SDL's `MsgHapticPulse`: the id,
    /// a bit per trackpad with the left one lowest, then the fields as in [`Self::report`]
    /// without a gain.
    pub fn output_report(&self) -> [u8; 8] {
        let mut r = [0u8; 8];
        r[0] = 0x81;
        r[1] = match self.side {
            0 => 0b01,
            1 => 0b10,
            _ => 0b11,
        };
        r[2..4].copy_from_slice(&self.on_us.to_le_bytes());
        r[4..6].copy_from_slice(&self.off_us.to_le_bytes());
        r[6..8].copy_from_slice(&self.count.to_le_bytes());
        r
    }
}

/// `feel` for a Steam Deck's trackpads or a Steam Controller. One pulse is a tick; a duller
/// click is a few pulses 4 ms apart; a held beat is a train at 60 to 300 Hz whose duty is
/// the strength.
pub fn steam(feel: &Feel) -> Vec<SteamStep> {
    let side = match feel.pan {
        p if p < -0.3 => 0,
        p if p > 0.3 => 1,
        _ => 2,
    };
    beats(feel)
        .iter()
        .map(|b| {
            let (on, off, count) = if b.len_ms == 0 {
                let on = 200.0 + 1000.0 * b.intensity;
                let count = 1 + ((1.0 - b.sharpness) * 3.0) as u16;
                (on, if count > 1 { 4000.0 - on } else { 0.0 }, count)
            } else {
                let period = 1_000_000.0 / (60.0 + 240.0 * b.sharpness);
                let on = period * (0.05 + 0.25 * b.intensity);
                let count = (f32::from(b.len_ms) * 1000.0 / period).max(1.0) as u16;
                (on, period - on, count)
            };
            SteamStep {
                at_ms: b.at_ms,
                side,
                on_us: on as u16,
                off_us: off as u16,
                count,
            }
        })
        .collect()
}

/// Adds a sine burst to interleaved stereo `out`, growing it to fit. `ring` lets the burst
/// die away over its length, as a struck thing does; otherwise it holds its level and ends in
/// a 4 ms fade. A 1 ms rise at the start keeps both from clicking.
fn burst(
    out: &mut Vec<f32>,
    rate: u32,
    at_ms: u16,
    len_ms: f32,
    hz: f32,
    level: [f32; 2],
    ring: bool,
) {
    let rate = rate as f32;
    let start = (f32::from(at_ms) * rate / 1000.0) as usize;
    let frames = (len_ms * rate / 1000.0) as usize;
    if out.len() < (start + frames) * 2 {
        out.resize((start + frames) * 2, 0.0);
    }
    let (rise, fade) = (rate / 1000.0, rate / 250.0);
    for k in 0..frames {
        let t = k as f32 / rate;
        let shape = if ring {
            (-t * 4000.0 / len_ms).exp()
        } else {
            ((frames - k) as f32 / fade).min(1.0)
        };
        let sample = (std::f32::consts::TAU * hz * t).sin() * shape * (k as f32 / rise).min(1.0);
        out[(start + k) * 2] += sample * level[0];
        out[(start + k) * 2 + 1] += sample * level[1];
    }
}

/// A voice coil at full scale is a slap, not a menu tick.
const COIL_GAIN: f32 = 0.8;
/// The speaker ticks under a television's own sound, not over it.
const SPEAKER_GAIN: f32 = 0.35;

/// `feel` as PCM for a pad's two voice coils, interleaved left and right at `rate` Hz. A
/// click is a burst that rings out: 70 Hz and long when dull, 300 Hz and short when crisp.
pub fn coils(feel: &Feel, rate: u32) -> Vec<f32> {
    let gains = side_gains(feel.pan);
    let mut out = Vec::new();
    for b in beats(feel) {
        let level = gains.map(|g| g * b.intensity * COIL_GAIN);
        if b.len_ms == 0 {
            let len = 12.0 + 28.0 * (1.0 - b.sharpness);
            let hz = 70.0 + 230.0 * b.sharpness;
            burst(&mut out, rate, b.at_ms, len, hz, level, true);
        } else {
            let hz = 60.0 + 180.0 * b.sharpness;
            burst(
                &mut out,
                rate,
                b.at_ms,
                f32::from(b.len_ms),
                hz,
                level,
                false,
            );
        }
    }
    for s in &mut out {
        *s = s.clamp(-1.0, 1.0);
    }
    out
}

/// `feel` as a quiet sound for a pad's speaker, interleaved stereo at `rate` Hz: a cue's
/// tune an octave up where it has one, else a tick per click and a soft tone per held beat.
/// Empty for a feel without [`Feel::ticks`].
pub fn speaker(feel: &Feel, rate: u32) -> Vec<f32> {
    let mut out = Vec::new();
    if !feel.ticks {
        return out;
    }
    let tune = tune(feel.cue);
    let gain = feel.gain.clamp(0.0, 1.0) * SPEAKER_GAIN;
    for n in tune {
        let level = [n.level * gain; 2];
        burst(
            &mut out,
            rate,
            n.at_ms,
            f32::from(n.len_ms),
            n.hz * 2.0,
            level,
            false,
        );
    }
    if tune.is_empty() {
        for b in beats(feel) {
            let level = b.intensity * SPEAKER_GAIN;
            if b.len_ms == 0 {
                let hz = 900.0 + 1500.0 * b.sharpness;
                burst(&mut out, rate, b.at_ms, 18.0, hz, [level; 2], true);
            } else {
                let hz = 440.0 + 660.0 * b.sharpness;
                let len = f32::from(b.len_ms);
                burst(&mut out, rate, b.at_ms, len, hz, [level * 0.4; 2], false);
            }
        }
    }
    for s in &mut out {
        *s = s.clamp(-1.0, 1.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu_nav::MENU_REPEAT_INTERVAL;

    fn left(cue: MenuPulse) -> Feel {
        Feel {
            pan: -1.0,
            ..Feel::pad(cue)
        }
    }

    fn peak(pcm: &[f32], channel: usize) -> f32 {
        let side = pcm.iter().skip(channel).step_by(2);
        side.fold(0.0, |top, s| top.max(s.abs()))
    }

    /// Every cue comes back from its key as it went, whatever its pan and gain.
    #[test]
    fn a_key_names_its_cue() {
        for cue in MenuPulse::ALL {
            for ticks in [true, false] {
                let feel = Feel {
                    gain: 0.6,
                    ticks,
                    ..left(cue)
                };
                assert_eq!(Feel::from_key(&feel.key()), Some(feel));
                assert_eq!(speaker(&feel, 48_000).is_empty(), !ticks);
            }
        }
        assert_eq!(Feel::pad(MenuPulse::Move).key(), "move 0 0 1");
        assert_eq!(Feel::from_key(""), None);
        assert_eq!(Feel::from_key("wobble 0 0 1"), None);
    }

    /// Every cue has beats in time order, inside the scales, done within 400 ms.
    #[test]
    fn every_cue_has_a_pattern_inside_the_scales() {
        for cue in MenuPulse::ALL {
            let beats = beats(&Feel::pad(cue));
            assert!(!beats.is_empty(), "{cue:?}");
            assert!(
                beats.windows(2).all(|w| w[0].at_ms <= w[1].at_ms),
                "{cue:?}"
            );
            for b in &beats {
                assert!((0.0..=1.0).contains(&b.intensity), "{cue:?}");
                assert!((0.0..=1.0).contains(&b.sharpness), "{cue:?}");
                assert!(b.at_ms + b.len_ms <= 400, "{cue:?}");
            }
        }
    }

    /// A held direction steps every repeat interval: on every actuator a step is over by then.
    #[test]
    fn a_step_ends_inside_the_repeat_interval() {
        let step = Feel::pad(MenuPulse::Move);
        let repeat = MENU_REPEAT_INTERVAL.as_millis() as u16;
        assert!(motors(&step, 40).iter().all(|m| m.at_ms + m.ms < repeat));
        assert!(bands(&step).iter().all(|b| b.at_ms + b.ms < repeat));
        let ms = coils(&step, 48_000).len() / 2 * 1000 / 48_000;
        assert!(ms < usize::from(repeat), "{ms} ms of PCM");
    }

    #[test]
    fn the_gain_scales_every_beat() {
        let soft = Feel {
            gain: 0.5,
            ..Feel::pad(MenuPulse::Boundary)
        };
        let (full, half) = (beats(&Feel::pad(MenuPulse::Boundary)), beats(&soft));
        assert_eq!(full.len(), half.len());
        for (f, h) in full.iter().zip(&half) {
            assert_eq!(h.intensity, f.intensity * 0.5);
        }
    }

    /// A crisp step is the light motor alone, a dull edge the heavy one, a press both; a
    /// click never runs shorter than the pad's floor.
    #[test]
    fn sharpness_picks_the_motor() {
        let first = |cue| motors(&Feel::pad(cue), 20)[0];
        let step = first(MenuPulse::Move);
        assert!(step.low == 0 && step.high > 0 && step.ms >= 20, "{step:?}");
        let edge = first(MenuPulse::Boundary);
        assert!(
            edge.low > 0 && edge.high == 0 && edge.ms > step.ms,
            "{edge:?}"
        );
        let press = first(MenuPulse::Confirm);
        assert!(press.low > 0 && press.high > 0, "{press:?}");
    }

    /// A cue panned left plays the right hand at a fifth; a cue with a tune plays its notes
    /// on the high band.
    #[test]
    fn bands_pan_and_play_tunes() {
        let [l, r] = bands(&left(MenuPulse::Move))[0].sides;
        assert!(l.amp_high > 0.0 && (r.amp_high - l.amp_high * 0.2).abs() < 1e-6);
        let launch = bands(&Feel::pad(MenuPulse::Launch));
        let pitches: Vec<f32> = launch.iter().map(|b| b.sides[0].freq_high).collect();
        assert_eq!(pitches, [392.0, 523.3]);
        assert!(launch.iter().all(|b| b.sides[0].amp_low == 0.0));
    }

    /// The report is the one the host forwards for a Deck's click, and a pan picks the pad.
    #[test]
    fn a_steam_step_writes_the_pulse_command() {
        let click = SteamStep {
            at_ms: 0,
            side: 0,
            on_us: 0x190,
            off_us: 0,
            count: 1,
        };
        assert_eq!(
            click.report()[..11],
            [0, 0x8F, 8, 1, 0x90, 1, 0, 0, 1, 0, 0]
        );
        assert!(click.report()[11..].iter().all(|&b| b == 0));
        let sides = [0, 1, 2].map(|side| SteamStep { side, ..click }.output_report());
        assert_eq!(sides[0], [0x81, 1, 0x90, 1, 0, 0, 1, 0]);
        assert_eq!([sides[1][1], sides[2][1]], [2, 3], "right, then both");
        assert_eq!(steam(&left(MenuPulse::Move))[0].side, 0);
        let both = steam(&Feel::pad(MenuPulse::Move))[0];
        assert_eq!((both.side, both.count, both.off_us), (2, 1, 0));
        let fail = steam(&Feel::pad(MenuPulse::Fail))[0];
        assert!(fail.count > 1 && fail.off_us > fail.on_us, "{fail:?}");
    }

    /// The coils' PCM spans the pattern, stays inside full scale and follows the pan; the
    /// speaker plays every cue, quieter than the coils.
    #[test]
    fn pcm_spans_the_pattern_and_pans() {
        let rate = 48_000;
        for cue in MenuPulse::ALL {
            let feel = Feel::pad(cue);
            let pcm = coils(&feel, rate);
            let end = beats(&feel).iter().map(|b| b.at_ms + b.len_ms).max();
            assert!(pcm.len() / 2 >= usize::from(end.unwrap()) * 48, "{cue:?}");
            assert!(peak(&pcm, 0) > 0.05 && peak(&pcm, 0) <= 1.0, "{cue:?}");
            let tick = speaker(&feel, rate);
            assert!(
                peak(&tick, 0) > 0.01 && peak(&tick, 0) <= SPEAKER_GAIN,
                "{cue:?}"
            );
        }
        let pcm = coils(&left(MenuPulse::Confirm), rate);
        assert!(peak(&pcm, 1) < peak(&pcm, 0) * 0.25);
    }
}
