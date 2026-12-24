//! What a recording of `tools/psvr2-recorder` or of the Mac app holds: which streams flowed and how
//! fast, how many lights each camera saw, how high the eyes were, where the app showed the hands,
//! and whether the calibrations are there. With the `hands` feature also what the learner of the
//! cameras' places makes of the lights.
//!
//! [`Summary::take`] gets every record in turn and keeps numbers, not packets. `Display` prints
//! the text of `psvr2-recorder --replay`.

use std::fmt;

#[cfg(feature = "hands")]
use crate::hands::RecordingLearner;
use crate::light_timing::LATE_NS;
use crate::math::{length, sub};
use crate::psvr2::protocol::{SlamRecord, StatusReport};
use crate::recording::{Record, Stream};
use crate::sense::{led_phase, Calibration, InputReport, CALIBRATION_REPORT_ID, OUTPUT_REPORT_LEN};
use crate::tracking::clock::{ClockOffset, VtsUnwrapper};
use crate::tracking::HeadTracker;
use crate::{
    calibration_entries, CameraCalibration, FloorMove, Headset, LightReport, Side, CAMERAS,
    CAMERA_CALIBRATION,
};

const CAMERA_NAMES: [&str; CAMERAS] = ["bottom left", "bottom right", "top left", "top right"];

/// The streams in the order they are printed.
const STREAMS: [(Stream, &str); 12] = [
    (Stream::Status, "motion sensor"),
    (Stream::Slam, "head pose"),
    (Stream::Lights, "lights"),
    (Stream::CameraCalibration, "calibration"),
    (Stream::Picture, "pictures"),
    (Stream::Gaze, "gaze"),
    (Stream::LeftIn, "left controller"),
    (Stream::RightIn, "right controller"),
    (Stream::LeftOut, "sent to left"),
    (Stream::RightOut, "sent to right"),
    (Stream::HeadsetOut, "sent to headset"),
    (Stream::Shown, "hands shown"),
];

/// Lights a place can be worked out from.
const ENOUGH: usize = 4;

#[derive(Default)]
struct Flow {
    packets: u64,
    first_ns: u64,
    last_ns: u64,
    gap_ns: u64,
    smallest: usize,
    largest: usize,
}

impl Flow {
    fn take(&mut self, at_ns: u64, bytes: usize) {
        if self.packets == 0 {
            (self.first_ns, self.last_ns) = (at_ns, at_ns);
            self.smallest = bytes;
        }
        self.gap_ns = self.gap_ns.max(at_ns.saturating_sub(self.last_ns));
        self.last_ns = self.last_ns.max(at_ns);
        self.smallest = self.smallest.min(bytes);
        self.largest = self.largest.max(bytes);
        self.packets += 1;
    }

    /// Packets a second between the first and the last.
    fn rate(&self) -> f64 {
        let s = self.last_ns.saturating_sub(self.first_ns) as f64 * 1e-9;
        if s > 0.0 {
            (self.packets - 1) as f64 / s
        } else {
            0.0
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Seen {
    lights: u64,
    most: usize,
    enough: u64,
}

/// The light commands one controller took.
#[derive(Default)]
struct Commands {
    count: u32,
    /// The number of the command in the newest report, `None` in a report without one.
    number: Option<u8>,
    /// When the last one was made, and the shortest time between two.
    made_us: Option<u32>,
    closest_us: Option<u32>,
    /// The last one switched the light off.
    off: bool,
}

/// Where the app showed one hand, answer by answer.
#[derive(Default)]
struct Shown {
    answers: u64,
    tracked: u64,
    held: u64,
    turn_only: u64,
    /// The cameras placed the hand since its controller came. A hand without a place now is held
    /// where they last had it; before that it is at an assumed place beside the head.
    placed: bool,
    /// When the hold that goes on began, and the longest one: its length and its beginning.
    held_ns: Option<u64>,
    longest_hold_ns: (u64, u64),
    /// Where the answer before had the hand, tracked or held.
    before: Option<[f32; 3]>,
    /// The largest step between two answers in a row, in metres, and when.
    largest_step: (f32, u64),
}

impl Shown {
    /// One answer. `body` is the hand's `PunktfunkVrBody`, `None` without a pose for it: its
    /// controller is not `there`, or the head has none.
    fn take(&mut self, there: bool, body: Option<&[u8]>, t_ns: u64) {
        let was = self.before.take();
        self.placed &= there;
        let Some(body) = body else {
            self.held_ns = None;
            return;
        };
        self.answers += 1;
        // `PunktfunkVrBody::tracking`: 1 is tracked, 2 the turn alone. Else nothing is known.
        match body[52] {
            1 => (self.tracked, self.placed, self.held_ns) = (self.tracked + 1, true, None),
            2 if self.placed => {
                self.held += 1;
                let since = *self.held_ns.get_or_insert(t_ns);
                let hold = (t_ns.saturating_sub(since), since);
                self.longest_hold_ns = self.longest_hold_ns.max(hold);
            }
            2 => self.turn_only += 1,
            _ => {}
        }
        if !self.placed {
            return;
        }
        let at = [0, 4, 8].map(|n| f32::from_le_bytes([0, 1, 2, 3].map(|k| body[n + k])));
        if let Some(was) = was {
            let step = length(sub(at, was));
            if step > self.largest_step.0 {
                self.largest_step = (step, t_ns);
            }
        }
        self.before = Some(at);
    }
}

#[derive(Default)]
struct Controller {
    commands: Commands,
    shown: Shown,
    /// How long after it was made macOS took each report for this controller.
    taken_ages_ns: Vec<i64>,
    refused: u64,
    missed: u64,
    sequence: Option<u32>,
    half: Option<Vec<u8>>,
    calibrated: bool,
}

#[derive(Default)]
pub struct Summary {
    flows: [Flow; STREAMS.len()],
    end_ns: u64,
    /// The headset's clock against the Mac's, from the motion sensor's packets: they arrive first.
    clock: ClockOffset,
    unwrap: VtsUnwrapper,
    pose_ages_ns: Vec<i64>,
    /// Fed as the app feeds it, for the floor.
    headset: Headset,
    worn: bool,
    /// The eyes' height at each pose while the headset is worn: raw, and above the floor.
    eyes_m: [Vec<f32>; 2],
    floor_moves: Vec<(u64, FloorMove)>,
    light_ages_ns: Vec<i64>,
    cameras: [Seen; CAMERAS],
    exposures: u64,
    missed_exposures: u64,
    /// Light reports that an earlier reader had left in the headset.
    old_lights: u64,
    /// Between exposures that followed each other: microseconds, and how many.
    steps_us: (u64, u64),
    counter: Option<(u32, u32)>,
    /// Lights and exposures: before the first light command, and since the last one.
    before: (u64, u64),
    since: (u64, u64),
    commanded_ns: Option<i64>,
    refused_lights: u64,
    whole_pictures: u64,
    entries: Vec<(u16, usize)>,
    calibration: Option<CameraCalibration>,
    #[cfg(feature = "hands")]
    learner: Option<RecordingLearner>,
    controllers: [Controller; 2],
    /// The clock of the sent reports' own time at the recording's start: 0 but in the app's files.
    uptime_us: u32,
    notes: Vec<(u64, String)>,
}

impl Summary {
    pub fn take(&mut self, record: &Record) {
        let Record { stream, t_ns, data } = record;
        // A time no Mac has. With the headset's time bounded below, no sum on a clock overflows.
        let at_ns = (*t_ns).min(1 << 60) as i64;
        self.end_ns = self.end_ns.max(*t_ns);
        if let Some(n) = STREAMS.iter().position(|s| s.0 == *stream) {
            self.flows[n].take(*t_ns, data.len());
        }
        match stream {
            Stream::Note => {
                let text = String::from_utf8_lossy(data);
                let uptime = text.strip_prefix("uptime_ns=");
                if let Some(ns) = uptime.and_then(|ns| ns.parse::<u64>().ok()) {
                    self.uptime_us = (ns / 1000) as u32;
                }
                self.notes.push((*t_ns, text.into_owned()));
            }
            Stream::Status => {
                let last = StatusReport::parse(data).ok();
                if let Some(sample) = last.and_then(|s| s.imu.last().copied()) {
                    let vts_ns = self.unwrap.unwrap_ns(sample.vts_us);
                    // A file can count on for ever. From here the next step can't overflow.
                    if vts_ns > 1 << 60 {
                        self.unwrap = VtsUnwrapper::default();
                    }
                    self.clock.update(vts_ns, at_ns);
                }
                if let Ok(status) = self.headset.feed_motion(data, at_ns) {
                    self.worn = status.worn;
                }
            }
            Stream::Slam => {
                if let Ok(pose) = SlamRecord::parse(data) {
                    let age = self.age(pose.vts_us, at_ns);
                    self.pose_ages_ns.extend(age);
                    self.eyes(&pose, data, at_ns);
                }
            }
            Stream::Lights => self.lights(data, at_ns),
            Stream::CameraCalibration => {
                for (kind, bytes) in calibration_entries(data) {
                    if !self.entries.contains(&(kind, bytes.len())) && self.entries.len() < 32 {
                        self.entries.push((kind, bytes.len()));
                    }
                    if kind == CAMERA_CALIBRATION && self.calibration.is_none() {
                        self.calibration = CameraCalibration::parse(bytes).ok();
                        #[cfg(feature = "hands")]
                        (self.learner = self.calibration.as_ref().map(RecordingLearner::new));
                    }
                }
            }
            // A picture's header has 256 bytes, and a picture that was not kept is its header.
            Stream::Picture => self.whole_pictures += u64::from(data.len() > 256),
            Stream::LeftIn => self.controllers[0].take(Side::Left, data),
            Stream::RightIn => self.controllers[1].take(Side::Right, data),
            Stream::LeftOut => self.sent(Side::Left, data, at_ns),
            Stream::RightOut => self.sent(Side::Right, data, at_ns),
            Stream::Shown => self.shown(data, *t_ns),
            Stream::FirmwareInfo
            | Stream::DistortionCalibration
            | Stream::Gaze
            | Stream::HeadsetOut => {}
        }
    }

    /// A pose report as sent, and what the app would answer at its arrival.
    fn eyes(&mut self, pose: &SlamRecord, data: &[u8], at_ns: i64) {
        let Ok(moved) = self.headset.feed_pose(data, at_ns) else {
            return;
        };
        self.floor_moves.extend(moved.map(|m| (at_ns as u64, m)));
        if let Some(head) = self.headset.pose_at(at_ns).filter(|_| self.worn) {
            let raw_m = HeadTracker::slam_head_pose(pose).position[1];
            self.eyes_m[0].push(raw_m);
            self.eyes_m[1].push(head.position[1]);
        }
    }

    /// How long before `at_ns` the headset's clock showed `vts_us`. Motion packets alone move it.
    fn age(&self, vts_us: u32, at_ns: i64) -> Option<i64> {
        let taken_ns = self
            .clock
            .vts_to_host(self.unwrap.clone().unwrap_ns(vts_us))?;
        Some(at_ns - taken_ns)
    }

    fn lights(&mut self, data: &[u8], at_ns: i64) {
        let Ok(report) = LightReport::parse(data) else {
            self.refused_lights += 1;
            return;
        };
        let age = self.age(report.time_us(), at_ns);
        if age.is_some_and(|ns| ns.abs() > 1_000_000_000) {
            self.old_lights += 1;
            return;
        }
        self.light_ages_ns.extend(age);
        let (counter, time_us) = (report.counter(), report.time_us());
        if let Some((last, last_us)) = self.counter.replace((counter, time_us)) {
            match counter.wrapping_sub(last) {
                1 => {
                    self.steps_us.0 += u64::from(time_us.wrapping_sub(last_us));
                    self.steps_us.1 += 1;
                }
                // A step back is a new count, not two thousand million missed exposures.
                on @ 2..0x8000_0000 => self.missed_exposures += u64::from(on - 1),
                _ => {}
            }
        }
        self.exposures += 1;
        let all = (0..CAMERAS).map(|c| report.count(c) as u64).sum::<u64>();
        match self.commanded_ns {
            None => self.before = (self.before.0 + all, self.before.1 + 1),
            Some(at) if at_ns >= at + LATE_NS => {
                self.since = (self.since.0 + all, self.since.1 + 1);
            }
            Some(_) => {}
        }
        for (camera, seen) in self.cameras.iter_mut().enumerate() {
            let lights = report.count(camera);
            seen.lights += lights as u64;
            seen.most = seen.most.max(lights);
            seen.enough += u64::from(lights >= ENOUGH);
        }
        #[cfg(feature = "hands")]
        self.learn(&report, at_ns);
    }

    /// As in the app, only while a controller is heard: without one each light is a lamp's.
    #[cfg(feature = "hands")]
    fn learn(&mut self, report: &LightReport, at_ns: i64) {
        let heard = STREAMS.iter().zip(&self.flows).any(|((stream, _), flow)| {
            matches!(stream, Stream::LeftIn | Stream::RightIn)
                && flow.packets > 0
                && at_ns.saturating_sub_unsigned(flow.last_ns) < crate::SILENT_NS
        });
        if let Some(learner) = self.learner.as_mut().filter(|_| heard) {
            let t_ns = self.unwrap.clone().unwrap_ns(report.time_us());
            learner.take(report, t_ns, at_ns);
        }
    }
}

impl Summary {
    /// Where the app showed both hands: the layout is at [`Stream::Shown`].
    fn shown(&mut self, data: &[u8], t_ns: u64) {
        if data.len() != 128 {
            return;
        }
        // `PUNKTFUNK_VR_STATE_LEFT` and `_LEFT_HAND`, then the right hand's.
        for (i, (there, posed)) in [(16, 2), (32, 4)].into_iter().enumerate() {
            let body = (data[8] & posed != 0).then(|| &data[16 + 56 * i..][..56]);
            let there = data[8] & there != 0;
            self.controllers[i].shown.take(there, body, t_ns);
        }
    }

    /// A report a controller took over Bluetooth, with the fields where `sense::led_report` puts
    /// them. Each report of the app repeats the newest light command under that command's number,
    /// and has a pulse of 0 before the first one. Only a new number is a new command.
    fn sent(&mut self, side: Side, data: &[u8], at_ns: i64) {
        if data.len() != OUTPUT_REPORT_LEN {
            return;
        }
        let controller = &mut self.controllers[side as usize];
        let made_us = u32::from_le_bytes([data[18], data[19], data[20], data[21]]);
        let taken_us = ((at_ns / 1000) as u32).wrapping_add(self.uptime_us);
        let age_us = taken_us.wrapping_sub(made_us) as i32;
        controller.taken_ages_ns.push(i64::from(age_us) * 1000);
        let c = &mut controller.commands;
        let number = (data[24] != 0).then_some(data[23]);
        if std::mem::replace(&mut c.number, number) == number || number.is_none() {
            return;
        }
        (self.commanded_ns, self.since) = (Some(at_ns), (0, 0));
        if let Some(last) = c.made_us.replace(made_us) {
            let gap = made_us.wrapping_sub(last);
            c.closest_us = Some(c.closest_us.map_or(gap, |least| least.min(gap)));
        }
        c.count += 1;
        c.off = data[22] == led_phase::ALL_OFF;
    }

    /// How much of the time each hand was where the cameras had it, as the app showed it.
    fn hands_shown(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (side, c) in ["left", "right"].iter().zip(&self.controllers) {
            let s = &c.shown;
            if s.answers == 0 {
                continue;
            }
            let share = |n: u64| n as f64 / s.answers as f64 * 100.0;
            let at = |ns: u64| ns as f64 * 1e-9;
            writeln!(
                f,
                "{side} hand shown {} times: {:.1} % tracked, {:.1} % held, {:.1} % turn only",
                s.answers,
                share(s.tracked),
                share(s.held),
                share(s.turn_only)
            )?;
            writeln!(
                f,
                "  longest hold {:.2} s from {:.2} s, largest step {:.1} cm at {:.2} s",
                at(s.longest_hold_ns.0),
                at(s.longest_hold_ns.1),
                s.largest_step.0 * 100.0,
                at(s.largest_step.1)
            )?;
        }
        Ok(())
    }

    /// How many light commands went out, and whether the light went off with the last one.
    fn light_commands(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (side, c) in ["left", "right"].iter().zip(&self.controllers) {
            let c = &c.commands;
            write!(f, "light commands to {side}: {}", c.count)?;
            if let Some(us) = c.closest_us {
                write!(f, ", at least {:.2} s apart", f64::from(us) * 1e-6)?;
            }
            let last = if c.off {
                ", the last one \"off\""
            } else {
                ", and no \"off\" at the end"
            };
            writeln!(f, "{}", if c.count > 0 { last } else { "" })?;
        }
        if self.commanded_ns.is_none() {
            return Ok(());
        }
        let mean = |(lights, exposures): (u64, u64)| lights as f64 / exposures.max(1) as f64;
        writeln!(
            f,
            "lights an exposure: {:.1} before the first command ({} exposures), {:.1} after the last ({})",
            mean(self.before),
            self.before.1,
            mean(self.since),
            self.since.1
        )?;
        let off = self
            .controllers
            .iter()
            .all(|c| c.commands.count == 0 || c.commands.off);
        if off && self.since.1 > 0 && mean(self.since) >= mean(self.before) + 3.0 {
            writeln!(
                f,
                "LIGHTS STAYED ON: hold PS on each controller until it is off, then switch it on again"
            )?;
        }
        Ok(())
    }
}

impl Controller {
    fn take(&mut self, side: Side, data: &[u8]) {
        if data.first() == Some(&CALIBRATION_REPORT_ID) {
            let other = self.half.replace(data.to_vec());
            self.calibrated |= other.is_some_and(|o| Calibration::parse(&o, data).is_some());
            return;
        }
        let Ok(report) = InputReport::parse(side, data) else {
            self.refused += 1;
            return;
        };
        if let Some(last) = self.sequence.replace(report.sequence) {
            let on = report.sequence.wrapping_sub(last);
            // Past a minute of reports it is a controller that started again.
            if (2..4000).contains(&on) {
                self.missed += u64::from(on - 1);
            }
        }
    }
}

/// The least, the median and the most.
fn spread(values: &[f32]) -> Option<(f32, f32, f32)> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable_by(f32::total_cmp);
    Some((*sorted.first()?, sorted[sorted.len() / 2], *sorted.last()?))
}

/// The median, and the age 95 of 100 stay under, in milliseconds.
fn ages(ages_ns: &[i64]) -> Option<(f64, f64)> {
    let mut sorted = ages_ns.to_vec();
    sorted.sort_unstable();
    let at = |part: usize| {
        sorted
            .get(sorted.len() * part / 100)
            .map(|&ns| ns as f64 / 1e6)
    };
    at(50).zip(at(95))
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{:.1} s", self.end_ns as f64 * 1e-9)?;
        writeln!(f)?;
        writeln!(
            f,
            "{:<17}{:>8}{:>10}{:>10}{:>12}  bytes",
            "stream", "packets", "a second", "from s", "longest gap"
        )?;
        for ((_, name), flow) in STREAMS.iter().zip(&self.flows) {
            if flow.packets == 0 {
                writeln!(f, "{name:<17}{:>8}", 0)?;
                continue;
            }
            let bytes = match (flow.smallest, flow.largest) {
                (a, b) if a == b => a.to_string(),
                (a, b) => format!("{a} to {b}"),
            };
            writeln!(
                f,
                "{name:<17}{:>8}{:>10.1}{:>10.2}{:>9.1} ms  {bytes}",
                flow.packets,
                flow.rate(),
                flow.first_ns as f64 * 1e-9,
                flow.gap_ns as f64 * 1e-6,
            )?;
        }
        writeln!(f)?;
        writeln!(f, "whole pictures kept: {}", self.whole_pictures)?;
        for (name, values) in [
            ("pose", &self.pose_ages_ns),
            ("lights", &self.light_ages_ns),
        ] {
            if let Some((median, most)) = ages(values) {
                writeln!(
                    f,
                    "{name}: {median:.1} ms old on arrival (median), {most:.1} ms (95 of 100)"
                )?;
            }
        }
        for (side, c) in ["left", "right"].iter().zip(&self.controllers) {
            if let Some((median, most)) = ages(&c.taken_ages_ns) {
                writeln!(
                    f,
                    "sent to {side}: taken {median:.1} ms after it was made (median), {most:.1} ms (95 of 100)"
                )?;
            }
        }
        for (name, values) in ["raw", "above the floor"].iter().zip(&self.eyes_m) {
            if let Some((least, median, most)) = spread(values) {
                writeln!(
                    f,
                    "eyes while worn, {name}: {least:.2} to {most:.2} m, {median:.2} m (median)"
                )?;
            }
        }
        for (at_ns, moved) in &self.floor_moves {
            writeln!(f, "floor {:>8.2} s  {moved}", *at_ns as f64 * 1e-9)?;
        }
        writeln!(f)?;
        writeln!(
            f,
            "exposures: {} read, {} missed, {} refused, one every {:.1} us",
            self.exposures,
            self.missed_exposures,
            self.refused_lights,
            self.steps_us.0 as f64 / self.steps_us.1.max(1) as f64
        )?;
        if self.old_lights > 0 {
            writeln!(
                f,
                "  {} from before the recording, left out",
                self.old_lights
            )?;
        }
        for (name, seen) in CAMERA_NAMES.iter().zip(&self.cameras) {
            let all = self.exposures.max(1) as f64;
            writeln!(
                f,
                "  {name:<13} {:>5.1} lights on average, {:>3} at most, {ENOUGH} or more in {:.0} %",
                seen.lights as f64 / all,
                seen.most,
                seen.enough as f64 / all * 100.0
            )?;
        }
        writeln!(f)?;
        self.light_commands(f)?;
        self.hands_shown(f)?;
        writeln!(f)?;
        match &self.calibration {
            None => writeln!(f, "camera calibration: not found")?,
            Some(c) => {
                writeln!(
                    f,
                    "camera calibration: {} cameras, {} links between them",
                    c.lenses.len(),
                    c.links.len()
                )?;
                for lens in &c.lenses {
                    writeln!(
                        f,
                        "  camera {}: {} x {}, focal {:.1} and {:.1}, centre {:.1} and {:.1}",
                        lens.id,
                        lens.width,
                        lens.height,
                        lens.matrix[0][0],
                        lens.matrix[1][1],
                        lens.matrix[0][2],
                        lens.matrix[1][2]
                    )?;
                }
            }
        }
        if !self.entries.is_empty() {
            let entries: Vec<String> = self
                .entries
                .iter()
                .map(|(kind, bytes)| format!("{kind:#04x} ({bytes})"))
                .collect();
            writeln!(f, "  entries, kind (bytes): {}", entries.join(", "))?;
        }
        #[cfg(feature = "hands")]
        match &self.learner {
            Some(learner) => writeln!(f, "{learner}")?,
            None => writeln!(f, "vr camera fit: none, no camera calibration")?,
        }
        for (side, c) in ["left", "right"].iter().zip(&self.controllers) {
            writeln!(
                f,
                "{side} controller: {} missed, {} refused, calibration {}",
                c.missed,
                c.refused,
                if c.calibrated { "read" } else { "not read" }
            )?;
        }
        writeln!(f)?;
        for (at_ns, note) in &self.notes {
            writeln!(f, "{:>8.2}  {note}", *at_ns as f64 * 1e-9)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nothing that a file may hold makes the summary panic.
    #[test]
    fn broken_records_are_counted_not_trusted() {
        let mut s = Summary::default();
        let all = STREAMS.map(|s| s.0).into_iter();
        for stream in all.chain([Stream::Note, Stream::FirmwareInfo]) {
            for data in [
                vec![],
                vec![0xFF],
                vec![5; 64],
                vec![0xFF; 128],
                vec![0; 36_944],
            ] {
                for t_ns in [u64::MAX, 0, 1 << 63] {
                    let data = data.clone();
                    s.take(&Record { stream, t_ns, data });
                }
            }
        }
        assert_eq!((s.exposures, s.refused_lights), (0, 15));
        assert!(s.to_string().contains("camera calibration: not found"));
    }

    /// Each motion packet steps the headset's clock as far as it can: about 36 minutes.
    #[test]
    fn a_headset_clock_that_counts_on_for_ever_does_not_overflow() {
        let mut s = Summary::default();
        let mut status = vec![0; 32 + 24];
        let mut vts = 0u32;
        for n in 0..4_400_000u64 {
            vts = vts.wrapping_add(i32::MAX as u32);
            status[32..36].copy_from_slice(&vts.to_le_bytes());
            let (stream, data) = (Stream::Status, status.clone());
            s.take(&Record {
                stream,
                t_ns: n,
                data,
            });
        }
        let mut light = vec![0; 36_944];
        light[..2].copy_from_slice(b"LD");
        for t_ns in [0, u64::MAX] {
            s.lights(&light, t_ns as i64);
            let data = light.clone();
            s.take(&Record {
                stream: Stream::Lights,
                t_ns,
                data,
            });
        }
        assert_eq!(s.exposures + s.old_lights, 4);
    }

    /// Twenty seconds of a made-up headset's lights, with and without a controller's reports.
    #[cfg(feature = "hands")]
    #[test]
    fn a_recordings_lights_are_learned_from_while_a_controller_is_heard() {
        use crate::hands::learner_thread_tests::{made, packets};
        let made = made(0);
        let line = |heard: bool| {
            let mut s = Summary {
                learner: Some(RecordingLearner::new(&made.factory)),
                ..Summary::default()
            };
            for (n, (_, data)) in (0..).zip(packets(&made, 200)) {
                let t_ns = n * 100_000_000;
                if heard {
                    let (stream, data) = (Stream::LeftIn, vec![]);
                    s.take(&Record { stream, t_ns, data });
                }
                let stream = Stream::Lights;
                s.take(&Record { stream, t_ns, data });
            }
            let text = s.to_string();
            let line = text.lines().find(|l| l.starts_with("vr camera fit: "));
            line.unwrap().to_string()
        };
        assert_eq!(line(false), "vr camera fit: none, starts=0 refused=\"\"");
        let line = line(true);
        assert!(line.contains(r#" learned="1111" refused="" "#), "{line}");
        let (_, first) = line.rsplit_once("first_rig_s=").unwrap();
        assert!((1.0..20.0).contains(&first.parse().unwrap()), "{line}");
    }

    /// What the app says of both hands: `present`, then for each the tracking state and x in metres.
    fn answer(present: u8, hands: [(u8, f32); 2]) -> Vec<u8> {
        let mut data = vec![0; 128];
        data[8] = present;
        for (i, (tracking, x)) in hands.into_iter().enumerate() {
            data[16 + 56 * i..][..4].copy_from_slice(&x.to_le_bytes());
            data[16 + 56 * i + 52] = tracking;
        }
        data
    }

    /// The left hand is found, lost for 300 ms, found again 10 cm on, lost once more, and starts
    /// over once its controller was away. The right one is never found.
    #[test]
    fn a_hand_is_held_only_once_the_cameras_had_it() {
        const BOTH: u8 = 2 | 4 | 16 | 32;
        let mut s = Summary::default();
        let answers = [
            (BOTH, (2, 5.0)),
            (BOTH, (1, 0.50)),
            (BOTH, (1, 0.52)),
            (BOTH, (2, 0.52)),
            (BOTH, (2, 0.52)),
            // The head has no pose for a moment: the hand is where it was.
            (16 | 32, (2, 9.0)),
            (BOTH, (2, 0.52)),
            (BOTH, (2, 0.52)),
            (BOTH, (2, 0.52)),
            (BOTH, (2, 0.52)),
            (BOTH, (1, 0.62)),
            (BOTH, (2, 0.62)),
            (4 | 32, (1, 9.0)),
            (BOTH, (2, 3.0)),
            (BOTH, (0, 0.0)),
        ];
        for (n, (present, left)) in (0..).zip(answers) {
            s.shown(&answer(present, [left, (2, n as f32)]), n * 100_000_000);
        }
        s.shown(&[1; 127], 0);
        let text = s.to_string();
        let lines: Vec<_> = (text.lines())
            .skip_while(|l| !l.starts_with("left hand shown"))
            .take(4)
            .collect();
        assert_eq!(
            lines,
            [
                "left hand shown 13 times: 23.1 % tracked, 53.8 % held, 15.4 % turn only",
                "  longest hold 0.30 s from 0.60 s, largest step 10.0 cm at 1.00 s",
                "right hand shown 14 times: 0.0 % tracked, 0.0 % held, 100.0 % turn only",
                "  longest hold 0.00 s from 0.00 s, largest step 0.0 cm at 0.00 s",
            ]
        );
    }

    /// The app's reports repeat the newest light command, and carry the Mac's own time.
    #[test]
    fn a_vibration_is_no_light_command() {
        let mut s = Summary::default();
        let note = |text: &str| Record {
            stream: Stream::Note,
            t_ns: 0,
            data: text.into(),
        };
        s.take(&note("uptime_ns=5000000000000"));
        s.take(&note("uptime_ns=soon"));
        let blink = |sequence, period_id| crate::sense::LedBlink {
            phase: led_phase::PRESCAN,
            sequence,
            period_id,
            cycle_position: 0,
            cycle_length: 50_050_000,
        };
        // No command yet, two in turn with their repeats, a new connection, and the first again.
        let numbers = [(0, 0), (1, 32), (1, 32), (2, 32), (2, 32), (0, 0), (1, 32)];
        for (n, (number, pulse)) in (0..).zip(numbers) {
            let at_ms = n * 500;
            let made_us = 5_000_000_000_000u64 / 1000 + at_ms * 1000;
            let data = crate::sense::led_report(0, 0, blink(number, pulse), made_us as u32);
            s.take(&Record {
                stream: Stream::RightOut,
                t_ns: (at_ms + 3) * 1_000_000,
                data: data.to_vec(),
            });
        }
        let text = s.to_string();
        for line in [
            "light commands to right: 3, at least 1.00 s apart, and no \"off\" at the end",
            "sent to right: taken 3.0 ms after it was made (median), 3.0 ms (95 of 100)",
        ] {
            assert!(text.contains(line), "{text}");
        }
    }

    #[test]
    fn exposures_and_reports_that_never_came_are_counted() {
        let mut s = Summary::default();
        let mut light = vec![0; 36_944];
        light[..2].copy_from_slice(b"LD");
        for (counter, missed) in [(10u32, 0), (11, 0), (14, 2), (3, 2), (3, 2), (4, 2)] {
            light[20..24].copy_from_slice(&counter.to_le_bytes());
            s.lights(&light, 0);
            assert_eq!(s.missed_exposures, missed, "{counter}");
        }
        let mut report = vec![0; 64];
        report[0] = 1;
        for (sequence, missed) in [(1u32, 0), (2, 0), (5, 2), (90_000, 2), (1, 2)] {
            report[12..16].copy_from_slice(&sequence.to_le_bytes());
            s.controllers[0].take(Side::Left, &report);
            assert_eq!(s.controllers[0].missed, missed, "{sequence}");
        }
    }
}
