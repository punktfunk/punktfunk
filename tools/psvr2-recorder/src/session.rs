//! One recording: every packet into the file, the controllers' light in step, and everything
//! given back at the end, however it ends.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use pf_psvr2::light_timing::Timing;
use pf_psvr2::psvr2::protocol::{encode_control, report, StatusReport};
use pf_psvr2::recording::{Stream, Writer};
use pf_psvr2::sense::{buttons, led_report, InputReport, LedBlink, REPORT_ID_USB};
use pf_psvr2::{LightReport, Side, CAMERAS};

use crate::script::{self, Moment, Player, Step, Wait};

/// What the headset, the controllers and the Mac tell the recorder.
pub enum Event {
    /// A packet, and when it arrived on the clock of [`Rig::now`].
    Packet(Stream, u64, Vec<u8>),
    Log(String),
    Gone(Side),
    /// The headset's session ended; the text says why. It may still be on USB.
    Ended(String),
}

/// The headset, the controllers and the Mac's voice.
pub trait Rig {
    /// Nanoseconds.
    fn now(&self) -> u64;
    fn next(&mut self, wait: Duration) -> Option<Event>;
    /// Sends the control packet of report `0x0B`, which sets what the cameras do.
    fn camera_mode(&mut self, packet: &[u8]) -> Result<()>;
    /// After [`Event::Ended`]: opens the headset's motion interface alone, so that `camera_mode`
    /// reaches it again. `Ok(false)` when the headset is not on USB any more.
    fn reopen(&mut self) -> Result<bool>;
    /// Whether pictures come whole, or as their header alone.
    fn keep_pictures(&mut self, keep: bool);
    /// Returns at once. The report comes back as a packet when the controller took it.
    fn send(&mut self, side: Side, report: &[u8]);
    fn say(&mut self, text: &str);
    fn speaking(&mut self) -> bool;
    /// A line the person at the Mac must read.
    fn warn(&mut self, text: &str);
    /// Gives the interfaces and the controllers back, after the reports already sent.
    fn release(&mut self);
}

pub enum Plan {
    /// The spoken sitting.
    Sitting(Vec<Step>),
    /// Thirty seconds without a word: five as the headset is, the rest with the cameras on.
    Probe,
}

const S: u64 = 1_000_000_000;
const PROBE_NS: u64 = 30 * S;
const PROBE_CAMERAS_FROM_NS: u64 = 5 * S;
/// Pictures are 62 MB a second: enough of them to compare with the headset's own lights.
const PICTURES_NS: u64 = 20 * S;
const PROBE_PICTURES_NS: u64 = 2 * S;
/// The cameras stay on this long after the lights' last command: a light that stays shows.
const LISTEN_NS: u64 = S;
const CAMERAS_MAY_BE_ON: &str =
    "The headset's cameras may still be on. Switch the headset off with its power button.";

struct Session<'a, W: Write> {
    rig: &'a mut dyn Rig,
    out: Writer<W>,
    began: u64,
    timing: Timing,
    cameras_on: bool,
    /// The headset's session ended: nothing reaches the headset before it is opened again.
    ended: bool,
    given_back: bool,
    hands: [Hand; 2],
    /// The newest arrival of any packet heard. A controller is silent against it, so packets that
    /// wait in the queue don't count as silence.
    newest_ns: u64,
    ps: bool,
    /// What the headset's wearing sensor said last.
    worn: Option<bool>,
    pictures_until: Option<u64>,
}

#[derive(Default)]
struct Hand {
    on: bool,
    /// When its newest report arrived.
    heard_ns: u64,
    /// Output reports made; the controller counts them.
    made: u8,
}

/// A controller without a report for this long is off until its next one, as the core and the VR
/// driver count it. That is 30 reports; the longest gap in a recording so far is 180 ms.
const SILENT_NS: u64 = pf_psvr2::SILENT_NS as u64;

/// Records until the plan is over or `stop` is set. The recording is whole up to an error.
pub fn record<W: Write>(
    rig: &mut dyn Rig,
    out: Writer<W>,
    plan: Plan,
    camera_mode: u32,
    light_delays_ms: [Option<f64>; 2],
    stop: &AtomicBool,
) -> Result<()> {
    let timing = Timing::new(light_delays_ms).context("light delay out of range")?;
    let began = rig.now();
    let mut s = Session {
        rig,
        out,
        began,
        timing,
        cameras_on: false,
        ended: false,
        given_back: false,
        hands: Default::default(),
        newest_ns: 0,
        ps: false,
        worn: None,
        pictures_until: None,
    };
    s.note(&format!(
        "recorder version={} mode={} camera_mode={camera_mode} light_delay_ms={} clock=CLOCK_UPTIME_RAW",
        env!("CARGO_PKG_VERSION"),
        if matches!(plan, Plan::Probe) { "probe" } else { "sitting" },
        light_delays_ms
            .map(|ms| ms.map_or("unknown".into(), |ms| ms.to_string()))
            .join(","),
    ))?;
    s.run(plan, camera_mode, stop)?;
    s.give_back();
    s.out.flush().context("write the recording")
}

impl<W: Write> Session<'_, W> {
    fn run(&mut self, plan: Plan, camera_mode: u32, stop: &AtomicBool) -> Result<()> {
        self.rig.keep_pictures(false);
        let mut player = match plan {
            Plan::Sitting(steps) => Some(Player::new(steps)),
            Plan::Probe => None,
        };
        let cameras_from = match player {
            Some(_) => 0,
            None => PROBE_CAMERAS_FROM_NS,
        };
        let mut step: Option<Step> = None;
        loop {
            if stop.load(Ordering::Relaxed) {
                return self.note("stopped by hand");
            }
            if let Some(event) = self.rig.next(Duration::from_millis(10)) {
                self.hear(event)?;
            }
            for side in [Side::Left, Side::Right] {
                let hand = &self.hands[side as usize];
                if hand.on && self.newest_ns.saturating_sub(hand.heard_ns) >= SILENT_NS {
                    self.off(side)?;
                }
            }
            let now = self.rig.now();
            let past = now.saturating_sub(self.began);
            if !self.cameras_on && past >= cameras_from {
                self.set_cameras(camera_mode)??;
                self.note(&format!("camera mode {camera_mode}"))?;
                if player.is_none() {
                    self.keep_pictures(PROBE_PICTURES_NS)?;
                }
            }
            if self.pictures_until.is_some_and(|until| now >= until) {
                self.pictures_until = None;
                self.rig.keep_pictures(false);
                self.note("pictures end")?;
            }
            for (side, blink) in self.timing.due(now as i64) {
                self.light(side, blink);
            }
            for line in self.timing.news() {
                self.note(&line)?;
            }
            let Some(player) = &mut player else {
                if past >= PROBE_NS {
                    return Ok(());
                }
                continue;
            };
            let speaking = self.rig.speaking();
            let (hands, ps) = (&self.hands, self.ps);
            let lit = [Side::Left, Side::Right]
                .iter()
                .all(|&s| self.timing.found(s));
            let came = |wait| match wait {
                Wait::Spoken => true,
                Wait::Off => hands.iter().all(|h| !h.on),
                Wait::On(side) => hands[side as usize].on,
                Wait::Ps => ps,
                Wait::Lit => lit,
            };
            match player.at(now, speaking, came) {
                None => {}
                Some(Moment::Over) => return Ok(()),
                Some(Moment::Begins(next)) => {
                    self.ps = false;
                    self.mark("begins", &next, &format!(" say={:?}", next.say))?;
                    if next.part == script::PICTURES_FROM_PART {
                        self.keep_pictures(PICTURES_NS)?;
                    }
                    self.rig.say(next.say);
                    step = Some(next);
                }
                Some(Moment::Ready { came }) => {
                    if let Some(step) = &step {
                        self.mark("ready", step, if came { "" } else { " gave up waiting" })?;
                    }
                }
            }
        }
    }

    fn mark(&mut self, what: &str, step: &Step, more: &str) -> Result<()> {
        let (part, number, up) = (step.part, step.number, step.up.name());
        self.note(&format!("step={part}.{number:02} {what} up={up}{more}"))
    }

    fn keep_pictures(&mut self, for_ns: u64) -> Result<()> {
        self.rig.keep_pictures(true);
        self.pictures_until = Some(self.rig.now() + for_ns);
        self.note("pictures begin")
    }

    fn hear(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Packet(stream, at_ns, data) => {
                self.newest_ns = self.newest_ns.max(at_ns);
                self.understand(stream, at_ns, &data)?;
                self.write(stream, at_ns, &data)
            }
            Event::Log(line) => self.note(&line),
            Event::Gone(side) => {
                // The next connection counts its reports afresh.
                self.hands[side as usize].made = 0;
                self.off(side)
            }
            Event::Ended(why) => {
                self.ended = true;
                self.note(&why)?;
                bail!("{why}")
            }
        }
    }

    /// Takes from a packet what the light timing and the script need; the file gets it whole.
    fn understand(&mut self, stream: Stream, at_ns: u64, data: &[u8]) -> Result<()> {
        let at = at_ns as i64;
        match stream {
            Stream::Status => {
                let Ok(status) = StatusReport::parse(data) else {
                    return Ok(());
                };
                if let Some(sample) = status.imu.last() {
                    self.timing.motion(sample.vts_us, at);
                }
                if self.worn.replace(status.worn) != Some(status.worn) {
                    let is = if status.worn { "on" } else { "off" };
                    return self.note(&format!("headset {is} the head"));
                }
            }
            Stream::Lights => {
                if let Ok(report) = LightReport::parse(data) {
                    let lights = (0..CAMERAS).map(|c| report.count(c)).sum();
                    self.timing.exposure(lights, report.time_us(), at);
                }
            }
            Stream::LeftIn => return self.input(Side::Left, at, data),
            Stream::RightIn => return self.input(Side::Right, at, data),
            Stream::LeftOut | Stream::RightOut => {
                let side = match stream {
                    Stream::LeftOut => Side::Left,
                    _ => Side::Right,
                };
                // The number of the light command, where `led_report` puts it.
                if let Some(&number) = data.get(23) {
                    self.timing.taken(side, number, at);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn input(&mut self, side: Side, at: i64, data: &[u8]) -> Result<()> {
        let Ok(report) = InputReport::parse(side, data) else {
            return Ok(());
        };
        self.ps |= report.buttons & buttons::PS != 0;
        let hand = &mut self.hands[side as usize];
        hand.heard_ns = at as u64;
        let first = !std::mem::replace(&mut hand.on, true);
        let cable = data.first() == Some(&REPORT_ID_USB);
        if !cable {
            self.timing.heard(side, report.device_ticks, at);
        }
        match (first, cable) {
            (false, _) => Ok(()),
            (true, false) => self.note(&format!("{side:?} controller on")),
            (true, true) => self.note(&format!(
                "{side:?} controller on a cable: its light stays off, unplug it"
            )),
        }
    }

    /// The controller went, or fell silent. Its next report makes it on again.
    fn off(&mut self, side: Side) -> Result<()> {
        self.timing.gone(side);
        if !std::mem::take(&mut self.hands[side as usize].on) {
            return Ok(());
        }
        self.note(&format!("{side:?} controller off"))
    }

    fn light(&mut self, side: Side, blink: LedBlink) {
        let host_us = (self.rig.now().saturating_sub(self.began) / 1000) as u32;
        let hand = &mut self.hands[side as usize];
        hand.made = hand.made.wrapping_add(1);
        let report = led_report(hand.made & 0x0F, hand.made, blink, host_us);
        self.rig.send(side, &report);
    }

    /// Outside: whether the headset took the order. Inside: whether the file did.
    fn set_cameras(&mut self, mode: u32) -> Result<Result<()>> {
        let payload = [1, mode].map(u32::to_le_bytes).concat();
        let packet = encode_control(report::SET_CAMERA_MODE, 1, &payload)?;
        // A request that failed may still have reached the headset.
        self.cameras_on = true;
        self.rig.camera_mode(&packet)?;
        let now = self.rig.now();
        Ok(self.write(Stream::HeadsetOut, now, &packet))
    }

    fn note(&mut self, text: &str) -> Result<()> {
        println!("{text}");
        self.write(Stream::Note, self.rig.now(), text.as_bytes())
    }

    fn write(&mut self, stream: Stream, at_ns: u64, data: &[u8]) -> Result<()> {
        self.out
            .write(stream, at_ns.saturating_sub(self.began), data)
            .context("write the recording")
    }

    /// Both controllers dark, the cameras off, everything released. Nobody else held the headset
    /// when the recorder started, so off is how the cameras and the lights were.
    fn give_back(&mut self) {
        if std::mem::replace(&mut self.given_back, true) {
            return;
        }
        self.rig.keep_pictures(false);
        self.timing.finish();
        for line in self.timing.news() {
            self.keep(Event::Log(line));
        }
        let mut end = self
            .timing
            .finished(self.rig.now() as i64)
            .then(|| self.rig.now());
        while end.is_none_or(|at| self.rig.now() < at) {
            for (side, blink) in self.timing.due(self.rig.now() as i64) {
                self.light(side, blink);
            }
            if end.is_none() && self.timing.finished(self.rig.now() as i64) {
                end = Some(self.rig.now() + LISTEN_NS);
            }
            if let Some(event) = self.rig.next(Duration::from_millis(10)) {
                self.keep(event);
            }
            if self.ended && self.timing.finished(self.rig.now() as i64) {
                break;
            }
        }
        let cameras_off = self.cameras_stopped();
        self.rig.release();
        while let Some(event) = self.rig.next(Duration::ZERO) {
            self.keep(event);
        }
        if !cameras_off {
            self.warn(CAMERAS_MAY_BE_ON);
        }
        for (side, hand) in [(Side::Left, "left"), (Side::Right, "right")] {
            if self.timing.lit(side) {
                self.warn(&format!(
                    "The {hand} controller may still be lit. Hold its PS button until it switches off."
                ));
            }
        }
    }

    /// Whether the cameras took the order to stop, or went with the headset. An open session asks
    /// three times; after a session that ended, the headset is opened again and asked once.
    fn cameras_stopped(&mut self) -> bool {
        if !self.cameras_on {
            return true;
        }
        if !self.ended {
            return (0..3).any(|_| self.set_cameras(0).is_ok());
        }
        match self.rig.reopen() {
            // Off USB nothing reaches the headset.
            Ok(false) => true,
            Ok(true) => self.set_cameras(0).is_ok(),
            Err(e) => {
                self.keep(Event::Log(format!("open the headset again: {e}")));
                false
            }
        }
    }

    /// Prints `text` for the person at the Mac, and keeps it in the file.
    fn warn(&mut self, text: &str) {
        self.keep(Event::Log(text.into()));
        self.rig.warn(text);
    }

    /// Writes an event at the end, when an error can change nothing any more. The light timing
    /// still hears the controllers: which one is connected, and which "off" was taken.
    fn keep(&mut self, event: Event) {
        let _ = match event {
            Event::Packet(stream, at_ns, data) => {
                if matches!(
                    stream,
                    Stream::LeftIn | Stream::RightIn | Stream::LeftOut | Stream::RightOut
                ) {
                    let _ = self.understand(stream, at_ns, &data);
                }
                self.write(stream, at_ns, &data)
            }
            Event::Log(text) => self.write(Stream::Note, self.rig.now(), text.as_bytes()),
            Event::Gone(side) => {
                self.timing.gone(side);
                Ok(())
            }
            Event::Ended(text) => {
                self.ended = true;
                self.write(Stream::Note, self.rig.now(), text.as_bytes())
            }
        };
    }
}

impl<W: Write> Drop for Session<'_, W> {
    fn drop(&mut self) {
        self.give_back();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::sitting;
    use pf_psvr2::recording::Reader;
    use pf_psvr2::sense::{crc32, led_phase};
    use std::collections::VecDeque;
    use std::io;
    use std::ops::Range;

    /// A headset on a clock that only `next` moves, 10 ms a call. Controllers are on and off as
    /// the sitting asks.
    #[derive(Default)]
    struct Fake {
        now: u64,
        events: VecDeque<Event>,
        keeps: bool,
        did: Vec<String>,
        cameras: u32,
        lit: [bool; 2],
        on: [bool; 2],
        ticks: u64,
        exposures: u64,
        said: Vec<String>,
        /// What happens at a moment, in ms.
        then: Option<(u64, fn() -> Event)>,
        stop_at_ms: u64,
        stop: std::sync::Arc<AtomicBool>,
        refuse_cameras: u32,
        /// After an end: whether the headset is still on USB, and whether it opens again.
        there: bool,
        reopen_fails: bool,
        /// Per controller: from when on it takes no report, in ms, and how many "off" it was sent.
        deaf_from_ms: [Option<u64>; 2],
        offs: [u32; 2],
        /// A controller switched off falls silent, and macOS says nothing.
        untold: bool,
        /// Per controller: when it sends no report, in ms.
        hushed_ms: [Option<Range<u64>>; 2],
    }

    impl Rig for Fake {
        fn now(&self) -> u64 {
            self.now
        }
        fn next(&mut self, wait: Duration) -> Option<Event> {
            if let Some(event) = self.events.pop_front() {
                return Some(event);
            }
            self.now += wait.as_nanos() as u64;
            self.ticks += 1;
            if !wait.is_zero() {
                self.events.push_back(motion(self.now, false));
            }
            if self.stop_at_ms > 0 && self.now >= self.stop_at_ms * 1_000_000 {
                self.stop.store(true, Ordering::Relaxed);
            }
            if let Some((ms, event)) = self.then
                && self.now >= ms * 1_000_000
            {
                self.then = None;
                return Some(event());
            }
            if wait.is_zero() {
                return None;
            }
            // The measured time between two exposures, and nine lights for each controller that
            // flashes.
            let exposed_ns = self.exposures * 16_683_351;
            if self.now >= exposed_ns {
                self.exposures = self.now / 16_683_351 + 1;
                let mut lights = vec![0; 36_944];
                lights[..2].copy_from_slice(b"LD");
                lights[8..12].copy_from_slice(&((exposed_ns / 1000) as u32).to_le_bytes());
                lights[64] = self.lit.iter().filter(|l| **l).count() as u8 * 9;
                return Some(Event::Packet(Stream::Lights, self.now, lights));
            }
            let side = [Side::Left, Side::Right][self.ticks as usize % 2];
            let stream = [Stream::LeftIn, Stream::RightIn][side as usize];
            let hushed = self.hushed_ms[side as usize].as_ref();
            if self.on[side as usize]
                && !hushed.is_some_and(|r| r.contains(&(self.now / 1_000_000)))
            {
                let data = input((self.now / 1000 * 3) as u32, self.said.len());
                return Some(Event::Packet(stream, self.now, data));
            }
            None
        }
        fn camera_mode(&mut self, packet: &[u8]) -> Result<()> {
            if self.refuse_cameras > 0 {
                self.refuse_cameras -= 1;
                bail!("refused");
            }
            assert_eq!(packet[..12], [0x0B, 0, 1, 0, 8, 0, 0, 0, 1, 0, 0, 0]);
            self.cameras = u32::from(packet[12]);
            self.did.push(format!("cameras {}", packet[12]));
            Ok(())
        }
        fn reopen(&mut self) -> Result<bool> {
            if !self.there {
                return Ok(false);
            }
            if self.reopen_fails {
                bail!("no answer");
            }
            self.did.push("reopened".into());
            Ok(true)
        }
        fn keep_pictures(&mut self, keep: bool) {
            if self.keeps != keep {
                self.did.push(format!("pictures {keep} {}", self.now / S));
            }
            self.keeps = keep;
        }
        fn send(&mut self, side: Side, report: &[u8]) {
            self.offs[side as usize] += u32::from(report[22] == led_phase::ALL_OFF);
            let now = self.now;
            let deaf = self.deaf_from_ms[side as usize].is_some_and(|ms| now >= ms * 1_000_000);
            if deaf || !self.on[side as usize] {
                return;
            }
            self.lit[side as usize] = report[22] == led_phase::PRESCAN;
            let stream = [Stream::LeftOut, Stream::RightOut][side as usize];
            self.events
                .push_back(Event::Log("a line in between".into()));
            self.events
                .push_back(Event::Packet(stream, self.now, report.to_vec()));
        }
        fn say(&mut self, text: &str) {
            self.said.push(text.into());
            for (n, side) in [Side::Left, Side::Right].into_iter().enumerate() {
                let name = ["left", "right"][n];
                if text.contains("Switch both") && self.on[n] {
                    (self.on[n], self.lit[n]) = (false, false);
                    if !self.untold {
                        self.events.push_back(Event::Gone(side));
                    }
                }
                self.on[n] |= text.contains(&format!("PS on the {name}"));
            }
        }
        fn speaking(&mut self) -> bool {
            false
        }
        fn warn(&mut self, text: &str) {
            self.did.push(format!("warn {text}"));
        }
        fn release(&mut self) {
            self.did.push("released".into());
        }
    }

    /// A motion packet with one sample.
    fn motion(now: u64, worn: bool) -> Event {
        let mut b = vec![0; 32 + 24];
        b[1] = u8::from(worn);
        b[32..36].copy_from_slice(&((now / 1000) as u32).to_le_bytes());
        Event::Packet(Stream::Status, now, b)
    }

    /// A Bluetooth report, PS held during the step that asks for it.
    fn input(ticks: u32, said: usize) -> Vec<u8> {
        let mut b = vec![0u8; 78];
        b[0] = 0x31;
        let asked = said.checked_sub(1).and_then(|n| sitting().get(n).cloned());
        if asked.is_some_and(|step| step.wait == Wait::Ps) {
            b[10] = 0x10;
        }
        b[49..53].copy_from_slice(&ticks.to_le_bytes());
        let crc = crc32(&[0xA1], &b[..74]);
        b[74..].copy_from_slice(&crc.to_le_bytes());
        b
    }

    fn file() -> Writer<Vec<u8>> {
        Writer::new(Vec::new(), 0).unwrap()
    }

    fn go(rig: &mut Fake, plan: Plan) -> Result<()> {
        let stop = rig.stop.clone();
        record(rig, file(), plan, 4, [None; 2], &stop)
    }

    fn all_given_back(rig: &Fake) {
        assert_eq!((rig.cameras, rig.lit), (0, [false; 2]), "{:?}", rig.did);
        let released = rig.did.iter().filter(|d| *d == "released").count();
        assert_eq!(
            (released, rig.did.last().unwrap().as_str()),
            (1, "released")
        );
    }

    #[test]
    fn the_whole_sitting_runs_and_gives_everything_back() {
        let mut rig = Fake::default();
        go(&mut rig, Plan::Sitting(sitting())).unwrap();
        assert_eq!(rig.said.len(), sitting().len());
        // No step ran into its patience.
        assert!((272 * S..307 * S).contains(&rig.now), "{}", rig.now / S);
        let kept = rig.did.iter().filter(|d| d.starts_with("pictures"));
        assert_eq!(kept.count(), 2, "{:?}", rig.did);
        all_given_back(&rig);
    }

    /// macOS does not always say that a controller went: silence says it, and its next report
    /// brings it back. The steps and the lights follow.
    #[test]
    fn a_silent_controller_is_off_until_it_reports_again() {
        let mut rig = Fake {
            on: [true; 2],
            untold: true,
            ..Default::default()
        };
        let mut bytes = Vec::new();
        let stop = rig.stop.clone();
        let out = Writer::new(&mut bytes, 0).unwrap();
        record(&mut rig, out, Plan::Sitting(sitting()), 4, [None; 2], &stop).unwrap();
        let records: Vec<_> = Reader::new(&bytes[..])
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let notes: Vec<(u64, String)> = records
            .iter()
            .filter(|r| r.stream == Stream::Note)
            .map(|r| (r.t_ns, String::from_utf8(r.data.clone()).unwrap()))
            .collect();
        let at = |text: &str| -> Vec<u64> {
            let starts = notes.iter().filter(|(_, n)| n.starts_with(text));
            starts.map(|(t, _)| *t).collect()
        };
        let of = |s: Stream| -> Vec<u64> {
            let all = records.iter().filter(|r| r.stream == s);
            all.map(|r| r.t_ns).collect()
        };
        let off = at("Left controller off");
        assert_eq!(off.len(), 2, "{notes:?}");
        let last = of(Stream::LeftIn).into_iter().filter(|t| *t < off[0]).max();
        let late = off[0] - last.unwrap();
        assert!(
            (SILENT_NS..SILENT_NS + 20_000_000).contains(&late),
            "{late}"
        );
        assert_eq!(at("step=7.01 ready up=none").len(), 1);
        // No step ran into its patience, and each return found its light again.
        let failed = |n: &str| n.contains("gave up") || n.contains("not seen");
        assert!(!notes.iter().any(|(_, n)| failed(n)), "{notes:?}");
        let on = at("Left controller on");
        assert_eq!(on.len(), 3, "{notes:?}");
        // No light goes to a controller that is off, and they go again once it is back.
        let lights = of(Stream::LeftOut);
        for (off, on) in off.iter().zip(&on[1..]) {
            assert!(!lights.iter().any(|t| (off..on).contains(&t)), "{lights:?}");
            assert!(lights.iter().any(|t| t > on), "{lights:?}");
        }
    }

    /// The notes of a probe, and the arrivals of the left controller's reports.
    fn probe_notes(rig: &mut Fake) -> (Vec<String>, Vec<u64>) {
        let mut bytes = Vec::new();
        let stop = rig.stop.clone();
        let out = Writer::new(&mut bytes, 0).unwrap();
        record(rig, out, Plan::Probe, 4, [None; 2], &stop).unwrap();
        let records: Vec<_> = Reader::new(&bytes[..])
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let of = |s: Stream| records.iter().filter(move |r| r.stream == s);
        let notes = of(Stream::Note).map(|r| String::from_utf8(r.data.clone()).unwrap());
        (
            notes.collect(),
            of(Stream::LeftIn).map(|r| r.t_ns).collect(),
        )
    }

    #[test]
    fn a_gap_just_under_the_silence_keeps_a_controller_on() {
        let mut rig = Fake {
            on: [true; 2],
            stop_at_ms: 9_000,
            hushed_ms: [Some(5_000..5_400), None],
            ..Default::default()
        };
        let (notes, left) = probe_notes(&mut rig);
        let gap = left.windows(2).map(|w| w[1] - w[0]).max().unwrap();
        assert!((SILENT_NS - 50_000_000..SILENT_NS).contains(&gap), "{gap}");
        assert!(
            !notes.iter().any(|n| n.contains("controller off")),
            "{notes:?}"
        );
    }

    /// macOS's word that a controller went, after its silence said so, adds nothing.
    #[test]
    fn a_gone_after_the_silence_writes_one_note() {
        let mut rig = Fake {
            on: [true; 2],
            stop_at_ms: 9_000,
            hushed_ms: [Some(5_000..9_000), None],
            then: Some((7_000, || Event::Gone(Side::Left))),
            ..Default::default()
        };
        let (notes, _) = probe_notes(&mut rig);
        let off: Vec<_> = notes
            .iter()
            .filter(|n| n.contains("controller off"))
            .collect();
        assert_eq!(off, ["Left controller off"]);
    }

    #[test]
    fn a_probe_turns_the_cameras_on_after_five_seconds() {
        let mut rig = Fake {
            on: [true; 2],
            ..Default::default()
        };
        go(&mut rig, Plan::Probe).unwrap();
        let cameras = [
            "cameras 4",
            "pictures true 5",
            "pictures false 7",
            "cameras 0",
        ];
        assert_eq!(rig.did[..4], cameras);
        // The last light command, then a second of listening.
        assert!((31 * S..33 * S).contains(&rig.now), "{}", rig.now);
        all_given_back(&rig);
    }

    #[test]
    fn ctrl_c_gives_everything_back() {
        for at in [0, 4_000, 5_010, 6_500, 12_345] {
            let mut rig = Fake {
                on: [true; 2],
                stop_at_ms: at.max(1),
                ..Default::default()
            };
            go(&mut rig, Plan::Probe).unwrap();
            assert!(rig.now <= (at + 2_100) * 1_000_000);
            all_given_back(&rig);
        }
    }

    #[test]
    fn an_unplugged_headset_ends_it_with_the_reason_and_dark_controllers() {
        let gone = || Event::Ended("read psvr2 headset: unplugged".into());
        let mut rig = Fake {
            on: [true; 2],
            then: Some((9_000, gone)),
            ..Default::default()
        };
        let why = go(&mut rig, Plan::Probe).unwrap_err().to_string();
        assert_eq!(why, "read psvr2 headset: unplugged");
        // The headset is gone: nothing more is sent to it, and its cameras went with it.
        assert_eq!((rig.cameras, rig.lit), (4, [false; 2]));
        assert_eq!(rig.did.last().unwrap(), "released");
    }

    /// A read error ends the session with the headset still on USB, its cameras on.
    #[test]
    fn an_end_that_is_not_an_unplug_stops_the_cameras_or_says_so() {
        let error = || Event::Ended("read psvr2 motion stream: not responding".into());
        let mut rig = Fake {
            on: [true; 2],
            then: Some((9_000, error)),
            there: true,
            ..Default::default()
        };
        assert!(go(&mut rig, Plan::Probe).is_err());
        assert!(rig
            .did
            .ends_with(&["reopened", "cameras 0", "released"].map(String::from)));
        all_given_back(&rig);

        rig = Fake {
            on: [true; 2],
            then: Some((9_000, error)),
            there: true,
            reopen_fails: true,
            ..Default::default()
        };
        assert!(go(&mut rig, Plan::Probe).is_err());
        assert_eq!(rig.cameras, 4);
        let warning = format!("warn {CAMERAS_MAY_BE_ON}");
        assert_eq!(rig.did[rig.did.len() - 2..], ["released".into(), warning]);
    }

    #[test]
    fn a_controller_that_takes_no_off_is_named_at_the_end() {
        let mut rig = Fake {
            on: [true; 2],
            stop_at_ms: 9_000,
            deaf_from_ms: [Some(8_500), None],
            ..Default::default()
        };
        go(&mut rig, Plan::Probe).unwrap();
        assert_eq!(rig.offs, [3, 1]);
        assert_eq!((rig.cameras, rig.lit), (0, [true, false]));
        let warnings: Vec<_> = rig.did.iter().filter(|d| d.starts_with("warn")).collect();
        let line =
            "warn The left controller may still be lit. Hold its PS button until it switches off.";
        assert_eq!(warnings, [line]);
    }

    #[test]
    fn a_full_disk_and_a_panic_give_everything_back_too() {
        struct Full(usize);
        impl Write for Full {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                self.0 = self
                    .0
                    .checked_sub(b.len())
                    .ok_or(io::ErrorKind::StorageFull)?;
                Ok(b.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut rig = Fake {
            on: [true; 2],
            ..Default::default()
        };
        let out = Writer::new(Full(20_000_000), 0).unwrap();
        let stop = AtomicBool::new(false);
        assert!(record(&mut rig, out, Plan::Probe, 4, [None; 2], &stop).is_err());
        assert!(rig.now > 6 * S);
        all_given_back(&rig);
        let off = rig.did.iter().filter(|d| *d == "cameras 0").count();
        assert_eq!(off, 1, "the headset took the order, only the file did not");

        let burst = || panic!("a fault of the recorder");
        let mut rig = Fake {
            on: [true; 2],
            then: Some((9_000, burst)),
            ..Default::default()
        };
        let run = std::panic::AssertUnwindSafe(|| go(&mut rig, Plan::Probe));
        assert!(std::panic::catch_unwind(run).is_err());
        all_given_back(&rig);
    }

    #[test]
    fn cameras_that_refuse_to_stop_are_asked_again() {
        let mut rig = Fake {
            refuse_cameras: 1,
            ..Default::default()
        };
        // The order to start them may have arrived all the same.
        assert!(go(&mut rig, Plan::Probe).is_err());
        assert_eq!(rig.did, ["cameras 0", "released"]);
    }

    #[test]
    fn the_file_holds_every_packet_and_every_order() {
        let mut rig = Fake {
            on: [true; 2],
            stop_at_ms: 9_000,
            now: 77 * S,
            then: Some((85_000, || motion(85 * S, true))),
            ..Default::default()
        };
        rig.stop_at_ms += 77_000;
        let mut bytes = Vec::new();
        let out = Writer::new(&mut bytes, 5).unwrap();
        let stop = rig.stop.clone();
        record(&mut rig, out, Plan::Probe, 4, [None; 2], &stop).unwrap();
        let records: Vec<_> = Reader::new(&bytes[..])
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let of = |s: Stream| records.iter().filter(move |r| r.stream == s);
        let orders: Vec<_> = of(Stream::HeadsetOut).map(|r| r.data[12]).collect();
        assert_eq!(orders, [4, 0]);
        for stream in [Stream::LeftOut, Stream::RightOut] {
            let made: Vec<u32> = of(stream)
                .map(|r| u32::from_le_bytes(r.data[18..22].try_into().unwrap()))
                .collect();
            assert!(made.len() > 2, "{made:?}");
            assert!(
                made.windows(2).all(|w| w[1] - w[0] >= 1_000_000),
                "{made:?}"
            );
            let offs = of(stream).filter(|r| r.data[22] == led_phase::ALL_OFF);
            assert_eq!(offs.count(), 1);
        }
        let last = of(Stream::LeftOut).next_back().unwrap();
        assert_eq!(last.data[22], led_phase::ALL_OFF);
        let cameras_off = of(Stream::HeadsetOut).next_back().unwrap();
        assert!(cameras_off.t_ns >= last.t_ns + S, "the cameras listen on");
        // A light command carries the moment it was made, on the recording's clock.
        let made_us = u32::from_le_bytes(last.data[18..22].try_into().unwrap());
        assert_eq!(u64::from(made_us), last.t_ns / 1000);
        assert!(of(Stream::Lights).count() > 400 && of(Stream::RightIn).count() > 200);
        assert!(records.iter().all(|r| r.t_ns <= 12 * S));
        let notes: Vec<_> = of(Stream::Note)
            .map(|r| String::from_utf8(r.data.clone()).unwrap())
            .collect();
        assert!(notes.contains(&"camera mode 4".into()), "{notes:?}");
        assert!(notes.contains(&"stopped by hand".into()));
        let worn: Vec<_> = notes.iter().filter(|n| n.contains("the head")).collect();
        let (on, off) = ("headset on the head", "headset off the head");
        assert_eq!(worn, [off, on, off]);
    }
}
