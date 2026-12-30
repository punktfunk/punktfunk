//! A session record's entries as the facts of the rule ([`frame_rule`]).
//!
//! The host steps the rule through [`RuleFeed::step`] with each entry it records, and a replay
//! with each entry it reads, so both take one path to a decision. An entry with nothing the rule
//! asks about steps nothing, and a value that was not measured stays that way.

use super::frame_rule::{self, Fact, HandIn, Host, Picture, Report, Run, TRAIN_INDEX};
use super::record::{AskedBy, Config, Control, Entry, Sent};
use crate::quic::v2::report::Arrival;
use crate::transport::{LinkFacts, IFACE_KIND_ETHERNET};
use std::collections::VecDeque;

/// Opening rate of a session whose record does not name one.
const OPENING_KBPS: u32 = 20_000;
/// Arrivals kept for their hand-in, which comes with one of the next datagrams.
const ARRIVALS_KEPT: usize = 64;

/// One session of the rule, fed from its record's entries.
pub struct RuleFeed {
    id: u32,
    /// The session's start on the clock the host steps every session by.
    start_us: f64,
    config: Option<Config>,
    /// The last rate the session was given.
    rate_kbps: Option<u32>,
    /// The last rate the user fixed, which the encoder may run below. `None` while there is none.
    fixed_kbps: Option<u32>,
    /// The newest frame sent: its index on the wire, and the rule's.
    newest: Option<(u32, u64)>,
    /// When each of the last arrivals was complete, client clock.
    complete: VecDeque<(u64, f64)>,
}

/// Bytes per microsecond.
fn speed(kbps: u32) -> f64 {
    f64::from(kbps) / 8e3
}

/// Bytes per microsecond a wired port carries. The speed of any other link is a claim.
pub fn port(link: LinkFacts) -> Option<f64> {
    (link.kind == IFACE_KIND_ETHERNET && link.mbps > 0).then(|| speed(link.mbps) * 1e3)
}

/// The interval of `config`'s refresh, inside what the rule runs at.
fn interval_us(config: &Config) -> f64 {
    1e9 / f64::from(config.refresh_mhz.clamp(1_000, 1_000_000))
}

/// The least and the most bytes per frame the mode can use. The rule bounds both by the rates an
/// encoder is asked for.
fn bounds(config: &Config) -> (f64, f64) {
    let least = config.lower_kbps.map_or(0.0, speed);
    let most = config.upper_kbps.map_or(f64::INFINITY, speed);
    (least * interval_us(config), most * interval_us(config))
}

/// What the rule is told of a session of `config` that joins.
fn rule_config(config: &Config) -> frame_rule::Config {
    let interval_us = interval_us(config);
    let opening = speed(config.opening_kbps.unwrap_or(OPENING_KBPS)) * interval_us;
    let ports = [port(config.host_link), port(config.client_link)];
    let (least, upper) = bounds(config);
    frame_rule::Config {
        address: config.path.unwrap_or(0).into(),
        interval_us,
        least,
        upper,
        opening,
        // A clock that names no error proves no stretched arrival.
        stamp_error_us: config.stamp_error_us.map_or(f64::INFINITY, f64::from),
        fixed: (config.control == Control::Fixed).then_some(opening),
        port: ports.into_iter().flatten().reduce(f64::min),
    }
}

/// The rule's frame `index` as `sent`, whose last run ended at `end_us`.
fn facts(index: u64, end_us: f64, sent: &Sent) -> frame_rule::Sent {
    let start_us = end_us - f64::from(sent.runs.end_us());
    let runs = sent.runs.iter().filter(|run| run.bytes > 0).map(|run| Run {
        start_us: start_us + f64::from(run.start_us),
        bytes: run.bytes.into(),
        // A run the socket took in less than the clock's step.
        pace: f64::from(run.bytes) / f64::from(run.fed_us.max(1)),
    });
    frame_rule::Sent {
        index,
        runs: runs.collect(),
        packets: sent.packets,
        queued: sent.queued,
        encode_wait_us: sent.encode_wait_us.map(f64::from),
        encode_us: sent.encode_us.map(f64::from),
        encode_stay_us: sent.encode_stay_us.map(f64::from),
        encoder_rate: (sent.target_kbps > 0).then(|| speed(sent.target_kbps)),
    }
}

impl RuleFeed {
    pub fn new(id: u32, start_us: f64) -> RuleFeed {
        RuleFeed {
            id,
            start_us,
            config: None,
            rate_kbps: None,
            fixed_kbps: None,
            newest: None,
            complete: VecDeque::new(),
        }
    }

    /// Steps the rule with what `entry`, learned `at_us` microseconds into the session, says. The
    /// first config joins the session and the end leaves it. A train joins it anew: the rule's
    /// wait for the train's report begins when the train leaves. Nothing else was sent before the
    /// opening train, and the link may be another one at the train after a pause. A rate the user
    /// fixed stays. The decision is `None` when the entry is no fact of the rule.
    pub fn step(
        &mut self,
        host: Host,
        at_us: u64,
        entry: &Entry,
    ) -> (Host, Option<frame_rule::Decision>) {
        let now_us = self.start_us + at_us as f64;
        let id = self.id;
        let take = |host, fact: Fact<'_>| frame_rule::step(host, id, now_us, fact);
        match entry {
            Entry::Config(config) => {
                let host = self.configure(host, now_us, config);
                take(host, Fact::Next)
            }
            Entry::Rate { kbps, by } => {
                self.rate_kbps = Some(*kbps);
                if *by == AskedBy::Fixed {
                    self.fixed_kbps = Some(*kbps);
                }
                let fixed = self.config.as_ref().filter(|c| c.control == Control::Fixed);
                match fixed.filter(|_| *by == AskedBy::Fixed) {
                    Some(c) => take(
                        host.fix(id, Some(speed(*kbps) * interval_us(c))),
                        Fact::Next,
                    ),
                    None => (host, None),
                }
            }
            Entry::Sent(sent) => match self.sent(now_us, sent) {
                Some(sent) => take(host, Fact::Sent(&sent)),
                None => (host, None),
            },
            Entry::Train(sent) => {
                let Some(config) = &self.config else {
                    return (host, None);
                };
                let mut joins = rule_config(config);
                if let Some((fixed, kbps)) = joins.fixed.as_mut().zip(self.fixed_kbps) {
                    *fixed = speed(kbps) * interval_us(config);
                }
                let host = host.join(id, joins, now_us);
                take(host, Fact::Sent(&facts(TRAIN_INDEX, now_us, sent)))
            }
            Entry::Arrival(arrival) => match self.report(self.index(arrival.index), arrival) {
                Some(report) => take(host, Fact::Report(&report)),
                None => (host, None),
            },
            Entry::TrainArrival(arrival) => match self.report(Some(TRAIN_INDEX), arrival) {
                Some(report) => take(host, Fact::Report(&report)),
                None => (host, None),
            },
            Entry::HandedToDecoder(t) => match self.index(t.index).zip(t.at_us) {
                Some((index, at_us)) => {
                    let complete = self.complete.iter().rev().find(|c| c.0 == index);
                    let hand_in = HandIn {
                        index,
                        complete_us: complete.map(|c| c.1),
                        hand_in_us: at_us as f64,
                    };
                    take(host, Fact::HandIn(&hand_in))
                }
                None => (host, None),
            },
            Entry::PictureOut(t) => match self.index(t.index).zip(t.at_us) {
                Some((index, at_us)) => {
                    let out_us = at_us as f64;
                    take(host, Fact::Picture(&Picture { index, out_us }))
                }
                None => (host, None),
            },
            Entry::End => (host.leave(id), None),
            Entry::Decision(_) | Entry::Missing(_) => (host, None),
        }
    }

    /// Joins the session at its first config, and tells the rule what a later one changed.
    fn configure(&mut self, mut host: Host, now_us: f64, config: &Config) -> Host {
        let interval_us = interval_us(config);
        let is_fixed = config.control == Control::Fixed;
        let fixed = |kbps: u32| is_fixed.then(|| speed(kbps) * interval_us);
        let before = self.config.replace(config.clone());
        let Some(before) = before else {
            return host.join(self.id, rule_config(config), now_us);
        };
        if before.refresh_mhz != config.refresh_mhz || bounds(&before) != bounds(config) {
            let (least, upper) = bounds(config);
            host = host.refresh(self.id, interval_us, least, upper);
        }
        let new_codec = before.codec != config.codec;
        if new_codec || (before.width, before.height) != (config.width, config.height) {
            host = host.reformat(self.id, new_codec);
        }
        if before.control != config.control {
            // The rate it runs at, until the entry with the user's own.
            let running = self.rate_kbps.or(config.opening_kbps);
            host = host.fix(self.id, fixed(running.unwrap_or(OPENING_KBPS)));
        }
        host
    }

    /// The rule's index of a frame: the wire's plus one, and past a wrap the next above it. `None`
    /// before the first frame sent, and for one older than the session.
    fn index(&self, wire: u32) -> Option<u64> {
        let (newest, index) = self.newest?;
        let ahead = i64::from(wire.wrapping_sub(newest) as i32);
        index.checked_add_signed(ahead).filter(|&index| index > 0)
    }

    /// `end_us` is the end of the frame's last run.
    fn sent(&mut self, end_us: f64, sent: &Sent) -> Option<frame_rule::Sent> {
        let index = match self.newest {
            None => u64::from(sent.index) + 1,
            Some(_) => self.index(sent.index)?,
        };
        if self.newest.is_none_or(|(_, newest)| index > newest) {
            self.newest = Some((sent.index, index));
        }
        Some(facts(index, end_us, sent))
    }

    /// `None` for a frame the rule has no `index` for, and when the client did not say how many
    /// packets came.
    fn report(&mut self, index: Option<u64>, a: &Arrival) -> Option<Report> {
        let index = index?;
        let mut report = Report {
            index,
            first_us: None,
            last_us: 0.0,
            after_first: 0.0,
            // Not measured for a frame that came in one read.
            gap_us: a.longest_gap_us.map_or(0.0, f64::from),
            packets: a.packets?.into(),
            last_quarter: a.last_quarter.map(u32::from),
        };
        if let (Some(first), Some(span), Some(later)) = (a.first_read_us, a.span_us, a.later_bytes)
        {
            report.first_us = Some(first as f64);
            report.last_us = first as f64 + f64::from(span);
            report.after_first = later.into();
            self.complete.push_back((index, report.last_us));
            if self.complete.len() > ARRIVALS_KEPT {
                self.complete.pop_front();
            }
        }
        Some(report)
    }
}

#[cfg(test)]
mod tests {
    use super::super::frame_rule::{Decision, Stage, Why, TRAIN_INDEX};
    use super::super::frame_rule_sim::{run_with, scenario, settled, t4, Rng, Steps};
    use super::super::record::{self, Runs};
    use super::*;
    use crate::quic::v2::report::FrameTime;

    fn config() -> Config {
        Config {
            width: 1920,
            height: 1080,
            refresh_mhz: 60_000,
            codec: "hevc".into(),
            stamp_error_us: Some(50),
            path: Some(3),
            upper_kbps: Some(93_300),
            opening_kbps: Some(20_000),
            ..Config::default()
        }
    }

    fn frame(index: u32, runs: &[(u32, u32, u32)]) -> Sent {
        let mut list = Runs::default();
        for &(start, end, bytes) in runs {
            list.add(false, (start, end), bytes, 0);
        }
        Sent {
            index,
            packets: 10,
            encode_us: Some(4_000),
            runs: list,
            ..Sent::default()
        }
    }

    fn time(index: u32, at_us: u64) -> FrameTime {
        let at_us = Some(at_us);
        FrameTime { index, at_us }
    }

    #[test]
    fn a_frame_keeps_its_times_and_its_unmeasured_ones() {
        let mut feed = RuleFeed::new(1, 5e6);
        let runs = [(0, 100, 10_000), (1_000, 1_000, 2_400), (2_000, 2_040, 0)];
        let sent = feed.sent(5_010_000.0, &frame(0, &runs)).unwrap();
        // The entry's time is the end of the last run.
        assert_eq!(sent.runs.len(), 2);
        let run = |at: usize| {
            (
                sent.runs[at].start_us,
                sent.runs[at].bytes,
                sent.runs[at].pace,
            )
        };
        assert_eq!(run(0), (5_007_960.0, 10_000.0, 100.0));
        // Taken in less than a microsecond: as fast as the clock can say.
        assert_eq!(run(1), (5_008_960.0, 2_400.0, 2_400.0));
        assert_eq!((sent.index, sent.packets), (1, 10));
        assert_eq!((sent.encode_us, sent.encode_wait_us), (Some(4e3), None));

        let arrival = Arrival {
            index: 0,
            first_read_us: Some(700),
            span_us: Some(90),
            later_bytes: Some(6_000),
            longest_gap_us: None,
            packets: Some(9),
            last_quarter: None,
        };
        let report = feed.report(Some(1), &arrival).unwrap();
        assert_eq!((report.first_us, report.last_us), (Some(700.0), 790.0));
        assert_eq!((report.after_first, report.gap_us), (6e3, 0.0));
        assert_eq!((report.packets, report.last_quarter), (9, None));
        let untimed = Arrival {
            span_us: None,
            last_quarter: Some(2),
            ..arrival
        };
        let report = feed.report(Some(1), &untimed).unwrap();
        assert_eq!((report.first_us, report.last_quarter), (None, Some(2)));
        let uncounted = Arrival {
            packets: None,
            ..arrival
        };
        assert!(feed.report(Some(1), &uncounted).is_none());
    }

    #[test]
    fn a_wrapped_index_goes_on() {
        let sent = |feed: &mut RuleFeed, wire| Some(feed.sent(0.0, &frame(wire, &[]))?.index);
        // The rule's 0 is the opening train.
        let mut feed = RuleFeed::new(1, 0.0);
        assert_eq!(feed.index(0), None);
        assert_eq!(sent(&mut feed, 0), Some(TRAIN_INDEX + 1));
        assert_eq!(feed.index(u32::MAX), None, "before the first");

        let mut feed = RuleFeed::new(1, 0.0);
        let last = u64::from(u32::MAX) + 1;
        assert_eq!(sent(&mut feed, u32::MAX), Some(last));
        assert_eq!(sent(&mut feed, 0), Some(last + 1));
        assert_eq!(feed.index(u32::MAX), Some(last));
        assert_eq!(sent(&mut feed, 1), Some(last + 2));
    }

    /// The decisions on 60 frames of 0.45 of the 194 KB that the rule asks for, from an encoder
    /// that applied `target_kbps`. Each stays in it `longer_us` longer than the one before.
    fn at_applied(target_kbps: u32, longer_us: u32) -> Vec<Decision> {
        let mut feed = RuleFeed::new(1, 0.0);
        let mut host = Host::new(None);
        let opening = Config {
            opening_kbps: Some(93_300),
            ..config()
        };
        let entries = (0..60).map(|index| {
            let sent = Sent {
                encode_us: Some(18_700),
                encode_stay_us: Some(20_000 + longer_us * index),
                target_kbps,
                ..frame(index, &[(0, 1_000, 87_000)])
            };
            (300_000 + 18_700 * u64::from(index), Entry::Sent(sent))
        });
        let config = [(0, Entry::Config(opening))];
        let steps = config
            .into_iter()
            .chain(entries)
            .filter_map(|(at_us, entry)| {
                let (next, decision) = feed.step(host.clone(), at_us, &entry);
                host = next;
                decision
            });
        steps.collect()
    }

    /// The encoder applies half of what the rule asks, and frames near that half wait in it longer
    /// and longer. They are full frames, so a smaller size is tried.
    #[test]
    fn an_encoder_is_full_at_the_rate_it_applied() {
        let tried = |target_kbps| {
            let cut = |d: &Decision| d.stage == Stage::Encoder && d.target < 87_000.0;
            at_applied(target_kbps, 2_000).iter().any(cut)
        };
        assert!(tried(46_650), "0.9 of what it applied");
        assert!(!tried(93_300), "far under what it applied");
    }

    /// Frames that fill what the encoder applied are no sign of a picture that needs less.
    #[test]
    fn a_picture_needs_more_than_the_encoder_applied() {
        let why = |target_kbps| at_applied(target_kbps, 0).pop().unwrap().why;
        assert_eq!(why(46_650), Why::Bound);
        assert_eq!(why(93_300), Why::PictureNeedsNoMore);
    }

    /// Each entry steps the rule as its fact does, and the others step nothing.
    #[test]
    fn each_entry_is_its_fact() {
        let mut feed = RuleFeed::new(1, 0.0);
        let mut host = Host::new(None);
        let mut step = |at, entry| {
            let (next, decision) = feed.step(host.clone(), at, &entry);
            host = next;
            decision
        };
        assert!(
            step(0, Entry::Sent(frame(0, &[(0, 9, 1)]))).is_none(),
            "not joined"
        );
        let joined = step(0, Entry::Config(config())).unwrap();
        assert_eq!(joined.rate_bps.round(), 20e6);
        assert!(joined.hold_video);
        assert!(step(300_000, Entry::Sent(frame(0, &[(0, 100, 12_000)]))).is_some());
        let arrival = Arrival {
            index: 0,
            first_read_us: Some(1),
            span_us: Some(1_000),
            later_bytes: Some(10_800),
            longest_gap_us: Some(100),
            packets: Some(10),
            last_quarter: Some(3),
        };
        let reported = step(310_000, Entry::Arrival(arrival)).unwrap();
        assert!(reported.sample.is_some());
        assert!(step(310_000, Entry::HandedToDecoder(time(0, 1_001))).is_some());
        assert!(step(310_000, Entry::PictureOut(time(0, 5_000))).is_some());
        let by = |by| Entry::Rate { kbps: 9_000, by };
        assert!(step(310_000, by(AskedBy::Client)).is_none());
        assert!(step(310_000, by(AskedBy::Fixed)).is_none(), "Automatic");
        assert!(step(310_000, Entry::Missing(3)).is_none());
        assert!(step(310_000, Entry::End).is_none());
        assert!(
            step(320_000, Entry::Sent(frame(1, &[(0, 9, 1)]))).is_none(),
            "left"
        );
    }

    #[test]
    fn a_later_config_tells_what_changed() {
        let mut feed = RuleFeed::new(1, 0.0);
        let mut host = Host::new(None);
        let mut step = |at, entry| {
            let (next, decision) = feed.step(host.clone(), at, &entry);
            host = next;
            decision
        };
        step(0, Entry::Config(config()));
        let mbit = |d: Option<Decision>| (d.unwrap().rate_bps / 1e6).round();
        let bytes = |d: &Option<Decision>| d.as_ref().unwrap().budget.round();
        let faster = Config {
            refresh_mhz: 120_000,
            ..config()
        };
        let d = step(300_000, Entry::Config(faster.clone()));
        assert_eq!((bytes(&d), mbit(d)), (20_833.0, 20.0));
        let fixed = Config {
            control: Control::Fixed,
            ..faster.clone()
        };
        step(300_000, Entry::Config(fixed.clone()));
        let kbps = 50_000;
        let by = AskedBy::Fixed;
        assert_eq!(mbit(step(300_000, Entry::Rate { kbps, by })), 50.0);
        let by = AskedBy::Host;
        let own = Entry::Rate { kbps: 40_000, by };
        assert!(step(300_000, own).is_none(), "not the user's");
        let train = Entry::Train(frame(0, &[(0, 40, 46_080)]));
        assert_eq!(mbit(step(300_000, train)), 50.0, "a train after a pause");
        let av1 = Config {
            codec: "av1".into(),
            ..fixed
        };
        assert_eq!(mbit(step(300_000, Entry::Config(av1))), 50.0);
        assert_eq!(mbit(step(300_000, Entry::Config(faster))), 20.0);
        // A session that is fixed from its start opens at its own rate.
        let fixed = Config {
            control: Control::Fixed,
            opening_kbps: Some(35_000),
            ..config()
        };
        let (_, d) = RuleFeed::new(1, 0.0).step(Host::new(None), 0, &Entry::Config(fixed));
        assert_eq!(d.as_ref().unwrap().stage, Stage::Fixed);
        assert_eq!(mbit(d), 35.0);
    }

    /// A model's host that steps the rule through its record's entries, as the real one does.
    struct Tape {
        host: Host,
        feed: RuleFeed,
        /// The wire's index of the first frame.
        first: u32,
        /// The host hands a run over as the pacer does: half a millisecond's bytes in one call of
        /// 10 us, then a wait.
        grouped: bool,
        entries: Vec<(u64, Entry)>,
        decisions: Vec<(u64, Decision)>,
    }

    impl Tape {
        fn new(first: u32, grouped: bool) -> Tape {
            Tape {
                host: Host::new(None),
                feed: RuleFeed::new(9, 0.0),
                first,
                grouped,
                entries: vec![],
                decisions: vec![],
            }
        }

        fn put(&mut self, at_us: f64, entry: Entry) -> Option<Decision> {
            let at_us = at_us.round() as u64;
            let (host, decision) = self.feed.step(self.host.clone(), at_us, &entry);
            self.host = host;
            self.entries.push((at_us, entry));
            self.decisions.extend(decision.map(|d| (at_us, d)));
            self.decisions.last().map(|d| d.1.clone())
        }

        fn wire(&self, index: u64) -> u32 {
            self.first.wrapping_add(index as u32 - 1)
        }
    }

    impl Steps for Tape {
        fn join(&mut self, _: u32, cfg: frame_rule::Config, now_us: f64) {
            let kbps = |bytes: f64| Some((bytes / cfg.interval_us * 8e3).round() as u32);
            let config = Config {
                refresh_mhz: (1e9 / cfg.interval_us).round() as u32,
                stamp_error_us: Some(cfg.stamp_error_us as u32),
                lower_kbps: kbps(cfg.least),
                upper_kbps: kbps(cfg.upper),
                opening_kbps: kbps(cfg.opening),
                ..config()
            };
            self.put(now_us, Entry::Config(config));
        }

        fn step(&mut self, _: u32, now_us: f64, fact: Fact<'_>) -> Option<Decision> {
            let us = |t: f64| t.round() as u32;
            let index = match fact {
                Fact::Next => TRAIN_INDEX,
                Fact::Sent(s) => s.index,
                Fact::Report(r) => r.index,
                Fact::HandIn(h) => h.index,
                Fact::Picture(p) => p.index,
            };
            // A frame about to be encoded leaves no entry.
            if matches!(fact, Fact::Next) {
                return self.decisions.last().map(|d| d.1.clone());
            }
            let is_train = index == TRAIN_INDEX;
            let index = if is_train { 0 } else { self.wire(index) };
            let time = |at: f64| time(index, at.round() as u64);
            match fact {
                Fact::Next => None,
                Fact::Sent(s) => {
                    let start_us = s.runs[0].start_us;
                    let mut runs = Runs::default();
                    for run in &s.runs {
                        let from = run.start_us - start_us;
                        if !self.grouped {
                            let calls = (us(from), us(from + run.bytes / run.pace));
                            runs.add(false, calls, run.bytes as u32, 0);
                            continue;
                        }
                        let group = (500.0 * run.pace).max(1200.0);
                        let mut done = 0.0;
                        while done < run.bytes {
                            let bytes = group.min(run.bytes - done);
                            let at = from + done / run.pace;
                            let pace_kbps = us(run.pace * 8e3);
                            runs.add(done > 0.0, (us(at), us(at + 10.0)), bytes as u32, pace_kbps);
                            done += bytes;
                        }
                    }
                    let sent = Sent {
                        index,
                        queued: s.queued,
                        packets: s.packets,
                        encode_us: s.encode_us.map(us),
                        encode_stay_us: s.encode_stay_us.map(us),
                        encode_wait_us: s.encode_wait_us.map(us),
                        target_kbps: s.encoder_rate.map_or(0, |rate| us(rate * 8e3)),
                        runs,
                        ..Sent::default()
                    };
                    let entry = if is_train {
                        Entry::Train(sent)
                    } else {
                        Entry::Sent(sent)
                    };
                    self.put(start_us + f64::from(runs.end_us()), entry)
                }
                Fact::Report(r) => {
                    let arrival = Arrival {
                        index,
                        first_read_us: r.first_us.map(|t| t.round() as u64),
                        span_us: r.first_us.map(|t| us(r.last_us - t)),
                        later_bytes: Some(r.after_first as u32),
                        longest_gap_us: Some(us(r.gap_us)),
                        packets: Some(r.packets as u16),
                        last_quarter: r.last_quarter.map(|n| n as u16),
                    };
                    let entry = if is_train {
                        Entry::TrainArrival(arrival)
                    } else {
                        Entry::Arrival(arrival)
                    };
                    self.put(now_us, entry)
                }
                Fact::HandIn(h) => self.put(now_us, Entry::HandedToDecoder(time(h.hand_in_us))),
                Fact::Picture(p) => self.put(now_us, Entry::PictureOut(time(p.out_us))),
            }
        }

        fn leave(&mut self, _: u32) {}

        fn one_path(&self, a: u32, b: u32) -> bool {
            a == b
        }
    }

    /// A model's session, written as a file and read back, replays to the decisions of its run.
    /// The file also holds an entry of a kind this build does not know, and its index wraps.
    #[test]
    fn a_record_of_a_run_replays_to_its_decisions() {
        for sc in [t4(), scenario("replay", 120.0, 746.0, 300.0)] {
            let mut tape = Tape::new(u32::MAX - 100, false);
            let through_entries = settled(&run_with(&sc, &mut tape)[0]);
            let direct = settled(&run_with(&sc, &mut Host::new(None))[0]);
            let near = (through_entries / direct - 1.0).abs() < 0.05;
            assert!(near, "{through_entries} for {direct}");

            let mut file = record::header(0, 0).to_vec();
            for (n, (at_us, entry)) in tape.entries.iter().enumerate() {
                entry.encode(*at_us, &mut file);
                if n == 1_000 {
                    file.extend([200, 2, 0, 0, 0, 0, 0, 0, 0, 1, 2]);
                }
            }
            let read = record::read(&file).unwrap();
            assert_eq!((read.skipped, read.cut_at), (1, None));
            let replayed = record::decisions(&read);
            assert!(replayed.len() > 5_000);
            assert!(replayed == tape.decisions);
            let text = record::replay(&read);
            assert!(text.starts_with("replayed alone: a session that shared its path"));
            assert!(text.contains(" decision: "), "{text}");
        }
    }

    /// The train's wait starts when it leaves, however long the session is up. Its report ends
    /// the hold at the link's cost, and without one the first frame ends it.
    #[test]
    fn the_train_opens_the_session() {
        let opens = |arrival: Option<Arrival>| {
            let mut tape = Tape::new(0, false);
            tape.put(0.0, Entry::Config(config()));
            let late = tape.put(2e6, Entry::Config(config())).unwrap();
            assert!(!late.hold_video);
            let train = Sent {
                packets: 32,
                ..frame(0, &[(0, 40, 46_080)])
            };
            let held = tape.put(2e6, Entry::Train(train)).unwrap();
            assert!(held.hold_video && held.cost.is_none());
            match arrival {
                Some(a) => tape.put(2_060_000.0, Entry::TrainArrival(a)).unwrap(),
                None => {
                    let first = Entry::Sent(frame(0, &[(0, 40, 40_000)]));
                    tape.put(2_251_000.0, first).unwrap()
                }
            }
        };
        // 44,640 bytes in 35.7 ms are 10 Mbit/s: seven tenths of it.
        let at_10_mbit = Arrival {
            index: 0,
            first_read_us: Some(1_000),
            span_us: Some(35_712),
            later_bytes: Some(44_640),
            longest_gap_us: Some(1_200),
            packets: Some(32),
            last_quarter: Some(8),
        };
        let d = opens(Some(at_10_mbit));
        assert!(!d.hold_video);
        assert!((d.rate_bps / 7e6 - 1.0).abs() < 0.02, "{d:?}");
        let d = opens(None);
        assert!(!d.hold_video);
        assert_eq!((d.rate_bps / 1e6).round(), 20.0);
    }

    /// A paced frame arrives as fast as it left, and costs its pace.
    #[test]
    fn a_frame_paced_in_groups_costs_its_pace() {
        let sc = scenario("grouped", 60.0, 93.3, 100.0);
        let grouped = settled(&run_with(&sc, &mut Tape::new(0, true))[0]);
        let direct = settled(&run_with(&sc, &mut Host::new(None))[0]);
        assert!(
            (grouped / direct - 1.0).abs() < 0.1,
            "{grouped} for {direct}"
        );
    }

    /// A resize keeps the rate of a running session. A new codec goes back to the opening rate.
    #[test]
    fn a_resize_does_not_dip_the_rate() {
        let sc = scenario("resize", 60.0, 93.3, 1000.0);
        let mut tape = Tape::new(0, false);
        run_with(&sc, &mut tape);
        let (at_us, before) = tape.decisions.last().unwrap().clone();
        assert!(before.rate_bps > 60e6, "{before:?}");
        let Entry::Config(began) = tape.entries[0].1.clone() else {
            unreachable!()
        };
        let resized = Config {
            width: 1280,
            height: 720,
            ..began
        };
        let after = tape.put(at_us as f64, Entry::Config(resized.clone()));
        assert_eq!(after.unwrap().budget, before.budget);
        let codec = "av1".into();
        let after = tape.put(at_us as f64, Entry::Config(Config { codec, ..resized }));
        assert_eq!((after.unwrap().rate_bps / 1e6).round(), 20.0);
    }

    /// Entries of any value in any order never panic the rule.
    #[test]
    fn no_entry_panics() {
        for seed in 0..30 {
            let rng = &mut Rng(seed);
            let number = |rng: &mut Rng, usual: f64| match (rng.unit() * 30.0) as u32 {
                0 => 0,
                1 => 1,
                2 => u32::MAX,
                _ => (usual * rng.unit()) as u32,
            };
            let mut host = Host::new(None);
            let mut feed = RuleFeed::new(1, 0.0);
            let mut newest = number(rng, f64::from(u32::MAX));
            let mut at_us = 0;
            for n in 0..4_000 {
                at_us += u64::from(number(rng, 8e3) % 100_000);
                let index = newest.wrapping_sub(number(rng, 6.0));
                let some = |rng: &mut Rng, v| (rng.unit() > 0.05).then_some(v);
                let time = |rng: &mut Rng| FrameTime {
                    index,
                    at_us: Some(at_us + u64::from(number(rng, 9e3))),
                };
                let entry = match (rng.unit() * 101.0) as u32 {
                    _ if n == 0 => Entry::Config(config()),
                    0..40 => {
                        newest = newest.wrapping_add(1);
                        let end = number(rng, 2e3);
                        Entry::Sent(Sent {
                            packets: number(rng, 80.0),
                            encode_us: some(rng, 4_000),
                            encode_stay_us: some(rng, 30_000),
                            encode_wait_us: some(rng, 100),
                            ..frame(newest, &[(0, end, number(rng, 9e4))])
                        })
                    }
                    40..60 => Entry::Arrival(Arrival {
                        index,
                        first_read_us: (rng.unit() > 0.05).then_some(at_us),
                        span_us: Some(number(rng, 9e3)),
                        later_bytes: Some(number(rng, 9e4)),
                        longest_gap_us: Some(number(rng, 900.0)),
                        packets: Some(number(rng, 80.0) as u16),
                        last_quarter: Some(number(rng, 20.0) as u16),
                    }),
                    60..75 => Entry::HandedToDecoder(time(rng)),
                    75..95 => Entry::PictureOut(time(rng)),
                    95..98 => Entry::Rate {
                        kbps: number(rng, 9e4),
                        by: AskedBy::Fixed,
                    },
                    _ => Entry::Config(Config {
                        refresh_mhz: number(rng, 240e3),
                        control: if rng.unit() < 0.5 {
                            Control::Fixed
                        } else {
                            Control::ClientAsks
                        },
                        lower_kbps: Some(number(rng, 9e4)),
                        upper_kbps: Some(number(rng, 9e5)),
                        opening_kbps: Some(number(rng, 9e4)),
                        ..config()
                    }),
                };
                let (next, decision) = feed.step(host, at_us, &entry);
                host = next;
                let rate = decision.map(|d| d.rate_bps);
                assert!(
                    rate.is_none_or(|r| (0.499e6..8.001e9).contains(&r)),
                    "{rate:?}"
                );
            }
        }
    }
}
