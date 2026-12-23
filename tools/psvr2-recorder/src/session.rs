//! One recording: every packet into the file, the controllers' light in step, and everything
//! given back at the end, however it ends.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use pf_psvr2::light_timing::Timing;
use pf_psvr2::psvr2::protocol::{encode_control, report, StatusReport};
use pf_psvr2::recording::{Stream, Writer};
use pf_psvr2::sense::{buttons, led_report, InputReport, LedBlink, REPORT_ID_USB};
use pf_psvr2::{LightReport, Side, CAMERAS};

use crate::script::{self, Moment, Player, Seen, Step};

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

/// How a recording ended, when it ended without an error.
#[derive(Debug, PartialEq)]
pub enum End {
    Done,
    Stopped,
    /// A step waited in vain. The sentence says what for.
    WaitedInVain(&'static str),
}

/// The process's exit code after a recording that a step ended.
pub const WAITED_IN_VAIN: i32 = 3;

impl End {
    pub fn code(&self) -> i32 {
        match self {
            End::WaitedInVain(_) => WAITED_IN_VAIN,
            _ => 0,
        }
    }

    /// Said once cameras and lights are off.
    fn last_words(&self) -> Option<&'static str> {
        match self {
            End::Done => Some(script::DONE),
            End::Stopped => None,
            End::WaitedInVain(why) => Some(why),
        }
    }
}

pub enum Plan {
    /// The spoken sitting.
    Sitting(Vec<Step>),
    /// Spoken too: every device action of the sitting once.
    Rehearsal(Vec<Step>),
    /// Thirty seconds without a word: five as the headset is, the rest with the cameras on.
    Probe,
}

impl Plan {
    fn mode(&self) -> &'static str {
        match self {
            Plan::Sitting(_) => "sitting",
            Plan::Rehearsal(_) => "rehearsal",
            Plan::Probe => "probe",
        }
    }
}

const S: u64 = 1_000_000_000;
const PROBE_NS: u64 = 30 * S;
const PROBE_CAMERAS_FROM_NS: u64 = 5 * S;
/// Pictures are 62 MB a second: enough of them to compare with the headset's own lights.
const PICTURES_NS: u64 = 20 * S;
const PROBE_PICTURES_NS: u64 = 2 * S;
/// The cameras stay on this long after the lights' last command: a light that stays shows.
const LISTEN_NS: u64 = S;
/// The last sentence is let finish, but not for longer than this.
const LAST_WORDS_NS: u64 = 30 * S;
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
    /// Sentences that wait for the voice to be free.
    speech: VecDeque<&'static str>,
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

/// Records until the plan is over, a step waited in vain, or `stop` is set. The recording is
/// whole up to an error.
pub fn record<W: Write>(
    rig: &mut dyn Rig,
    out: Writer<W>,
    plan: Plan,
    camera_mode: u32,
    light_delays_ms: [Option<f64>; 2],
    stop: &AtomicBool,
) -> Result<End> {
    let timing = Timing::new(light_delays_ms).context("light delay out of range")?;
    let spoken = !matches!(plan, Plan::Probe);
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
        speech: VecDeque::new(),
    };
    s.note(&format!(
        "recorder version={} mode={} camera_mode={camera_mode} light_delay_ms={} clock=CLOCK_UPTIME_RAW",
        env!("CARGO_PKG_VERSION"),
        plan.mode(),
        light_delays_ms
            .map(|ms| ms.map_or("unknown".into(), |ms| ms.to_string()))
            .join(","),
    ))?;
    let end = s.run(plan, camera_mode, stop);
    s.give_back();
    let last = match &end {
        Ok(end) => end.last_words(),
        Err(_) => Some(script::FAILED),
    };
    if let Some(last) = last.filter(|_| spoken) {
        s.rig.say(last);
        let until = s.rig.now() + LAST_WORDS_NS;
        while s.rig.speaking() && s.rig.now() < until && !stop.load(Ordering::Relaxed) {
            s.rig.next(Duration::from_millis(10));
        }
    }
    let end = end?;
    s.out.flush().context("write the recording")?;
    Ok(end)
}

impl<W: Write> Session<'_, W> {
    fn run(&mut self, plan: Plan, camera_mode: u32, stop: &AtomicBool) -> Result<End> {
        self.rig.keep_pictures(false);
        let mut player = match plan {
            Plan::Sitting(steps) | Plan::Rehearsal(steps) => Some(Player::new(steps)),
            Plan::Probe => None,
        };
        let cameras_from = match player {
            Some(_) => 0,
            None => PROBE_CAMERAS_FROM_NS,
        };
        let mut step: Option<Step> = None;
        loop {
            if stop.load(Ordering::Relaxed) {
                self.note("stopped by hand")?;
                return Ok(End::Stopped);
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
                    return Ok(End::Done);
                }
                continue;
            };
            let mut speaking = self.rig.speaking();
            if !speaking && let Some(text) = self.speech.pop_front() {
                self.rig.say(text);
                speaking = true;
            }
            let seen = Seen {
                speaking: speaking || !self.speech.is_empty(),
                on: self.hands.each_ref().map(|h| h.on),
                ps: self.ps,
                lit: [Side::Left, Side::Right]
                    .iter()
                    .all(|&s| self.timing.found(s)),
                worn: self.worn == Some(true),
            };
            let Some(moment) = player.at(now, seen) else {
                continue;
            };
            if let Moment::Begins(next) = &moment {
                step = Some(next.clone());
            }
            // Only a plan without steps is over before one began.
            let Some(step) = &step else {
                return Ok(End::Done);
            };
            match moment {
                Moment::Over => return Ok(End::Done),
                Moment::Begins(next) => {
                    self.ps = false;
                    self.mark("begins", &next, &format!(" say={:?}", next.say))?;
                    if next.part == script::PICTURES_FROM_PART {
                        self.keep_pictures(PICTURES_NS)?;
                    }
                    self.speech.push_back(next.say);
                }
                Moment::Ready => self.mark("ready", step, "")?,
                Moment::Remind(text) => self.speech.push_back(text),
                Moment::Turned(side, on) => self.speech.push_back(script::turned(side, on)),
                Moment::Lost(side) => self.mark("pauses", step, &format!(" hand={side:?}"))?,
                Moment::Back(side, told) => {
                    self.mark("resumes", step, &format!(" hand={side:?}"))?;
                    // Unsaid, the loss is not news: the return is not either.
                    let lost = script::lost(side).0;
                    let unsaid = self.speech.contains(&lost);
                    self.speech.retain(|s| *s != lost);
                    if told && !unsaid {
                        self.speech.push_back(script::turned(side, true));
                    }
                }
                Moment::Ends(why) => {
                    self.mark("waited in vain", step, &format!(" why={why:?}"))?;
                    return Ok(End::WaitedInVain(why));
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
    use crate::script::{rehearsal, sentences, sitting, Wait};
    use pf_psvr2::recording::Reader;
    use pf_psvr2::sense::{crc32, led_phase};
    use std::collections::VecDeque;
    use std::io;
    use std::ops::Range;

    /// A headset on a clock that only `next` moves, 10 ms a call. The wearer does what the
    /// sitting asks, but `never`.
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
        /// What the Mac said, when, and whether after the release.
        said: Vec<(u64, String, bool)>,
        released: bool,
        /// How long a sentence takes, per character.
        talk_ns: u64,
        talks_until: u64,
        worn: bool,
        /// What the last step's sentence asked for.
        asked: Option<Wait>,
        never: Option<Wait>,
        /// When this sentence is said, this controller sends nothing for so many ms.
        hush: Option<(&'static str, Side, u64)>,
        /// Packets arrive this much after their stamp, as from a backlog.
        late_ns: u64,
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
                let stamp = self.now - self.late_ns.min(self.now);
                self.events.push_back(motion(stamp, self.worn));
            }
            // A sitting that never ends fails its test, and does not hang it.
            let stop_at_ms = if self.stop_at_ms > 0 {
                self.stop_at_ms
            } else {
                1_500_000
            };
            if self.now >= stop_at_ms * 1_000_000 {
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
                let lit = self.lit.iter().filter(|l| **l).count() as u8;
                lights[64] = if self.never == Some(Wait::Lit) {
                    0
                } else {
                    lit * 9
                };
                let stamp = self.now - self.late_ns.min(self.now);
                return Some(Event::Packet(Stream::Lights, stamp, lights));
            }
            let side = [Side::Left, Side::Right][self.ticks as usize % 2];
            let stream = [Stream::LeftIn, Stream::RightIn][side as usize];
            let hushed = self.hushed_ms[side as usize].as_ref();
            if self.on[side as usize]
                && !hushed.is_some_and(|r| r.contains(&(self.now / 1_000_000)))
            {
                let press = self.asked == Some(Wait::Ps) && self.never != Some(Wait::Ps);
                let data = input((self.now / 1000 * 3) as u32, press);
                let stamp = self.now - self.late_ns.min(self.now);
                return Some(Event::Packet(stream, stamp, data));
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
            assert!(sentences().contains(&text), "not in --sentences: {text:?}");
            assert!(
                self.now >= self.talks_until,
                "{text:?} over another sentence"
            );
            self.talks_until = self.now + text.len() as u64 * self.talk_ns;
            self.said.push((self.now, text.into(), self.released));
            let mut steps = sitting().into_iter().chain(rehearsal());
            let Some(step) = steps.find(|s| s.say == text) else {
                return;
            };
            self.asked = Some(step.wait);
            if let Some((say, side, ms)) = self.hush
                && say == text
            {
                let now_ms = self.now / 1_000_000;
                self.hushed_ms[side as usize] = Some(now_ms..now_ms + ms);
            }
            if self.never == Some(step.wait) {
                return;
            }
            match step.wait {
                Wait::Worn => self.worn = true,
                Wait::Off => {
                    for side in [Side::Left, Side::Right] {
                        let n = side as usize;
                        if std::mem::take(&mut self.on[n]) {
                            self.lit[n] = false;
                            if !self.untold {
                                self.events.push_back(Event::Gone(side));
                            }
                        }
                    }
                }
                Wait::On(side) => self.on[side as usize] = true,
                _ => {}
            }
        }
        fn speaking(&mut self) -> bool {
            self.now < self.talks_until
        }
        fn warn(&mut self, text: &str) {
            self.did.push(format!("warn {text}"));
        }
        fn release(&mut self) {
            self.did.push("released".into());
            (self.released, self.talks_until) = (true, 0);
        }
    }

    /// A motion packet with one sample.
    fn motion(now: u64, worn: bool) -> Event {
        let mut b = vec![0; 32 + 24];
        b[1] = u8::from(worn);
        b[32..36].copy_from_slice(&((now / 1000) as u32).to_le_bytes());
        Event::Packet(Stream::Status, now, b)
    }

    /// A Bluetooth report, PS held if `press`.
    fn input(ticks: u32, press: bool) -> Vec<u8> {
        let mut b = vec![0u8; 78];
        b[0] = 0x31;
        if press {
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

    fn go(rig: &mut Fake, plan: Plan) -> Result<End> {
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

    /// Runs a sitting. How it ended, and its notes with their times.
    fn sit(rig: &mut Fake) -> (End, Vec<(u64, String)>) {
        play(rig, Plan::Sitting(sitting()))
    }

    fn play(rig: &mut Fake, plan: Plan) -> (End, Vec<(u64, String)>) {
        let mut bytes = Vec::new();
        let stop = rig.stop.clone();
        let out = Writer::new(&mut bytes, 0).unwrap();
        let end = record(rig, out, plan, 4, [None; 2], &stop).unwrap();
        let records = Reader::new(&bytes[..]).unwrap().map(Result::unwrap);
        let notes = records.filter(|r| r.stream == Stream::Note);
        let notes = notes.map(|r| (r.t_ns, String::from_utf8(r.data).unwrap()));
        (end, notes.collect())
    }

    fn said(rig: &Fake, text: &str) -> Vec<u64> {
        let all = rig.said.iter().filter(|(_, t, _)| t == text);
        all.map(|(at, _, _)| *at).collect()
    }

    #[test]
    fn the_whole_sitting_runs_and_gives_everything_back() {
        let mut rig = Fake {
            on: [true; 2],
            ..Default::default()
        };
        assert_eq!(go(&mut rig, Plan::Sitting(sitting())).unwrap(), End::Done);
        let steps = rig
            .said
            .iter()
            .filter(|(_, t, _)| sitting().iter().any(|s| s.say == t));
        let steps: Vec<_> = steps.map(|(_, t, _)| t.as_str()).collect();
        assert_eq!(steps, sitting().iter().map(|s| s.say).collect::<Vec<_>>());
        // No step ran into its patience.
        assert!((272 * S..310 * S).contains(&rig.now), "{}", rig.now / S);
        let kept = rig.did.iter().filter(|d| d.starts_with("pictures"));
        assert_eq!(kept.count(), 2, "{:?}", rig.did);
        all_given_back(&rig);
        // The last sentence comes once cameras and lights are off.
        let last = rig.said.last().unwrap();
        assert_eq!((last.1.as_str(), last.2), (script::DONE, true));
        assert_eq!(rig.said.iter().filter(|s| s.2).count(), 1);
        // Each power-off is told once, each power-on that was asked for too.
        for text in [
            "Left is off.",
            "Right is off.",
            "Left is on.",
            "Right is on.",
        ] {
            assert_eq!(said(&rig, text).len(), 3, "{text}");
        }
    }

    /// The first step waits for the headset on a head, and a head that never comes ends the
    /// recording before any controller is asked for.
    #[test]
    fn the_headset_step_waits_for_the_head() {
        let mut rig = Fake {
            on: [true; 2],
            never: Some(Wait::Worn),
            ..Default::default()
        };
        let (end, notes) = sit(&mut rig);
        let why = "The headset is not on, so the recording stops.";
        assert_eq!(end, End::WaitedInVain(why));
        assert_eq!(end.code(), WAITED_IN_VAIN);
        let begun: Vec<_> = notes.iter().filter(|(_, n)| n.contains("begins")).collect();
        assert_eq!(begun.len(), 1, "{begun:?}");
        let last = notes.iter().rfind(|(_, n)| n.starts_with("step=")).unwrap();
        assert_eq!(
            last.1,
            format!("step=0.01 waited in vain up=none why={why:?}")
        );
        assert!((90 * S..91 * S).contains(&last.0), "{}", last.0);
        assert_eq!(said(&rig, "Put the headset on.").len(), 5);
        assert_eq!(
            rig.said.last().unwrap(),
            &(rig.said.last().unwrap().0, why.into(), true)
        );
        all_given_back(&rig);
    }

    /// A press that never comes ends the recording at its patience: one sentence says why, and
    /// cameras and lights are given back first.
    #[test]
    fn a_press_that_never_comes_ends_the_recording() {
        let mut rig = Fake {
            never: Some(Wait::Ps),
            ..Default::default()
        };
        let (end, notes) = sit(&mut rig);
        let why = "No PS press came, so the recording stops.";
        assert_eq!((end.code(), end), (3, End::WaitedInVain(why)));
        let begun = notes
            .iter()
            .find(|(_, n)| n.starts_with("step=8.01 begins"))
            .unwrap();
        let ended = notes
            .iter()
            .find(|(_, n)| n.starts_with("step=8.01 waited in vain"));
        let waited = ended.unwrap().0 - begun.0;
        assert!((300 * S..301 * S).contains(&waited), "{waited}");
        assert!(!notes.iter().any(|(_, n)| n.starts_with("step=8.02")));
        all_given_back(&rig);
        let after: Vec<_> = rig
            .said
            .iter()
            .filter(|s| s.2)
            .map(|s| s.1.as_str())
            .collect();
        assert_eq!(after, [why]);
    }

    /// While a step waits, what it waits for is said every twenty seconds, and never over
    /// another sentence: the fake voice takes 60 ms a character and refuses an overlap.
    #[test]
    fn a_wait_is_said_again_every_twenty_seconds() {
        let mut rig = Fake {
            never: Some(Wait::Ps),
            talk_ns: 60_000_000,
            ..Default::default()
        };
        sit(&mut rig);
        let asked = sitting().iter().find(|s| s.wait == Wait::Ps).unwrap().say;
        let from = said(&rig, asked)[0] + asked.len() as u64 * 60_000_000;
        let again = said(&rig, "Press PS on one controller.");
        assert_eq!(again.len(), 14, "{again:?}");
        let mut last = from;
        for at in again {
            assert!(
                (20 * S..20 * S + 30_000_000).contains(&(at - last)),
                "{}",
                at - last
            );
            last = at;
        }
    }

    /// A controller that falls silent in the middle of a step that needs it stops the step's
    /// seconds until it reports again. The Mac names it, and says when it is back.
    #[test]
    fn a_silent_controller_stops_the_steps_clock() {
        let mut rig = Fake {
            hush: Some(("Down at your hips.", Side::Left, 5_000)),
            ..Default::default()
        };
        let (end, notes) = sit(&mut rig);
        assert_eq!(end, End::Done);
        let at = |text: &str| notes.iter().find(|(_, n)| n.starts_with(text)).unwrap().0;
        let paused = at("step=4.04 resumes up=left,right hand=Left") - at("step=4.04 pauses");
        assert!((4_400_000_000..4_600_000_000).contains(&paused), "{paused}");
        let lasted = at("step=4.05 begins") - at("step=4.04 ready");
        assert!(
            (10 * S + paused..10 * S + paused + 50_000_000).contains(&lasted),
            "{lasted}"
        );
        assert_eq!(
            said(&rig, "The left controller is off. Press PS on it.").len(),
            1
        );
        assert_eq!(said(&rig, "Left is on.").len(), 4);

        let mut rig = Fake {
            hush: Some(("Down at your hips.", Side::Right, 200_000)),
            ..Default::default()
        };
        let why = "The right controller did not come back, so the recording stops.";
        assert_eq!(sit(&mut rig).0, End::WaitedInVain(why));
        // The silent one may still be lit, and is named at the end.
        assert_eq!(
            (
                rig.cameras,
                rig.did.iter().filter(|d| *d == "released").count()
            ),
            (0, 1)
        );
    }

    /// An error ends the recording too, also one of a single stream with the headset still there:
    /// everything is given back, then the Mac says so. The recorder's own last line has the reason.
    #[test]
    fn an_error_ends_with_a_sentence() {
        const WHY: &str = "start psvr2 lights reads: stalled";
        let mut rig = Fake {
            on: [true; 2],
            then: Some((20_000, || Event::Ended(WHY.into()))),
            there: true,
            ..Default::default()
        };
        let error = go(&mut rig, Plan::Sitting(sitting())).unwrap_err();
        assert_eq!(error.to_string(), WHY);
        assert!(rig
            .did
            .ends_with(&["reopened", "cameras 0", "released"].map(String::from)));
        let after: Vec<_> = rig
            .said
            .iter()
            .filter(|s| s.2)
            .map(|s| s.1.as_str())
            .collect();
        assert_eq!(after, [script::FAILED]);
    }

    /// A gap shorter than two seconds in a step that needs the controller stops the step's clock,
    /// and the Mac says nothing about it.
    #[test]
    fn a_short_gap_says_nothing() {
        let mut rig = Fake {
            on: [true; 2],
            hush: Some(("Down at your hips.", Side::Left, 1_500)),
            ..Default::default()
        };
        let (end, notes) = sit(&mut rig);
        assert_eq!(end, End::Done);
        assert!(notes
            .iter()
            .any(|(_, n)| n.starts_with("step=4.04 resumes")));
        assert_eq!(
            said(&rig, "The left controller is off. Press PS on it."),
            [0u64; 0]
        );
        assert_eq!(said(&rig, "Left is on.").len(), 3, "the cold starts alone");
    }

    /// A controller is silent against the newest packet heard, not against the clock: a backlog
    /// of older packets is no silence.
    #[test]
    fn the_silence_is_measured_against_the_newest_packet() {
        let mut rig = Fake {
            on: [true; 2],
            stop_at_ms: 9_000,
            late_ns: 2 * S,
            ..Default::default()
        };
        let (notes, left) = probe_notes(&mut rig);
        assert!(left.len() > 100, "{}", left.len());
        let off = notes.iter().filter(|n| n.contains("controller off"));
        assert_eq!(off.count(), 0, "{notes:?}");
    }

    #[test]
    fn a_rehearsal_runs_through_and_gives_everything_back() {
        let mut rig = Fake {
            on: [true; 2],
            ..Default::default()
        };
        let (end, notes) = play(&mut rig, Plan::Rehearsal(rehearsal()));
        assert_eq!(end, End::Done);
        assert!(notes[0].1.contains(" mode=rehearsal "), "{:?}", notes[0]);
        let steps: Vec<_> = rehearsal().iter().map(|s| s.say).collect();
        let said_steps = rig
            .said
            .iter()
            .filter(|(_, t, _)| steps.contains(&t.as_str()));
        assert_eq!(
            said_steps.map(|(_, t, _)| t.as_str()).collect::<Vec<_>>(),
            steps
        );
        let readies = notes.iter().filter(|(_, n)| n.contains(" ready "));
        assert_eq!(readies.count(), steps.len());
        assert!(rig.now < 60 * S, "{}", rig.now / S);
        all_given_back(&rig);
        assert_eq!(
            rig.said.last().unwrap(),
            &(rig.said.last().unwrap().0, script::DONE.into(), true)
        );
    }

    #[test]
    fn a_rehearsal_ends_in_vain_when_a_wait_never_comes() {
        let mut rig = Fake {
            on: [true; 2],
            never: Some(Wait::Lit),
            ..Default::default()
        };
        let (end, _) = play(&mut rig, Plan::Rehearsal(rehearsal()));
        let why = "The cameras did not see the lights, so the recording stops.";
        assert_eq!((end.code(), end), (WAITED_IN_VAIN, End::WaitedInVain(why)));
        all_given_back(&rig);
    }

    /// `--sentences` lists exactly what sittings can say: every way through them says each
    /// sentence of the list, and the fake voice refuses one that is not in it.
    #[test]
    fn the_sentences_are_what_a_sitting_can_say() {
        let waits = [
            Wait::Worn,
            Wait::Off,
            Wait::On(Side::Left),
            Wait::On(Side::Right),
            Wait::Ps,
            Wait::Lit,
        ];
        let mut rigs: Vec<Fake> = waits
            .into_iter()
            .map(|wait| Fake {
                on: [true; 2],
                never: Some(wait),
                ..Default::default()
            })
            .collect();
        for side in [Side::Left, Side::Right] {
            rigs.push(Fake {
                on: [true; 2],
                hush: Some(("Up.", side, 200_000)),
                ..Default::default()
            });
        }
        // Both controllers off already as the sitting begins.
        rigs.push(Fake::default());
        let mut all = std::collections::HashSet::new();
        for mut rig in rigs {
            sit(&mut rig);
            all.extend(rig.said.into_iter().map(|(_, text, _)| text));
        }
        let mut rig = Fake {
            on: [true; 2],
            then: Some((20_000, || Event::Ended("unplugged".into()))),
            ..Default::default()
        };
        assert!(go(&mut rig, Plan::Sitting(sitting())).is_err());
        all.extend(rig.said.into_iter().map(|(_, text, _)| text));
        let mut rig = Fake::default();
        play(&mut rig, Plan::Rehearsal(rehearsal()));
        all.extend(rig.said.into_iter().map(|(_, text, _)| text));
        let mut listed: Vec<_> = sentences().into_iter().map(String::from).collect();
        let mut all: Vec<_> = all.into_iter().collect();
        listed.sort();
        all.sort();
        assert_eq!(all, listed);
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
        let end = record(&mut rig, out, Plan::Sitting(sitting()), 4, [None; 2], &stop).unwrap();
        assert_eq!(end, End::Done);
        assert_eq!(said(&rig, "Left is off.").len(), 3);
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
        assert_eq!(off.len(), 3, "{notes:?}");
        let last = of(Stream::LeftIn).into_iter().filter(|t| *t < off[0]).max();
        let late = off[0] - last.unwrap();
        assert!(
            (SILENT_NS..SILENT_NS + 20_000_000).contains(&late),
            "{late}"
        );
        assert_eq!(at("step=7.01 ready up=none").len(), 1);
        // No step ran into its patience, and each return found its light again.
        let failed = |n: &str| n.contains("in vain") || n.contains("not seen");
        assert!(!notes.iter().any(|(_, n)| failed(n)), "{notes:?}");
        let on = at("Left controller on");
        assert_eq!(on.len(), 4, "{notes:?}");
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
        assert_eq!(rig.said, [], "a probe says nothing");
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
