//! A small model of a path, a client and a host around [`frame_rule::step`], and the scenarios
//! that drive it. `PUNKTFUNK_ABR_TIMELINE_DIR` names a folder for one CSV and one summary per
//! session. Times are microseconds, sizes bytes, speeds bytes per microsecond.

#![cfg_attr(not(feature = "quic"), allow(dead_code))]

use super::frame_rule::{
    step, Config, Decision, Fact, HandIn, Host, Picture, Report, Run, Sent, Stage, Why, PACKET,
    TRAIN_INDEX, TRAIN_PACKETS, TRAIN_WAIT_US,
};
#[cfg(feature = "quic")]
use crate::client::frame_channel::JumpToLive;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::rc::Rc;
use std::time::Instant;

#[cfg(feature = "quic")]
mod devices;
#[cfg(feature = "quic")]
mod hand_in;
#[cfg(feature = "quic")]
mod profile;

/// Bytes per microsecond of 1 Mbit/s.
const MBIT: f64 = 0.125;
const SEC: f64 = 1e6;
/// Speed of a burst that leaves back to back.
const UNPACED: f64 = 20_000.0 * MBIT;
/// Packets one read returns at most.
const READ_PACKETS: usize = 32;
/// The client reports an incomplete train this long after its first packet.
const TRAIN_REPORT_US: f64 = 100e3;
/// A stage's base time goes from its least to its most and back this often.
const DRIFT_US: f64 = 20e6;
/// Part of the queue a greedy flow holds.
const GREEDY_QUEUE: f64 = 0.9;

/// SplitMix64: seeded, so that a scenario repeats exactly.
pub(super) struct Rng(pub(super) u64);

impl Rng {
    pub(super) fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn normal(&mut self) -> f64 {
        let r = (-2.0 * (1.0 - self.unit()).ln()).sqrt();
        r * (std::f64::consts::TAU * self.unit()).cos()
    }

    fn five_percent(&mut self) -> f64 {
        0.95 + 0.1 * self.unit()
    }
}

/// `[from, to)` in seconds with a value. A later span covers an earlier one.
type Spans = Vec<(f64, f64, f64)>;

fn span(spans: &Spans, t_us: f64) -> Option<(f64, f64)> {
    let t = t_us / SEC;
    let hit = spans.iter().rev().find(|s| t >= s.0 && t < s.1);
    hit.map(|s| (s.1 * SEC, s.2))
}

fn value(spans: &Spans, t_us: f64) -> f64 {
    span(spans, t_us).map_or(0.0, |s| s.1)
}

/// Parts of all frames against the longest time of that part.
type Curve = Vec<(f64, f64)>;

/// A stage that takes the times a client's sessions measured.
struct Model {
    /// Frames it lets in before the next one waits outside.
    takes: usize,
    /// Least time from one way out to the next, by KB of the frame.
    gap_us: Curve,
    /// KB of a frame, how many of that size it works on at once, and their times.
    sizes: Vec<(f64, usize, Curve)>,
    drift_us: (f64, f64),
    /// Part of the frames that hitch, and how long those take.
    hitches: f64,
    hitch_us: Curve,
    largest_kb: f64,
    /// KB from which the time grows as the size does. With `f64::INFINITY` a frame larger than
    /// any that was seen takes the time of the largest.
    steep_kb: f64,
}

impl Model {
    /// The time that `part` of the frames of this size stay under.
    fn quantile_us(&self, bytes: f64, part: f64) -> f64 {
        let kb = bytes / 1e3;
        let at = self.sizes.partition_point(|s| s.0 < kb);
        let around = &self.sizes[at.saturating_sub(1)..self.sizes.len().min(at + 1)];
        let points = around.iter().map(|s| (s.0, between_points(&s.2, part)));
        let points: Vec<(f64, f64)> = points.collect();
        between_points(&points, kb) * (kb / self.steep_kb).max(1.0)
    }

    fn draw_us(&self, rng: &mut Rng, bytes: f64, t_us: f64) -> f64 {
        let part = rng.unit();
        if rng.unit() < self.hitches {
            return between_points(&self.hitch_us, part);
        }
        let swing = (std::f64::consts::TAU * t_us / DRIFT_US).sin();
        let (down_us, up_us) = self.drift_us;
        let drift_us = if swing < 0.0 { -down_us } else { up_us } * swing;
        self.quantile_us(bytes, part) + drift_us
    }

    /// When a frame that goes in at `into_us` is out, behind the ones that are out at `before`.
    fn out_us(&self, bytes: f64, into_us: f64, before: &VecDeque<f64>, time_us: f64) -> f64 {
        let at = self.sizes.partition_point(|s| s.0 < bytes / 1e3);
        let at_once = self.sizes[at.min(self.sizes.len() - 1)].1;
        let starts = before.len().checked_sub(at_once).map(|i| before[i]);
        let last = before.back().copied().unwrap_or(0.0);
        let gap_us = match at_once {
            1 => 0.0,
            _ => between_points(&self.gap_us, bytes / 1e3),
        };
        (last + gap_us).max(starts.unwrap_or(0.0).max(into_us) + time_us)
    }
}

/// The value at `x` on the line through `points`, level past its ends.
fn between_points(points: &[(f64, f64)], x: f64) -> f64 {
    let at = points.partition_point(|p| p.0 < x);
    match (at.checked_sub(1).map(|i| points[i]), points.get(at)) {
        (Some(low), Some(high)) => low.1 + (high.1 - low.1) * (x - low.0) / (high.0 - low.0),
        (low, high) => low.or(high.copied()).map_or(0.0, |p| p.1),
    }
}

/// A host and a client whose stages were measured.
#[derive(Clone)]
struct Stages {
    encoder: Rc<Model>,
    /// `None` for a client that never says when a picture is out.
    decoder: Option<Rc<Model>>,
    /// Every frame decodes alone, so the client goes on with the newest.
    all_intra: bool,
}

#[derive(Clone)]
struct Seat {
    join: f64,
    leave: f64,
    address: u32,
    path: usize,
    /// Frames start at this part of the interval instead of whenever the train is read.
    phase: Option<f64>,
    fixed_mbps: Option<f64>,
    /// Part of the asked size the encoder makes.
    fill: f64,
}

const SEAT: Seat = Seat {
    join: 0.0,
    leave: f64::INFINITY,
    address: 1,
    path: 0,
    phase: None,
    fixed_mbps: None,
    fill: 1.0,
};

#[derive(Clone)]
pub(super) struct Scenario {
    id: &'static str,
    seed: u64,
    fps: f64,
    upper_mbps: f64,
    /// The least the codec needs of this mode, Mbit/s.
    lower_mbps: f64,
    secs: f64,
    /// Rate over time of each path, Mbit/s.
    paths: Vec<Spans>,
    depth_us: f64,
    round_trip_us: f64,
    stamp_error_us: f64,
    /// Release period of an aggregating access point.
    group_us: f64,
    /// Mbit/s and bucket bytes.
    policer: Option<(f64, f64)>,
    loss: f64,
    cross: Spans,
    greedy: Spans,
    /// Each frame's own random delay, up to this.
    jitter_us: f64,
    extra_delay_us: Spans,
    pauses: Spans,
    /// The client reads a frame in one go once it is complete.
    whole_reads: bool,
    /// Runs a frame leaves in, and the time from the first run's start to the last one's.
    runs: (u32, f64),
    sigma: f64,
    calm: Spans,
    /// Intervals from one calm frame to the next.
    calm_every: u32,
    /// Part of the refresh the source makes frames at.
    fps_part: Spans,
    /// Mbit/s a picture needs, where that is less than the encoder may make.
    content: Spans,
    /// The most the encoder applies of any rate it is asked for, Mbit/s.
    applied_mbps: f64,
    keyframe_every: u64,
    double_every: u64,
    stalls: Spans,
    encode_floor_us: f64,
    encode_us_per_kb: f64,
    /// Least time from a frame's way into the encoder to its last byte. With more than zero the
    /// next frame goes in while the last one is still inside.
    encoder_latency_us: f64,
    /// Frames the encoder takes in before the next one waits. It works on one at a time.
    encoder_slots: u32,
    /// Extra time on a frame the encoder takes in then.
    encoder_hitch_us: Spans,
    /// Least time the encoder works on a frame then, of any size.
    encode_least_us: Spans,
    /// Least time it says it took for a frame then, though it takes the next one in at once.
    encode_told_us: Spans,
    /// KB of a frame that cost the encoder nothing more, and the time for each one over them.
    encode_knee: (f64, f64),
    /// Every so many frames the host sends the last picture again, and tells no time for it.
    repeat_every: u64,
    /// The encoder works on two frames at once. It says the whole way through is its work.
    encoder_pair: bool,
    decode_floor_us: f64,
    decode_us_per_kb: f64,
    /// Every so many frames one that costs the decoder this much more.
    decode_tail: (u64, f64),
    /// Least time from a frame's way into the decoder to its picture.
    decoder_latency_us: f64,
    /// KB of a frame that add nothing to that, KB that add the most, and the most.
    decoder_latency_step: [f64; 3],
    /// Frames the decoder takes in before it makes the client wait.
    decoder_slots: usize,
    /// In place of every number about the encoder and the decoder above.
    measured: Option<Stages>,
    report_loss: f64,
    blackout: Spans,
    host_port_mbps: Option<f64>,
    seats: Vec<Seat>,
    /// Boundaries of the summary's lines, seconds.
    phases: Vec<f64>,
}

pub(super) fn scenario(id: &'static str, fps: f64, upper_mbps: f64, mbps: f64) -> Scenario {
    Scenario {
        id,
        seed: 0x5EED,
        fps,
        upper_mbps,
        lower_mbps: 0.0,
        secs: 30.0,
        paths: vec![vec![(0.0, FOREVER, mbps)]],
        depth_us: 100e3,
        round_trip_us: 10e3,
        stamp_error_us: 50.0,
        group_us: 0.0,
        policer: None,
        loss: 0.0,
        cross: vec![],
        greedy: vec![],
        jitter_us: 0.0,
        extra_delay_us: vec![],
        pauses: vec![],
        whole_reads: false,
        runs: (1, 0.0),
        sigma: 0.15,
        calm: vec![],
        calm_every: 1,
        fps_part: vec![],
        content: vec![],
        applied_mbps: f64::INFINITY,
        keyframe_every: 0,
        double_every: 0,
        stalls: vec![],
        encode_floor_us: 3e3,
        encode_us_per_kb: 0.0,
        encoder_latency_us: 0.0,
        encoder_slots: 1,
        encoder_hitch_us: vec![],
        encode_least_us: vec![],
        encode_told_us: vec![],
        encode_knee: (0.0, 0.0),
        repeat_every: 0,
        encoder_pair: false,
        decode_floor_us: 3e3,
        decode_us_per_kb: 10.0,
        decode_tail: (0, 0.0),
        decoder_latency_us: 0.0,
        decoder_latency_step: [0.0, 1.0, 0.0],
        decoder_slots: 1,
        measured: None,
        report_loss: 0.0,
        blackout: vec![],
        host_port_mbps: None,
        seats: vec![SEAT],
        phases: vec![],
    }
}

/// A first-in first-out queue in front of a link, stepped packet by packet.
#[derive(Default)]
struct Path {
    free_at: f64,
    /// Departures of the packets still inside.
    inside: VecDeque<f64>,
    tokens: Option<f64>,
    tokens_at: f64,
}

impl Path {
    /// Departure of one packet that reaches the path at `t`, or `None` when it is dropped.
    fn carry(&mut self, sc: &Scenario, rates: &Spans, rng: &mut Rng, t: f64) -> Option<f64> {
        if let Some((mbps, bucket)) = sc.policer {
            let filled = self.tokens.unwrap_or(bucket) + mbps * MBIT * (t - self.tokens_at);
            let tokens = filled.min(bucket);
            self.tokens_at = t;
            self.tokens = Some(tokens - if tokens >= PACKET { PACKET } else { 0.0 });
            if tokens < PACKET {
                return None;
            }
        }
        while self.inside.front().is_some_and(|d| *d <= t) {
            self.inside.pop_front();
        }
        let depth = sc.depth_us * rates[0].2 * MBIT;
        // A greedy flow replaces each byte that leaves, so its part of the queue stands still and
        // its packets mix with the burst's own.
        let greedy = span(&sc.greedy, t).map_or(0.0, |_| GREEDY_QUEUE * depth);
        let ahead = greedy + self.inside.len() as f64 * PACKET;
        if ahead + PACKET > depth.max(2.0 * PACKET) || rng.unit() < sc.loss {
            return None;
        }
        let start = t.max(self.free_at);
        let start = span(&sc.pauses, start).map_or(start, |pause| pause.0);
        let rate = (value(rates, start) - value(&sc.cross, start)) * MBIT;
        let mut out = start + PACKET / rate;
        if greedy > 0.0 {
            out = out.max(t + (ahead + PACKET) / rate);
        }
        self.free_at = out;
        self.inside.push_back(out);
        Some(out)
    }
}

/// A frame on its way out.
struct Sending {
    sent: Sent,
    packets: u32,
    next: u32,
    jitter_us: f64,
    /// The moment its picture was made, as if the encoder's usual time had not passed.
    made_us: f64,
    key: bool,
    /// Position and arrival of each packet.
    arrived: Vec<(u32, f64)>,
}

/// Hand-off of packet `i`.
fn packet_us(sent: &Sent, i: u32) -> f64 {
    let mut before = f64::from(i) * PACKET;
    for run in &sent.runs {
        if before < run.bytes {
            return run.start_us + before / run.pace;
        }
        before -= run.bytes;
    }
    f64::INFINITY
}

#[derive(Clone)]
pub(super) struct Row {
    t: f64,
    index: u64,
    bytes: f64,
    pub(super) decision: Decision,
    /// First packet sent to last packet arrived, less the base delay.
    arrive_us: f64,
    lost: f64,
    decode_us: Option<f64>,
    picture_us: Option<f64>,
    /// Time inside the encoder. For one that works on two frames, with the wait for it.
    encoder_us: f64,
    sample: Option<f64>,
    trouble: bool,
    /// From the tick to the picture. `None` for a frame that never shows.
    late_us: Option<f64>,
    /// Ticks without a frame before this one: the encoder was full.
    skipped: u32,
    /// The client dropped what it held and asked for a keyframe.
    flushed: bool,
}

struct Viewer {
    id: u32,
    seat: Seat,
    /// Start of the next frame, and the cadence it belongs to.
    due: f64,
    cadence: f64,
    joined: bool,
    video: bool,
    index: u64,
    sending: Option<Sending>,
    last_arrival: f64,
    encoder_free: f64,
    /// When the frame before the encoder's last one came out.
    encoder_freed: f64,
    /// Ways out of the frames inside a measured encoder.
    encoding: VecDeque<f64>,
    /// End of the last hand-off that was late because of the encoder.
    held_until: f64,
    /// Pictures out of the frames inside the decoder.
    pictures: VecDeque<f64>,
    /// Ways into the decoder of the frames that wait before it, and their indices.
    waiting: VecDeque<(f64, u64)>,
    #[cfg(feature = "quic")]
    jump: JumpToLive,
    /// When the client's ask for a keyframe is at the host.
    asked_us: Option<f64>,
    /// The client shows nothing until a keyframe comes.
    awaits_key: bool,
    recent: VecDeque<Report>,
    /// The last frame's report while packets of it are missing.
    incomplete: Option<Report>,
    rows: Vec<Row>,
}

enum Mail {
    Reports(Vec<Report>),
    HandIn(HandIn),
    Picture(Picture),
}

struct World<'a> {
    sc: &'a Scenario,
    /// The scenario's zero for the client's own clock.
    zero: Instant,
    rng: Rng,
    /// Arrival at the host, viewer, content.
    mail: Vec<(f64, usize, Mail)>,
}

impl World<'_> {
    fn post(&mut self, at: usize, t: f64, mail: Mail) {
        if self.rng.unit() >= self.sc.report_loss && span(&self.sc.blackout, t).is_none() {
            self.mail.push((t + self.sc.round_trip_us / 2.0, at, mail));
        }
    }

    fn post_report(&mut self, at: usize, v: &mut Viewer, t: f64, report: Report) {
        v.recent.push_back(report);
        if v.recent.len() > 3 {
            v.recent.pop_front();
        }
        self.post(at, t, Mail::Reports(v.recent.iter().cloned().collect()));
    }

    /// The last packet of a frame has left: the client reads, reports and decodes it.
    fn finish(&mut self, at: usize, v: &mut Viewer, s: Sending) {
        let sc = self.sc;
        let train = s.sent.index == TRAIN_INDEX;
        let start = s.sent.runs[0].start_us;
        let mut arrived = s.arrived;
        if train {
            let end = arrived.first().map_or(0.0, |a| a.1 + TRAIN_REPORT_US);
            arrived.retain(|a| a.1 <= end);
        }
        let packets = arrived.len() as u32;
        let complete = packets == s.packets;
        let mut report = Report {
            index: s.sent.index,
            first_us: None,
            last_us: 0.0,
            after_first: 0.0,
            gap_us: 0.0,
            packets,
            last_quarter: Some(arrived.iter().filter(|a| a.0 >= s.packets * 3 / 4).count() as u32),
        };
        if let (Some(first), Some(last)) = (arrived.first(), arrived.last()) {
            let mut stamp = |t: f64| t + sc.stamp_error_us * self.rng.unit();
            let end = stamp(last.1);
            let begin = if sc.whole_reads { end } else { stamp(first.1) };
            report.first_us = Some(begin);
            report.last_us = end.max(begin);
            if !sc.whole_reads {
                let read = arrived.iter().take(READ_PACKETS);
                let read = read.filter(|a| a.1 <= begin).count().max(1);
                report.after_first = (arrived.len() - read) as f64 * PACKET;
                let gaps = arrived.windows(2).map(|w| w[1].1 - w[0].1);
                report.gap_us = gaps.fold(0.0, f64::max);
            }
            let base = sc.round_trip_us / 2.0 + value(&sc.extra_delay_us, start);
            if let Some(row) = v.rows.last_mut().filter(|_| !train) {
                row.arrive_us = last.1 - start - base;
                row.lost = f64::from(s.packets - packets) * PACKET;
            }
        }
        if train && packets > 0 && !complete {
            let t = arrived[0].1 + TRAIN_REPORT_US;
            self.post_report(at, v, t, report);
        } else if !complete {
            v.incomplete = Some(report);
        } else {
            let done = report.last_us;
            self.post_report(at, v, done, report);
            match &sc.measured {
                _ if train => {}
                #[cfg(feature = "quic")]
                Some(stages) => self.receive(at, v, done, &s.sent, (s.made_us, s.key), stages),
                _ => self.decode(at, v, done, s.sent.bytes()),
            }
        }
    }

    /// A whole frame at a client of measured stages: its pump's rule for a backlog, then the
    /// decoder.
    #[cfg(feature = "quic")]
    fn receive(
        &mut self,
        at: usize,
        v: &mut Viewer,
        now_us: f64,
        sent: &Sent,
        (made_us, key): (f64, bool),
        stages: &Stages,
    ) {
        let usual_us = stages.encoder.quantile_us(sent.bytes(), 0.5);
        let delay_us = now_us - made_us + usual_us;
        v.waiting.retain(|w| w.0 > now_us);
        let depth = v.waiting.len();
        let now = self.zero + std::time::Duration::from_micros(now_us as u64);
        let trip = v.jump.observe(now, (delay_us * 1e3) as i128, true, depth);
        if trip.is_some() || stages.all_intra {
            for (_, index) in v.waiting.drain(..) {
                v.pictures.pop_back();
                self.mail.retain(|(_, a, mail)| {
                    let of = match mail {
                        Mail::Reports(_) => None,
                        Mail::HandIn(h) => Some(h.index),
                        Mail::Picture(p) => Some(p.index),
                    };
                    *a != at || of != Some(index)
                });
                let row = v.rows.iter_mut().rev().find(|r| r.index == index);
                row.expect("a waiting frame has a row").late_us = None;
            }
        }
        if let Some(trip) = trip {
            v.jump.after_flush(trip, 0, depth);
            v.rows.last_mut().expect("a frame has a row").flushed = true;
            v.asked_us = Some(now_us + self.sc.round_trip_us / 2.0);
            v.awaits_key = !stages.all_intra;
            return;
        }
        v.awaits_key &= !key;
        if v.awaits_key {
            return;
        }
        if stages.decoder.is_some() {
            self.decode(at, v, now_us, sent.bytes());
        } else {
            let hand_in = HandIn {
                index: sent.index,
                complete_us: Some(now_us),
                hand_in_us: now_us,
            };
            self.post(at, now_us, Mail::HandIn(hand_in));
        }
        let row = v.rows.last_mut().expect("a frame has a row");
        row.late_us = Some(delay_us + row.picture_us.unwrap_or(0.0));
    }

    fn decode(&mut self, at: usize, v: &mut Viewer, complete_us: f64, bytes: f64) {
        let sc = self.sc;
        let stages = sc.measured.as_ref();
        let measured = stages.and_then(|stages| stages.decoder.as_ref());
        let slots = measured.map_or(sc.decoder_slots, |m| m.takes);
        v.pictures.retain(|out| *out > complete_us);
        let inside = v.pictures.len();
        let hand_in_us = if inside >= slots {
            v.pictures[inside - slots]
        } else {
            complete_us
        };
        let free = v
            .pictures
            .back()
            .map_or(hand_in_us, |out| out.max(hand_in_us));
        let out = if let Some(m) = measured {
            let work = m.draw_us(&mut self.rng, bytes, hand_in_us);
            m.out_us(bytes, hand_in_us, &v.pictures, work)
        } else {
            let work = self.sc.decode_floor_us + self.sc.decode_us_per_kb * bytes / 1e3;
            let (every, tail_us) = self.sc.decode_tail;
            let tail = every > 0 && (v.index + 1).is_multiple_of(every);
            let work = work * self.rng.five_percent() + if tail { tail_us } else { 0.0 };
            let [from, to, most_us] = self.sc.decoder_latency_step;
            let part = (bytes / 1e3 - from) / (to - from);
            let latency_us = self.sc.decoder_latency_us + most_us * part.clamp(0.0, 1.0);
            (free + work).max(hand_in_us + latency_us)
        };
        v.pictures.push_back(out);
        let row = v.rows.last_mut().expect("a decoded frame has a row");
        if hand_in_us > complete_us {
            v.waiting.push_back((hand_in_us, row.index));
        }
        row.decode_us = Some(out - free);
        row.picture_us = Some(out - complete_us);
        let index = row.index;
        let hand_in = HandIn {
            index,
            complete_us: Some(complete_us),
            hand_in_us,
        };
        self.post(at, hand_in_us, Mail::HandIn(hand_in));
        let picture = Picture { index, out_us: out };
        self.post(at, out, Mail::Picture(picture));
    }
}

/// What takes a scenario's facts and answers with decisions.
pub(super) trait Steps {
    fn join(&mut self, id: u32, cfg: Config, now_us: f64);
    fn step(&mut self, id: u32, now_us: f64, fact: Fact<'_>) -> Option<Decision>;
    fn leave(&mut self, id: u32);
    fn one_path(&self, a: u32, b: u32) -> bool;
}

/// The rule itself.
impl Steps for Host {
    fn join(&mut self, id: u32, cfg: Config, now_us: f64) {
        *self = self.clone().join(id, cfg, now_us);
    }

    fn step(&mut self, id: u32, now_us: f64, fact: Fact<'_>) -> Option<Decision> {
        let host = std::mem::replace(self, Host::new(None));
        let (host, decision) = step(host, id, now_us, fact);
        *self = host;
        decision
    }

    fn leave(&mut self, id: u32) {
        *self = self.clone().leave(id);
    }

    fn one_path(&self, a: u32, b: u32) -> bool {
        Host::one_path(self, a, b)
    }
}

/// Runs a scenario and returns one timeline per session.
fn run(sc: &Scenario) -> Vec<Vec<Row>> {
    run_with(sc, &mut Host::new(sc.host_port_mbps.map(|m| m * MBIT)))
}

pub(super) fn run_with(sc: &Scenario, host: &mut impl Steps) -> Vec<Vec<Row>> {
    let t = SEC / sc.fps;
    let mut world = World {
        sc,
        zero: Instant::now(),
        rng: Rng(sc.seed),
        mail: vec![],
    };
    let mut paths: Vec<Path> = sc.paths.iter().map(|_| Path::default()).collect();
    // End of each session's last hand-off. Frames on one path leave one after the other.
    let mut free = vec![0.0f64; sc.seats.len()];
    let mut viewers: Vec<Viewer> = (1..)
        .zip(&sc.seats)
        .map(|(id, seat)| Viewer {
            id,
            seat: seat.clone(),
            due: seat.join * SEC,
            cadence: 0.0,
            joined: false,
            video: false,
            index: TRAIN_INDEX,
            sending: None,
            last_arrival: 0.0,
            encoder_free: 0.0,
            encoder_freed: 0.0,
            encoding: VecDeque::new(),
            held_until: 0.0,
            pictures: VecDeque::new(),
            waiting: VecDeque::new(),
            #[cfg(feature = "quic")]
            jump: JumpToLive::new(),
            asked_us: None,
            awaits_key: false,
            recent: VecDeque::new(),
            incomplete: None,
            rows: vec![],
        })
        .collect();

    loop {
        let packet = viewers
            .iter()
            .enumerate()
            .filter_map(|(i, v)| {
                Some((
                    packet_us(&v.sending.as_ref()?.sent, v.sending.as_ref()?.next),
                    i,
                ))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap_or((FOREVER, 0));
        let mail = (0..world.mail.len())
            .map(|i| (world.mail[i].0, i))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap_or((FOREVER, 0));
        let frame = viewers
            .iter()
            .enumerate()
            .filter(|(_, v)| v.sending.is_none() && v.due < v.seat.leave.min(sc.secs) * SEC)
            .map(|(i, v)| (v.due, i))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap_or((FOREVER, 0));
        if frame.0 == FOREVER && packet.0 == FOREVER {
            break;
        }

        if packet.0 <= mail.0 && packet.0 <= frame.0 {
            let v = &mut viewers[packet.1];
            let mut s = v.sending.take().expect("the packet's frame");
            let rates = &sc.paths[v.seat.path];
            if let Some(out) = paths[v.seat.path].carry(sc, rates, &mut world.rng, packet.0) {
                let base = sc.round_trip_us / 2.0 + value(&sc.extra_delay_us, packet.0);
                let mut arrival = out + base + s.jitter_us;
                if sc.group_us > 0.0 {
                    arrival = (arrival / sc.group_us).ceil() * sc.group_us;
                }
                v.last_arrival = arrival.max(v.last_arrival);
                s.arrived.push((s.next, v.last_arrival));
                if let Some(report) = v.incomplete.take() {
                    world.post_report(packet.1, v, v.last_arrival, report);
                }
            }
            s.next += 1;
            if s.next == s.packets {
                world.finish(packet.1, v, s);
            } else {
                v.sending = Some(s);
            }
            continue;
        }

        if mail.0 <= frame.0 {
            let (now, at, content) = world.mail.swap_remove(mail.1);
            let v = &mut viewers[at];
            let facts: Vec<Fact> = match &content {
                Mail::Reports(reports) => reports.iter().map(Fact::Report).collect(),
                Mail::HandIn(hand_in) => vec![Fact::HandIn(hand_in)],
                Mail::Picture(picture) => vec![Fact::Picture(picture)],
            };
            for fact in facts {
                let Some(d) = host.step(v.id, now, fact) else {
                    continue;
                };
                if let Fact::Report(r) = fact {
                    if let Some(row) = v.rows.iter_mut().rev().find(|x| x.index == r.index) {
                        row.sample = d.sample.or(row.sample);
                        row.trouble |= d.trouble;
                    }
                }
                if !v.video && !d.hold_video {
                    let start = v.seat.phase.map_or(now, |p| ((now / t - p).ceil() + p) * t);
                    (v.video, v.due, v.cadence) = (true, start, start);
                }
            }
            continue;
        }

        let v = &mut viewers[frame.1];
        let now = v.due;
        let train = !v.joined;
        if train {
            let cfg = Config {
                address: v.seat.address,
                interval_us: t,
                least: sc.lower_mbps * MBIT * t,
                upper: sc.upper_mbps * MBIT * t,
                opening: 20.0f64.min(sc.upper_mbps) * MBIT * t,
                stamp_error_us: sc.stamp_error_us,
                fixed: v.seat.fixed_mbps.map(|m| m * MBIT * t),
                port: None,
            };
            host.join(v.id, cfg, now);
            v.joined = true;
        } else if !v.video {
            (v.video, v.cadence) = (true, now);
        }
        let decision = host.step(v.id, now, Fact::Next);
        let decision = decision.expect("the session joined");

        let key = !train && v.asked_us.is_some_and(|asked| now >= asked);
        if key {
            v.asked_us = None;
        }
        let applied = decision.target.min(sc.applied_mbps * MBIT * t);
        let packets = if train {
            TRAIN_PACKETS
        } else {
            let m = if key || sc.keyframe_every > 0 && v.index.is_multiple_of(sc.keyframe_every) {
                6.0
            } else if sc.double_every > 0 && v.index.is_multiple_of(sc.double_every) {
                2.0
            } else if span(&sc.calm, now).is_some() {
                0.05
            } else {
                (sc.sigma * world.rng.normal()).exp().clamp(0.5, 2.0)
            };
            let content = span(&sc.content, now).map_or(f64::INFINITY, |s| s.1 * MBIT * t);
            (applied.min(content) * m * v.seat.fill / PACKET)
                .round()
                .max(1.0) as u32
        };
        let pace = decision.pace.filter(|_| !train).unwrap_or(UNPACED);
        let stages = sc.measured.as_ref().filter(|_| !train);
        let measured = stages.map(|stages| &stages.encoder);
        let mut skipped = 0.0;
        if let Some(m) = measured {
            // A full encoder keeps the host waiting, and the host goes on with the newest tick.
            v.encoding.retain(|out| *out > v.cadence);
            let first_out = v.encoding.len().checked_sub(m.takes).map(|i| v.encoding[i]);
            v.encoder_freed = first_out.unwrap_or(v.cadence);
            skipped = ((v.encoder_freed - v.cadence) / t).floor();
            v.cadence += skipped * t;
        }
        let ready = if train {
            now
        } else if measured.is_some() {
            v.cadence
        } else {
            v.cadence.max(now.min(v.cadence + t))
        };
        let bytes = f64::from(packets) * PACKET;
        let work = sc.encode_floor_us + sc.encode_us_per_kb * bytes / 1e3;
        let work = work.max(value(&sc.encode_least_us, ready));
        let work = work + sc.encode_knee.1 * (bytes / 1e3 - sc.encode_knee.0).max(0.0);
        let work_us = work * world.rng.five_percent() + value(&sc.encoder_hitch_us, ready);
        let done = v.encoder_free.max(ready) + work_us;
        let measured = measured.map(|m| {
            let into = v.encoder_freed.max(ready);
            let work = m.draw_us(&mut world.rng, bytes, ready);
            let done = m.out_us(bytes, into, &v.encoding, work);
            v.encoding.push_back(done);
            // What the usual time leaves of the way through: the timeline runs without it.
            (into, done, ready.max(done - m.quantile_us(bytes, 0.5)))
        });
        let (into, done) = match sc.encoder_latency_us {
            _ if let Some((into, done, _)) = measured => (into, done),
            _ if sc.encoder_pair => {
                let into = v.encoder_freed.max(ready);
                (into, v.encoder_free.max(into + work_us))
            }
            0.0 if sc.encoder_slots > 1 => (v.encoder_freed.max(ready), done),
            0.0 => (v.encoder_free.max(ready), done),
            latency_us => (ready, done.max(ready + latency_us)),
        };
        let encode_stay_us = done - into;
        let encode_us = match sc.encoder_pair {
            true => encode_stay_us,
            false => done - into.max(v.encoder_free),
        };
        let encode_us = encode_us.max(value(&sc.encode_told_us, ready));
        let encode_wait_us = into - ready;
        v.encoder_freed = std::mem::replace(&mut v.encoder_free, done);
        // A frame leaves as much later as the ones before it kept it from the encoder's work.
        let out = if train {
            now
        } else if let Some((_, _, out)) = measured {
            out
        } else {
            done - work_us.max(sc.encoder_latency_us)
        };
        let shared = (1..).zip(&free).filter(|f| host.one_path(f.0, v.id));
        let start = shared.map(|f| *f.1).fold(now.max(out), f64::max);
        let parts = sc.runs.0.min(packets);
        let mut runs: Vec<Run> = vec![];
        for k in 0..parts {
            let gap = sc.runs.1 / f64::from((parts - 1).max(1));
            let end = runs.last().map_or(start, |r| r.start_us + r.bytes / r.pace);
            runs.push(Run {
                start_us: end.max(start + f64::from(k) * gap),
                bytes: f64::from(packets * (k + 1) / parts - packets * k / parts) * PACKET,
                pace,
            });
        }
        free[frame.1] = runs.last().map_or(start, |r| r.start_us + r.bytes / r.pace);
        // Frames missed in a stall are ready together at its end.
        let stall = |c: f64| {
            let hit = sc.stalls.iter().find(|s| c >= s.0 * SEC && c < s.1 * SEC);
            hit.map_or(c, |s| s.1 * SEC)
        };
        let due_us = stall(v.cadence).max(v.held_until).max(out);
        if out > now {
            v.held_until = free[frame.1];
        }
        let repeat = sc.repeat_every > 0 && v.index.is_multiple_of(sc.repeat_every);
        let sent = Sent {
            index: v.index,
            runs,
            queued: !train && start > due_us + 1.0,
            packets,
            encode_wait_us: Some(encode_wait_us).filter(|_| !repeat),
            encode_us: Some(encode_us).filter(|_| !repeat),
            encode_stay_us: Some(encode_stay_us).filter(|stay| !repeat && *stay > encode_us),
            encoder_rate: Some(applied / t),
        };
        host.step(v.id, now, Fact::Sent(&sent));
        if train {
            v.due = now + TRAIN_WAIT_US;
        } else {
            v.rows.push(Row {
                t: now,
                index: v.index,
                bytes,
                trouble: decision.trouble,
                decision,
                arrive_us: f64::NAN,
                lost: bytes,
                decode_us: None,
                picture_us: None,
                encoder_us: match sc.encoder_pair {
                    true => done - ready,
                    false => encode_stay_us,
                },
                sample: None,
                late_us: None,
                skipped: skipped as u32,
                flushed: false,
            });
            let calm = span(&sc.calm, v.cadence).is_some();
            let part = span(&sc.fps_part, v.cadence).map_or(1.0, |s| s.1);
            v.cadence += t / part * if calm { f64::from(sc.calm_every) } else { 1.0 };
            v.due = stall(v.cadence).max(free[frame.1]);
        }
        let jitter_us = sc.jitter_us * world.rng.unit();
        v.sending = Some(Sending {
            sent,
            packets,
            next: 0,
            jitter_us,
            made_us: ready,
            key,
            arrived: vec![],
        });
        v.index += 1;
        if v.due >= v.seat.leave * SEC {
            host.leave(v.id);
        }
    }
    let rows: Vec<Vec<Row>> = viewers.into_iter().map(|v| v.rows).collect();
    write(sc, &rows);
    rows
}

fn quantile(values: impl Iterator<Item = f64>, p: f64) -> f64 {
    let mut v: Vec<f64> = values.filter(|x| x.is_finite()).collect();
    v.sort_by(f64::total_cmp);
    let at = (p * v.len().saturating_sub(1) as f64).round() as usize;
    v.get(at).copied().unwrap_or(f64::NAN)
}

fn mbps(row: &Row) -> f64 {
    row.decision.rate_bps / 1e6
}

/// Rows between two seconds of a timeline.
fn between(rows: &[Row], from: f64, to: f64) -> &[Row] {
    let start = rows.partition_point(|r| r.t < from * SEC);
    let end = rows.partition_point(|r| r.t < to * SEC);
    &rows[start..end]
}

/// Median rate over the last half of a stretch, Mbit/s.
pub(super) fn settled(rows: &[Row]) -> f64 {
    quantile(rows[rows.len() / 2..].iter().map(mbps), 0.5)
}

/// Seconds until the rate stays within 15 % of where it settles, as medians of nine frames.
fn settles_after(rows: &[Row]) -> f64 {
    let rate = settled(rows);
    let rates: Vec<f64> = rows.iter().map(mbps).collect();
    let off = rates
        .windows(9)
        .rposition(|w| (quantile(w.iter().copied(), 0.5) / rate - 1.0).abs() > 0.15);
    off.map_or(0.0, |i| {
        (rows[(i + 9).min(rows.len() - 1)].t - rows[0].t) / SEC
    })
}

/// Part of the time from a second on in which the rate is over 15 % from where it settles.
fn off_the_settled(rows: &[Row]) -> f64 {
    let rate = settled(rows);
    let off = |d: &Decision| !near(d.rate_bps / 1e6, rate, 0.15);
    share_of(between(rows, 1.0, 30.0), off)
}

/// Part of the frames that arrive later than one interval after they left.
fn late(sc: &Scenario, rows: &[Row]) -> f64 {
    let late = |r: &&Row| r.arrive_us > SEC / sc.fps;
    rows.iter().filter(late).count() as f64 / rows.len() as f64
}

fn lossy(rows: &[Row]) -> f64 {
    rows.iter().filter(|r| r.lost >= 1.0).count() as f64 / rows.len() as f64
}

fn falls(rows: &[Row], of: fn(&Decision) -> f64) -> usize {
    rows.windows(2)
        .filter(|w| of(&w[1].decision) < 0.95 * of(&w[0].decision))
        .count()
}

/// Median rate between two seconds, Mbit/s.
fn rates(rows: &[Row], from: f64, to: f64) -> f64 {
    quantile(between(rows, from, to).iter().map(mbps), 0.5)
}

/// Lowest rate between two seconds, Mbit/s.
fn lowest(rows: &[Row], from: f64, to: f64) -> f64 {
    between(rows, from, to)
        .iter()
        .map(mbps)
        .fold(FOREVER, f64::min)
}

fn summary(sc: &Scenario, rows: &[Row]) -> String {
    let mut out = String::new();
    let start = rows[0].t / SEC;
    let mut edges = vec![start];
    edges.extend(sc.phases.iter().filter(|p| **p > start));
    edges.push(sc.secs);
    let t = SEC / sc.fps;
    for e in edges.windows(2) {
        let part = between(rows, e[0], e[1]);
        if part.is_empty() {
            continue;
        }
        let half = &part[part.len() / 2..];
        let rate = |p| quantile(half.iter().map(mbps), p);
        let arrive = |p| quantile(part.iter().map(|r| r.arrive_us / t), p);
        let count = |f: &dyn Fn(&Row) -> bool| part.iter().filter(|r| f(r)).count();
        let carried: f64 = half.iter().map(|r| r.bytes - r.lost).sum();
        let stages: Vec<String> = [
            Stage::Link,
            Stage::Encoder,
            Stage::Decoder,
            Stage::Mode,
            Stage::Fixed,
        ]
        .iter()
        .map(|s| (s, count(&|r| r.decision.stage == *s)))
        .filter(|s| s.1 > 0)
        .map(|s| format!("{:?} {}%", s.0, 100 * s.1 / part.len()))
        .collect();
        let _ = writeln!(
            out,
            "{:.1}-{:.1}s rate {:.2} p10 {:.2} p90 {:.2} arrived {:.2} lowest {:.2} after {:.2} | \
             arrival p50 {:.2} p99 {:.2} late {:.1}% | lossy {} of {} | decode {:.2} ms picture p99 \
             {:.1} ms | falls {} asked {} | trouble {} holding {}% | {}",
            e[0],
            e[1],
            settled(part),
            rate(0.1),
            rate(0.9),
            carried * 8.0 / (half.len() as f64 * t),
            lowest(part, e[0].max(2.0), e[1]),
            settles_after(part),
            arrive(0.5),
            arrive(0.99),
            100.0 * late(sc, part),
            count(&|r| r.lost >= 1.0),
            part.len(),
            quantile(part.iter().filter_map(|r| r.decode_us), 0.5) / 1e3,
            quantile(part.iter().filter_map(|r| r.picture_us), 0.99) / 1e3,
            falls(part, |d| d.budget),
            falls(part, |d| d.target),
            count(&|r| r.trouble),
            100 * count(&|r| r.decision.factor == 1.0) / part.len(),
            stages.join(", "),
        );
    }
    out
}

/// Writes the CSV and the summary of each session when the folder is named.
fn write(sc: &Scenario, sessions: &[Vec<Row>]) {
    let dir = std::env::var_os("PUNKTFUNK_ABR_TIMELINE_DIR");
    for (i, rows) in sessions.iter().enumerate() {
        let id = if i == 0 {
            sc.id.to_owned()
        } else {
            format!("{}-session{}", sc.id, i + 1)
        };
        let text = summary(sc, rows);
        println!("{id}\n{text}");
        let Some(dir) = &dir else { continue };
        let mut csv = String::from(
            "t_s,index,bytes,budget,asked,rate_mbps,pace_mbps,factor,cost_mbps,sample_mbps,\
             arrival_share,encoder_us,decode_us,picture_us,lost_bytes,trouble,stage,reason,\
             late_us,skipped,flushed\n",
        );
        let or_empty = |x: Option<f64>| x.map_or(String::new(), |x| format!("{x:.2}"));
        for r in rows {
            let d = &r.decision;
            let _ = writeln!(
                csv,
                "{:.5},{},{:.0},{:.0},{:.0},{:.3},{},{},{},{},{:.3},{:.0},{},{},{:.0},{},{:?},{:?},{},{},{}",
                r.t / SEC,
                r.index,
                r.bytes,
                d.budget,
                d.target,
                mbps(r),
                or_empty(d.pace.map(|p| p / MBIT)),
                d.factor,
                or_empty(d.cost.map(|c| 1.0 / c / MBIT)),
                or_empty(r.sample.map(|c| 1.0 / c / MBIT)),
                r.arrive_us * sc.fps / SEC,
                r.encoder_us,
                or_empty(r.decode_us),
                or_empty(r.picture_us),
                r.lost,
                u8::from(r.trouble),
                d.stage,
                d.why,
                or_empty(r.late_us),
                r.skipped,
                u8::from(r.flushed),
            );
        }
        let dir = std::path::Path::new(dir);
        std::fs::write(dir.join(format!("{id}.csv")), csv).expect("write timeline");
        std::fs::write(dir.join(format!("{id}.txt")), text).expect("write summary");
    }
}

const P720: f64 = 41.5;
const P1080: f64 = 93.3;
const P1440_240: f64 = 663.6;
const P1440W_175: f64 = 650.2;
pub(super) const P2160: f64 = 373.0;
const P2160_120: f64 = 746.0;
const FOREVER: f64 = f64::INFINITY;

/// Rate at which the default decoder takes a whole interval for a frame.
fn default_decoder_mbps(fps: f64) -> f64 {
    (SEC / fps - 3e3) / 10.0 * 1e3 * fps / SEC / MBIT
}

fn near(value: f64, want: f64, off: f64) -> bool {
    (value / want - 1.0).abs() <= off
}

/// A frame of exactly the budget where the link binds: its worst send time, as a share of `T`.
fn worst_send_share(sc: &Scenario, rows: &[Row]) -> f64 {
    rows.iter()
        .filter(|r| r.decision.stage == Stage::Link)
        .filter_map(|r| Some(r.decision.budget / r.decision.pace? * sc.fps / SEC))
        .fold(0.0, f64::max)
}

/// A decoder whose time does not depend on size, so that only the link can bind.
fn instant_decoder(mut sc: Scenario) -> Scenario {
    sc.decode_floor_us = 1e3;
    sc.decode_us_per_kb = 0.0;
    sc
}

fn t1() -> Scenario {
    scenario("T1", 60.0, P1080, 10.0)
}

#[test]
fn t1_slow_start_settles_within_a_second() {
    let rows = &run(&t1())[0];
    let rate = settled(rows);
    assert!(near(rate, 7.0, 0.15), "{rate}");
    assert!(settles_after(rows) < 1.0);
}

#[test]
fn t1_frames_arrive_within_the_interval() {
    let sc = t1();
    let rows = &run(&sc)[0];
    assert!(late(&sc, between(rows, 2.0, 30.0)) < 0.02);
}

/// While holding, a full frame leaves in 0.7 of `T`; while probing, in 0.56.
#[test]
fn t1_send_time_stays_within_its_share() {
    let sc = t1();
    let share = worst_send_share(&sc, between(&run(&sc)[0], 1.0, 30.0));
    assert!(share <= 0.705, "{share}");
}

#[test]
fn t2_fast_start_settles_within_a_second() {
    let mut sc = scenario("T2", 60.0, P2160, 1000.0);
    sc.depth_us = 5e3;
    sc.round_trip_us = 2e3;
    let rows = &run(&sc)[0];
    let rate = settled(rows);
    assert!(near(rate, P2160, 0.15), "{rate}");
    let after = settles_after(rows);
    assert!(after < 1.0, "{after}");
}

pub(super) fn t10(id: &'static str, fps: f64, upper: f64) -> Scenario {
    let mut sc = scenario(id, fps, upper, 1000.0);
    sc.decode_floor_us = 4e3;
    sc.decode_us_per_kb = 30.0;
    sc
}

/// Growth of decode time at the budget over the last half, as a share of the interval.
fn decode_growth(sc: &Scenario, rows: &[Row]) -> f64 {
    let half = rows[rows.len() / 2..].iter();
    quantile(half.map(|r| r.decision.budget), 0.5) / 1e3 * sc.decode_us_per_kb * sc.fps / SEC
}

/// Longest wait from a complete frame to its picture, in intervals, over a stretch.
fn worst_picture(sc: &Scenario, rows: &[Row]) -> f64 {
    let waits = rows.iter().filter_map(|r| r.picture_us);
    waits.fold(0.0, f64::max) * sc.fps / SEC
}

fn decoder_binds(sc: &Scenario) {
    let rows = &run(sc)[0];
    let time = sc.decode_floor_us * sc.fps / SEC + decode_growth(sc, rows);
    assert!((0.6..1.0).contains(&time), "{time}");
    let picture = worst_picture(sc, between(rows, 2.0, 30.0));
    println!("{}: {time:.2} of an interval, latest {picture:.1}", sc.id);
    assert!(picture < 20.0, "{picture}");
}

#[test]
fn t10_decoder_binds_at_60_hz() {
    decoder_binds(&t10("T10-60", 60.0, P2160));
}

#[test]
fn t10_decoder_binds_at_120_hz() {
    decoder_binds(&t10("T10-120", 120.0, P2160_120));
}

/// A decoder that takes frames in at once shows no wait before it.
#[test]
fn deep_decoder_binds() {
    let mut sc = t10("X-deep-decoder", 120.0, P2160_120);
    sc.decoder_slots = 64;
    decoder_binds(&sc);
}

#[test]
fn t3_first_frames_after_calm_follow_the_path() {
    let mut sc = scenario("T3", 60.0, P1080, 50.0);
    sc.paths[0].push((10.0, FOREVER, 20.0));
    sc.calm = vec![(10.0, 15.0, 0.0)];
    sc.phases = vec![10.0, 15.0];
    let rows = &run(&sc)[0];
    let count = between(rows, 15.0, 15.5)
        .iter()
        .filter(|r| r.arrive_us > SEC / 60.0)
        .count();
    let rate = rates(rows, 20.0, 30.0);
    assert!(near(rate, 14.0, 0.15), "{rate}");
    assert!(count <= 4, "{count} late frames");
}

#[test]
fn t5_host_stall_cuts_nothing() {
    let mut sc = scenario("T5", 60.0, P720, 245.0);
    sc.stalls = vec![(10.0, 10.205, 0.0), (20.0, 20.605, 0.0)];
    sc.phases = vec![10.0, 20.0];
    let rows = &run(&sc)[0];
    let before = rates(rows, 5.0, 10.0);
    let after = lowest(rows, 10.0, 30.0);
    assert!(after >= 0.95 * before, "{before} to {after}");
}

#[test]
fn t8_policer_sets_the_rate() {
    let mut sc = scenario("T8", 60.0, P1080, 1000.0);
    sc.policer = Some((20.0, 25e3));
    let rows = &run(&sc)[0];
    let rate = settled(rows);
    let share = lossy(between(rows, 5.0, 30.0));
    assert!((10.0..=20.0).contains(&rate), "{rate}");
    assert!(share < 0.05, "{share}");
}

fn t11(id: &'static str) -> Scenario {
    let mut sc = scenario(id, 120.0, P2160_120, 1000.0);
    sc.depth_us = 1e3;
    sc
}

#[test]
fn t11_short_queue_with_the_default_decoder() {
    decoder_binds(&t11("T11"));
}

#[test]
fn t11_short_queue_keeps_the_rate_and_stops_losing() {
    let sc = instant_decoder(t11("T11-link"));
    let rows = &run(&sc)[0];
    let share = lossy(between(rows, 5.0, 30.0));
    assert!(near(settled(rows), 700.0, 0.15), "{}", settled(rows));
    assert!(share < 0.01, "{share}");
}

fn t9(id: &'static str, upper: f64) -> Scenario {
    let mut sc = scenario(id, 60.0, upper, 245.0);
    sc.group_us = 4e3;
    sc
}

#[test]
fn t9_grouped_release_carries_1080p() {
    let rows = &run(&t9("T9-1080", P1080))[0];
    assert!(settled(rows) > 0.9 * P1080, "{}", settled(rows));
}

/// A frame that leaves in four runs carries what one that leaves whole does.
fn h2(whole: &'static str, sliced: &'static str, upper: f64) {
    let rate = settled(&run(&t9(whole, upper))[0]);
    let mut sc = t9(sliced, upper);
    sc.runs = (4, 3.3e3);
    let in_runs = settled(&run(&sc)[0]);
    assert!(near(in_runs, rate, 0.1), "{rate} whole, {in_runs} sliced");
}

#[test]
fn h2_grouped_release_of_a_sliced_1080p_frame() {
    h2("H2-1080-whole", "H2-1080-sliced", P1080);
}

#[test]
fn h2_grouped_release_of_a_sliced_2160p_frame() {
    h2("H2-2160-whole", "H2-2160-sliced", P2160);
}

/// Slices that leave without a pause between them wait on a slow link as one burst. At 120 fps the
/// slices of an 8 ms encode leave no time for the last one, so the host is late there.
#[test]
fn h2_a_sliced_2160p_frame_on_a_wired_link() {
    for (id, fps, encode_us) in [
        ("H2-wired-60-3.3", 60.0, 3.3e3),
        ("H2-wired-60-5", 60.0, 5e3),
        ("H2-wired-60-8", 60.0, 8e3),
        ("H2-wired-120-3.3", 120.0, 3.3e3),
        ("H2-wired-120-5", 120.0, 5e3),
    ] {
        let mut sc = scenario("H2-wired-whole", fps, P2160, 245.0);
        let whole = settled(&run(&sc)[0]);
        (sc.id, sc.runs) = (id, (4, encode_us));
        let rows = &run(&sc)[0];
        let (rate, low) = (settled(rows), lowest(rows, 2.0, 30.0));
        println!("{id}: {rate:.0} Mbit/s, lowest {low:.0}, whole {whole:.0}");
        assert!(near(rate, whole, 0.1), "{whole} whole, {rate} sliced");
    }
}

/// Slices of a 6.5 ms encode at 120 fps, and packets released once in `part` of a pause between
/// them. Returns the lowest rate and the settled one.
fn h2_short(id: &'static str, part: f64) -> (f64, f64) {
    let mut sc = scenario(id, 120.0, P1080, 245.0);
    sc.runs = (4, 6.5e3);
    sc.group_us = part * sc.runs.1 / 3.0;
    let rows = &run(&sc)[0];
    let rate = (lowest(rows, 2.0, 30.0), settled(rows));
    println!("{id}: {:.0} Mbit/s, lowest {:.0}", rate.1, rate.0);
    rate
}

/// The whole first slice often comes in one read.
#[test]
fn h2_a_first_slice_read_at_once_is_no_queue() {
    let (_, rate) = h2_short("H2-first-slice", 0.9);
    assert!(rate > 0.9 * P1080, "{rate}");
}

/// One release late on the last slice costs a dip, and the rate comes back.
#[test]
fn h2_a_release_gap_inside_the_hosts_pauses_settles() {
    for (id, part) in [("H2-short-gap-0.3", 0.3), ("H2-short-gap-0.6", 0.6)] {
        let (low, rate) = h2_short(id, part);
        assert!(
            rate > 0.9 * P1080 && low > 0.6 * P1080,
            "{id}: {low} to {rate}"
        );
    }
}

#[test]
#[ignore = "a stretch shorter than one release period stays unseen"]
fn t9_grouped_release_settles() {
    let sc = t9("T9-2160", P2160);
    let rows = &run(&sc)[0];
    let rate = settled(rows);
    assert!(near(rate, 171.5, 0.2), "{rate}");
    assert!(late(&sc, between(rows, 2.0, 30.0)) < 0.1);
}

#[test]
fn t7_keyframe_leaves_no_lasting_cut() {
    let mut sc = scenario("T7", 60.0, P1080, 20.0);
    sc.keyframe_every = 600;
    let rows = &run(&sc)[0];
    let before = rates(rows, 5.0, 10.0);
    let after = lowest(rows, 10.0, 12.0);
    assert!(after >= 0.9 * before, "{before} to {after}");
}

#[test]
fn t15_equal_frames_keep_up_without_a_line() {
    let mut sc = scenario("T15", 60.0, P1080, 1000.0);
    sc.sigma = 0.0;
    sc.decode_floor_us = 4e3;
    sc.decode_us_per_kb = 30.0;
    let picture = worst_picture(&sc, &run(&sc)[0]);
    assert!(picture < 0.8, "{picture}");
}

pub(super) fn t4() -> Scenario {
    let mut sc = scenario("T4", 60.0, P1080, 100.0);
    for from in [6.0, 14.0, 22.0] {
        sc.paths[0].push((from, from + 4.0, 40.0));
    }
    sc.phases = vec![6.0, 10.0, 14.0, 18.0, 22.0, 26.0];
    sc
}

#[test]
fn t4_follows_a_dip_down_within_a_few_frames() {
    let rows = &run(&t4())[0];
    for from in [6.0, 14.0, 22.0] {
        let rate = rates(rows, from + 0.15, from + 0.3);
        assert!(rate <= 1.1 * 28.0, "{from}: {rate}");
        let least = lowest(rows, from, from + 4.0);
        assert!(least >= 0.5 * 28.0, "{from}: {least}");
    }
}

#[test]
fn t4_returns_from_a_dip_within_a_second() {
    let rows = &run(&t4())[0];
    for from in [10.0, 18.0, 26.0] {
        let rate = rates(rows, from + 1.0, from + 1.2);
        assert!(rate >= 0.9 * 70.0, "{from}: {rate}");
    }
}

#[test]
fn t6_two_sessions_split_evenly() {
    let mut sc = scenario("T6", 60.0, P1080, 18.0);
    sc.secs = 40.0;
    sc.seats.push(Seat {
        join: 10.0,
        leave: 30.0,
        ..SEAT
    });
    sc.phases = vec![10.0, 30.0];
    let sessions = run(&sc);
    let first = rates(&sessions[0], 15.0, 30.0);
    let second = rates(&sessions[1], 15.0, 30.0);
    assert!(near(first, second, 0.1), "{first} and {second}");
    assert!(near(first + second, 12.6, 0.15), "{first} and {second}");
    let alone = rates(&sessions[0], 32.0, 40.0);
    assert!(near(alone, 12.6, 0.15), "{alone}");
}

/// Three short pauses in a row push two sessions on 12 Mbit/s down to three packets a frame. Each
/// then holds the link for 0.7 of `T` by a cost far above the true one.
fn t18(id: &'static str, fixed: [Option<f64>; 2]) -> [f64; 2] {
    let mut sc = scenario(id, 60.0, P1080, 12.0);
    sc.seats = fixed.map(|fixed_mbps| Seat { fixed_mbps, ..SEAT }).into();
    sc.pauses = [10.0, 10.2, 10.4].map(|at| (at, at + 0.06, 0.0)).into();
    sc.phases = vec![10.0, 12.0];
    let sessions = run(&sc);
    [0, 1].map(|i| rates(&sessions[i], 12.0, 30.0))
}

#[test]
fn t18_two_sessions_leave_the_smallest_frames_again() {
    let [first, second] = t18("T18", [None, None]);
    let sum = first + second;
    assert!(near(first, second, 0.2), "{first} and {second}");
    assert!((7.2..=9.0).contains(&sum), "{first} and {second}");
}

#[test]
fn t18_automatic_takes_what_a_fixed_rate_leaves() {
    let [fixed, auto] = t18("T18-fixed", [Some(3.0), None]);
    assert!(near(fixed, 3.0, 1e-6), "{fixed}");
    assert!(near(auto, 5.4, 0.2), "{auto}");
}

/// The calm session makes a twentieth of what it is asked for, one packet a frame.
#[test]
fn t18_automatic_takes_what_a_calm_session_leaves() {
    let mut sc = scenario("T18-calm", 60.0, P1080, 12.0);
    sc.seats = vec![Seat { fill: 0.05, ..SEAT }, SEAT];
    let busy = settled(&run(&sc)[1]);
    assert!(near(busy, 7.8, 0.15), "{busy}");
}

/// The link of two sessions falls from 20 to 8 Mbit/s, so a queue does build.
#[test]
fn t18_a_queue_two_sessions_build_is_cut() {
    let mut sc = scenario("T18-fall", 60.0, P1080, 20.0);
    sc.seats = vec![SEAT; 2];
    sc.paths[0].push((10.0, FOREVER, 8.0));
    sc.phases = vec![10.0];
    for rows in run(&sc) {
        assert!(between(&rows, 10.0, 10.3).iter().any(|r| r.trouble));
        let rate = rates(&rows, 10.3, 12.0);
        assert!(rate <= 1.1 * 2.8, "{rate}");
        let after = rates(&rows, 15.0, 30.0);
        assert!(near(after, 2.8, 0.15), "{after}");
        assert!(late(&sc, between(&rows, 12.0, 30.0)) < 0.05);
    }
}

#[test]
#[ignore = "several lost reports in a row count as silence"]
fn t12_lost_reports_change_little() {
    let mut sc = t1();
    sc.id = "T12-loss";
    sc.report_loss = 0.3;
    let rows = &run(&sc)[0];
    assert!(near(settled(rows), 7.0, 0.15), "{}", settled(rows));
    let least = lowest(rows, 2.0, 30.0);
    assert!(least > 5.0, "{least}");
}

#[test]
fn t12_blackout_leaves_no_lasting_cut() {
    let mut sc = t1();
    sc.id = "T12-blackout";
    sc.blackout = vec![(10.0, 10.3, 0.0)];
    sc.phases = vec![10.0];
    let rows = &run(&sc)[0];
    let rate = rates(rows, 11.3, 12.3);
    assert!(near(rate, rates(rows, 5.0, 10.0), 0.15), "{rate}");
}

#[test]
fn t12_long_round_trip_settles() {
    let mut sc = t1();
    sc.id = "T12-rtt200";
    sc.round_trip_us = 200e3;
    let rows = &run(&sc)[0];
    assert!(near(settled(rows), 7.0, 0.15), "{}", settled(rows));
    assert!(settles_after(rows) < 1.0, "{}", settles_after(rows));
}

#[test]
fn t16_overshooting_encoder_keeps_the_rate() {
    let mut sc = scenario("T16", 60.0, P1080, 30.0);
    sc.sigma = 0.3;
    sc.double_every = 60;
    let rows = &run(&sc)[0];
    assert!(near(settled(rows), 21.0, 0.15), "{}", settled(rows));
}

fn t13(id: &'static str, fps: f64, upper: f64, path: f64) {
    let rows = &run(&scenario(id, fps, upper, path))[0];
    let rate = settled(rows);
    let off = off_the_settled(rows);
    let want = upper.min(0.7 * path);
    // Each cut and the steps up after it stay under what the decoder just keeps up with.
    let (want, off_by) = match default_decoder_mbps(fps) {
        decoder if decoder < want => (decoder, 0.3),
        _ => (want, 0.15),
    };
    println!("{id}: {rate:.0} Mbit/s, {off:.2} of the time off it");
    assert!(near(rate, want, off_by), "{rate}");
    assert!(off < if off_by > 0.2 { 0.6 } else { 0.05 }, "{off}");
}

#[test]
#[ignore = "three packets per frame are more than the link carries"]
fn t13_range_1_mbit() {
    t13("T13-1", 60.0, P1080, 1.0);
}

#[test]
fn t13_range_10_mbit() {
    t13("T13-10", 60.0, P1080, 10.0);
}

#[test]
fn t13_range_100_mbit() {
    t13("T13-100", 60.0, P1080, 100.0);
}

#[test]
fn t13_range_1000_mbit() {
    t13("T13-1000", 60.0, P1080, 1000.0);
}

#[test]
fn t13_range_5000_mbit() {
    t13("T13-5000", 60.0, P1080, 5000.0);
}

#[test]
fn t13_range_1000_mbit_at_2160p120() {
    t13("T13-1000-2160p120", 120.0, P2160_120, 1000.0);
}

#[test]
fn t13_range_5000_mbit_at_2160p120() {
    t13("T13-5000-2160p120", 120.0, P2160_120, 5000.0);
}

/// Constant traffic from 10 to 30 s, a greedy flow from 40 to 70 s.
fn t14(id: &'static str, constant: bool) -> Scenario {
    let mut sc = scenario(id, 60.0, P1080, 50.0);
    sc.secs = 80.0;
    if constant {
        sc.cross = vec![(10.0, 30.0, 25.0)];
    }
    sc.greedy = vec![(40.0, 70.0, 0.0)];
    sc.phases = vec![10.0, 30.0, 40.0, 50.0, 70.0];
    sc
}

#[test]
fn t14_makes_room_for_constant_traffic() {
    let rows = &run(&t14("T14", true))[0];
    let beside = rates(rows, 12.0, 30.0);
    let alone = rates(rows, 32.0, 40.0);
    assert!(near(beside, 17.5, 0.15), "{beside}");
    assert!(near(alone, 35.0, 0.15), "{alone}");
}

#[test]
#[ignore = "a queue another flow fills costs one cut per rise"]
fn n6_yields_to_a_greedy_flow_without_giving_up() {
    let rows = &run(&t14("N6", false))[0];
    let least = lowest(rows, 40.0, 70.0);
    let beside = rates(rows, 45.0, 70.0);
    let after = rates(rows, 72.0, 80.0);
    assert!(least > 2.0, "{least}");
    assert!(beside > 5.0, "{beside}");
    assert!(near(after, 35.0, 0.15), "{after}");
}

fn t17(id: &'static str, path: f64) -> f64 {
    let mut sc = scenario(id, 60.0, P2160, path);
    sc.stamp_error_us = 1e3;
    settled(&run(&sc)[0])
}

#[test]
fn t17_coarse_clock_on_300_mbit() {
    let rate = t17("T17-300", 300.0);
    assert!(near(rate, 210.0, 0.15), "{rate}");
}

#[test]
fn t17_coarse_clock_on_1000_mbit() {
    let rate = t17("T17-1000", 1000.0);
    assert!(near(rate, P2160, 0.15), "{rate}");
}

#[test]
fn loss_unrelated_to_the_burst_cuts_nothing() {
    let mut sc = scenario("X-random-loss", 60.0, P1080, 50.0);
    sc.loss = 0.04;
    let rate = settled(&run(&sc)[0]);
    assert!(near(rate, 35.0, 0.15), "{rate}");
}

/// One packet in a thousand is lost, on a path the stream does not fill.
#[test]
fn rare_loss_cuts_nothing() {
    let mut sc = scenario("X-rare-loss", 60.0, P1080, 100.0);
    sc.seats[0].fill = 0.5;
    sc.loss = 1e-3;
    let rows = &run(&sc)[0];
    let least = lowest(rows, 2.0, 30.0);
    assert!(least > 0.9 * 70.0, "{least}");
}

#[test]
fn rare_report_loss_cuts_nothing() {
    let mut sc = scenario("X-rare-report-loss", 60.0, P1080, 100.0);
    sc.report_loss = 0.01;
    let rows = &run(&sc)[0];
    let least = lowest(rows, 2.0, 30.0);
    assert!(least > 0.9 * 70.0, "{least}");
}

#[test]
#[ignore = "silence halves the rate once per half window while the queue fills"]
fn walk_away_from_the_access_point_is_followed() {
    let mut sc = scenario("X-walk", 60.0, P2160, 300.0);
    sc.paths[0].push((10.0, FOREVER, 20.0));
    sc.depth_us = 2e6;
    sc.phases = vec![10.0];
    let rows = &run(&sc)[0];
    let rate = rates(rows, 15.0, 30.0);
    let worst = between(rows, 10.0, 30.0).iter().map(|r| r.arrive_us);
    let worst = worst.fold(0.0, f64::max);
    assert!(near(rate, 14.0, 0.15), "{rate}");
    assert!(late(&sc, between(rows, 13.0, 30.0)) < 0.05);
    assert!(worst < 1e6, "{worst}");
}

#[test]
fn encoder_binds_under_a_whole_interval() {
    let mut sc = scenario("X-encoder", 60.0, P2160, 1000.0);
    sc.encode_us_per_kb = 20.0;
    let rows = &run(&sc)[0];
    let rate = settled(rows);
    assert!((0.7 * 328.0..=328.0).contains(&rate), "{rate}");
    assert_eq!(rows[rows.len() - 1].decision.stage, Stage::Encoder);
}

/// A stage that takes frames in while the ones before are inside: 2.5 intervals from in to out.
fn pipelined(
    id: &'static str,
    encoder: bool,
    floor_us: f64,
    us_per_kb: f64,
    path: f64,
) -> Scenario {
    let mut sc = instant_decoder(scenario(id, 60.0, P2160, path));
    let latency_us = 2.5 * SEC / sc.fps;
    if encoder {
        sc.encoder_latency_us = latency_us;
        (sc.encode_floor_us, sc.encode_us_per_kb) = (floor_us, us_per_kb);
    } else {
        sc.decoder_latency_us = latency_us;
        (sc.decode_floor_us, sc.decode_us_per_kb) = (floor_us, us_per_kb);
    }
    sc.decoder_slots = 64;
    sc
}

fn share_of(rows: &[Row], is: impl Fn(&Decision) -> bool) -> f64 {
    rows.iter().filter(|r| is(&r.decision)).count() as f64 / rows.len() as f64
}

/// The stage of a pipelined scenario, and what the line says of one that is too slow.
fn stage_of(encoder: bool) -> (Stage, Why) {
    match encoder {
        true => (Stage::Encoder, Why::EncoderSlow),
        false => (Stage::Decoder, Why::DecoderSlow),
    }
}

/// Every second the host stands still for four frames, which then leave together. The first of them
/// finds the stage empty.
fn with_gaps(mut sc: Scenario) -> Scenario {
    sc.stalls = (1..30)
        .map(|s| (s.into(), f64::from(s) + 0.07, 0.0))
        .collect();
    sc
}

/// Fast at every size.
fn h1_fast(sc: Scenario, encoder: bool) {
    let rows = &run(&sc)[0];
    let (stage, slow) = stage_of(encoder);
    assert_eq!(share_of(rows, |d| d.why == slow), 0.0);
    let binds = share_of(between(rows, 1.0, 30.0), |d| d.stage == stage);
    assert_eq!(binds, 0.0);
    assert!(near(settled(rows), 210.0, 0.1), "{}", settled(rows));
}

#[test]
fn h1_a_fast_pipelined_decoder_leaves_the_rate_to_the_link() {
    let sc = |id| pipelined(id, false, 1e3, 0.0, 300.0);
    h1_fast(sc("H1-fast-decoder"), false);
    h1_fast(with_gaps(sc("H1-fast-decoder-gaps")), false);
}

#[test]
fn h1_a_fast_pipelined_encoder_leaves_the_rate_to_the_link() {
    let sc = |id| pipelined(id, true, 1e3, 0.0, 300.0);
    h1_fast(sc("H1-fast-encoder"), true);
    h1_fast(with_gaps(sc("H1-fast-encoder-gaps")), true);
}

/// Its work passes one interval at 422 KB a frame, 203 Mbit/s. A frame stays inside for less than
/// `most` intervals.
fn h1_knee(sc: Scenario, encoder: bool, most: f64) {
    let id = sc.id;
    let rows = &run(&sc)[0];
    let (stage, slow) = stage_of(encoder);
    let late = between(rows, 5.0, 30.0);
    let inside = |r: &Row| match encoder {
        true => Some(r.encoder_us),
        false => r.picture_us,
    };
    let stay = |p| quantile(late.iter().filter_map(inside), p) * sc.fps / SEC;
    let (usual, worst) = (stay(0.9), stay(1.0));
    let rate = |p| quantile(late.iter().map(mbps), p);
    let named = share_of(late, |d| d.stage == stage);
    println!(
        "{id}: {:.0} Mbit/s, {:.0} to {:.0}, {usual:.1} to {worst:.1} intervals inside, named {named:.2}",
        settled(rows),
        rate(0.0),
        rate(1.0)
    );
    assert_eq!(share_of(rows, |d| d.why == slow), 0.0);
    assert!(
        (100.0..=203.0).contains(&settled(rows)),
        "{}",
        settled(rows)
    );
    assert!(worst < most, "{worst}");
    assert!(usual < 10.0, "{usual}");
    assert!(rate(0.0) >= 0.25 * rate(1.0), "{}", rate(0.0));
    assert!(named > 0.95, "{named}");
}

#[test]
fn h1_a_pipelined_decoder_that_falls_behind_is_answered() {
    let sc = |id| pipelined(id, false, 4e3, 30.0, 1000.0);
    h1_knee(sc("H1-knee-decoder"), false, 20.0);
    h1_knee(with_gaps(sc("H1-knee-decoder-gaps")), false, 25.0);
}

#[test]
fn h1_a_pipelined_encoder_that_falls_behind_is_answered() {
    let sc = |id| pipelined(id, true, 4e3, 30.0, 1000.0);
    h1_knee(sc("H1-knee-encoder"), true, 12.0);
    h1_knee(with_gaps(sc("H1-knee-encoder-gaps")), true, 12.0);
}

/// The Windows driver takes a second frame in while it encodes the first. It holds the rate the
/// host's own encoder does at the same speed.
#[test]
fn h1_a_driver_that_limits_binds() {
    let mut sc = instant_decoder(scenario("H1-own-encoder", 60.0, P2160, 1000.0));
    (sc.encode_floor_us, sc.encode_us_per_kb) = (4e3, 30.0);
    let own = settled(&run(&sc)[0]);
    (sc.id, sc.encoder_slots) = ("H1-driver", 2);
    let rows = &run(&sc)[0];
    let late = between(rows, 5.0, 30.0);
    let rate = |p| quantile(late.iter().map(mbps), p);
    let named = share_of(late, |d| d.stage == Stage::Encoder);
    println!(
        "H1-driver: {own:.0} own, {:.0} driver, {:.0} to {:.0}, named {named:.2}",
        settled(rows),
        rate(0.0),
        rate(1.0)
    );
    assert!(near(settled(rows), own, 0.1), "{own} and {}", settled(rows));
    assert!(
        rate(0.0) >= 0.3 * rate(1.0),
        "{} to {}",
        rate(0.0),
        rate(1.0)
    );
    assert!(named > 0.95, "{named}");
}

/// One frame at a time, and `floor` intervals for the smallest ones. Returns the part of the time
/// in which the stage is named too slow, and the part in which it limits the size.
fn h1_slow(id: &'static str, encoder: bool, floor: f64) -> (f64, f64) {
    let mut sc = pipelined(id, encoder, floor * SEC / 60.0, 5.0, 100.0);
    (sc.encoder_latency_us, sc.decoder_latency_us) = (f64::from(encoder), 0.0);
    sc.calm = vec![(0.0, 1.0, 0.0)];
    sc.secs = 10.0;
    let rows = &run(&sc)[0];
    let (stage, slow) = stage_of(encoder);
    let late = between(rows, 3.0, 10.0);
    let named = share_of(late, |d| d.why == slow);
    let binds = share_of(late, |d| d.stage == stage);
    println!("{id}: {:.0} Mbit/s, named {named:.2}", settled(rows));
    (named, binds)
}

/// 0.9 of an interval for a frame of any size: no size helps, and every frame leaves in time.
#[test]
fn h1_a_stage_close_to_the_interval_is_not_named() {
    for (id, encoder) in [("H1-slow-decoder", false), ("H1-slow-encoder", true)] {
        assert_eq!(h1_slow(id, encoder, 0.9), (0.0, 0.0), "{id}");
    }
}

#[test]
fn h1_a_decoder_that_never_catches_up_says_so() {
    let (named, _) = h1_slow("H1-slower-decoder", false, 1.2);
    assert!(named > 0.95, "{named}");
}

#[test]
fn h1_an_encoder_that_never_catches_up_says_so() {
    let (named, _) = h1_slow("H1-slower-encoder", true, 1.2);
    assert!(named > 0.95, "{named}");
}

/// A codec that needs 62 Mbit/s of this mode, on a link that dips under it.
#[test]
fn h3_the_rate_stays_over_the_codecs_floor() {
    let mut sc = scenario("H3", 60.0, 200.0, 245.0);
    sc.lower_mbps = 62.0;
    sc.paths[0].push((10.0, 20.0, 50.0));
    sc.phases = vec![10.0, 20.0];
    let rows = &run(&sc)[0];
    let dip = between(rows, 12.0, 20.0);
    let named = share_of(dip, |d| d.why == Why::LinkTooSlow);
    let least = rows
        .iter()
        .map(|r| r.decision.rate_bps / 1e6)
        .fold(f64::MAX, f64::min);
    let after = rates(rows, 25.0, 30.0);
    println!("H3: {least:.1} at the least, named {named:.2}, {after:.0} after");
    assert!(least >= 61.9, "{least}");
    assert!(named > 0.9, "{named}");
    assert!(near(after, 0.7 * 245.0, 0.15), "{after}");
}

/// A loading screen, and one encode that takes 150 ms on it.
fn h5(mut sc: Scenario) {
    sc.encode_us_per_kb = 10.0;
    sc.calm = vec![(3.0, 6.0, 0.0)];
    sc.encoder_hitch_us = vec![(5.5, 5.5 + 1.0 / 60.0, 150e3)];
    let rows = &run(&sc)[0];
    let before = rates(rows, 5.0, 5.4);
    let after = lowest(rows, 5.7, 6.5);
    println!("{}: {before:.0} before, {after:.0} after", sc.id);
    assert!(near(after, before, 0.1), "{before} before, {after} after");
}

#[test]
fn h5_a_wait_on_tiny_frames_leaves_the_limit() {
    h5(scenario("H5-wait", 60.0, P1080, 245.0));
}

#[test]
fn h5_a_stay_on_tiny_frames_leaves_the_limit() {
    h5(pipelined("H5-stay", true, 3e3, 10.0, 245.0));
}

/// A game after a desktop at 175 Hz. The encoder takes 0.78 of an interval for any frame.
/// From `slow_s` on it says 1.4 intervals: its own work, or the way through a pipeline that keeps
/// up. Returns the game's lowest rate, and the part of the time the encoder is named from a second
/// after that on.
fn h6(id: &'static str, slow_s: f64, works: bool) -> (f64, f64) {
    let mut sc = instant_decoder(scenario(id, 175.0, P1440W_175, 2500.0));
    let interval_us = SEC / sc.fps;
    let slow = vec![(slow_s, FOREVER, 1.4 * interval_us)];
    sc.encode_floor_us = 0.78 * interval_us;
    match works {
        true => sc.encode_least_us = slow,
        false => sc.encode_told_us = slow,
    }
    sc.content = vec![(1.0, 10.0, 6.0), (10.0, FOREVER, 100.0)];
    sc.phases = vec![10.0, slow_s];
    let rows = &run(&sc)[0];
    let low = lowest(rows, 10.0, 30.0);
    let slow = |d: &Decision| d.why == Why::EncoderSlow;
    let named = share_of(between(rows, slow_s + 1.0, 30.0), slow);
    println!("{id}: lowest {low:.1} Mbit/s, named {named:.2}");
    (low, named)
}

#[test]
fn h6_an_encoder_that_only_tells_a_long_time_keeps_the_rate() {
    for (id, slow_s) in [("H6-told-later", 12.0), ("H6-told-at-once", 10.0)] {
        let (low, named) = h6(id, slow_s, false);
        assert!(low >= 100.0, "{id}: {low}");
        assert_eq!(named, 0.0, "{id}");
    }
}

/// The game's frames stay under half the limit, so no smaller size is tried and nothing is named.
#[test]
fn h6_an_encoder_that_falls_behind_on_small_frames_keeps_the_rate() {
    for (id, slow_s) in [("H6-works-later", 12.0), ("H6-works-at-once", 10.0)] {
        let (low, named) = h6(id, slow_s, true);
        assert!(low >= 100.0, "{id}: {low}");
        assert_eq!(named, 0.0, "{id}");
    }
}

/// Every frame at the mode's top, a quarter of an interval each. From 20 s on the encoder hitches:
/// two seconds, then a burst of up to 200 frames every 20 to 40 s.
#[test]
fn h7_a_hitch_of_equal_frames_holds_no_rate_down() {
    let mut sc = instant_decoder(scenario("H7", 120.0, 1370.0, 5000.0));
    (sc.lower_mbps, sc.sigma, sc.secs) = (490.0, 0.0, 200.0);
    let interval_us = SEC / sc.fps;
    sc.encode_floor_us = 0.25 * interval_us;
    sc.encode_least_us = vec![(20.0, 22.0, 2.5 * interval_us)];
    for (at, frames, intervals) in [
        (42.0, 15.0, 4.0),
        (82.0, 40.0, 1.0),
        (112.0, 100.0, 2.0),
        (132.0, 200.0, 1.2),
        (172.0, 25.0, 3.0),
    ] {
        let to = at + frames / sc.fps;
        sc.encode_least_us.push((at, to, intervals * interval_us));
    }
    sc.phases = vec![20.0, 22.0, 40.0];
    let rows = &run(&sc)[0];
    let under = 200.0 * share_of(rows, |d| d.rate_bps < 0.9 * 1370e6);
    println!("H7: {under:.1} s under the top");
    assert!(under < 4.0, "{under}");
}

/// Frames of one size to a decoder whose work grows with the size, at a rate under its limit until
/// 10 s and up to the mode's top after. The step up is answered once frames have waited for half a
/// second.
#[test]
fn h8_a_step_up_past_the_decoder_is_cut() {
    for (id, fps, sigma) in [
        ("H8-equal-60", 60.0, 0.0),
        ("H8-equal-120", 120.0, 0.0),
        ("H8-mixed-60", 60.0, 0.15),
    ] {
        let mut sc = scenario(id, fps, 100.0, 1000.0);
        sc.sigma = sigma;
        sc.decode_floor_us = 2e3;
        // 0.95 of an interval at the mode's top.
        sc.decode_us_per_kb = 0.95 * 1e3 / (100.0 * MBIT);
        sc.content = vec![(0.0, 10.0, 30.0)];
        sc.phases = vec![10.0];
        let rows = &run(&sc)[0];
        let worst = worst_picture(&sc, between(rows, 10.0, 30.0));
        let rate = rates(rows, 10.2, 30.0);
        println!("{id}: {rate:.0} Mbit/s, latest {worst:.2} intervals");
        assert!((28.0..=100.0).contains(&rate), "{id}: {rate}");
        assert!(worst < 15.0, "{id}: {worst}");
    }
}

/// A floor of 0.6 or 0.75 of an interval. Frames back up where floor and growth take a whole one,
/// and the size stays near the biggest that does not.
#[test]
fn h8_a_stage_with_a_high_floor_keeps_its_size() {
    for (id, encoder, floor, fps, most, latest) in [
        ("H8-decoder-60-0.6", false, 0.6, 60.0, 120.0, 25.0),
        ("H8-encoder-120-0.6", true, 0.6, 120.0, 120.0, 1.1),
        ("H8-decoder-60-0.75", false, 0.75, 60.0, 100.0, 25.0),
        ("H8-encoder-120-0.75", true, 0.75, 120.0, 100.0, 1.1),
    ] {
        let mut sc = instant_decoder(scenario(id, fps, P2160, 5000.0));
        let time = (floor * SEC / fps, 20.0);
        match encoder {
            true => (sc.encode_floor_us, sc.encode_us_per_kb) = time,
            false => (sc.decode_floor_us, sc.decode_us_per_kb) = time,
        }
        let rows = &run(&sc)[0];
        let (rate, top) = (settled(rows), rows.iter().map(mbps).fold(0.0, f64::max));
        let worst = worst_picture(&sc, rows);
        println!("{id}: {rate:.0} Mbit/s, highest {top:.0}, latest {worst:.2} intervals");
        assert!(worst < latest, "{id}: {worst}");
        assert!(rate > 0.5 * most && rate < 1.3 * most, "{id}: {rate}");
    }
}

/// Every picture comes out 1.4 intervals after its frame went in, first at a third of the refresh
/// and then at 0.95 of it. That is latency.
#[test]
fn h9_a_steady_stay_is_no_slow_decoder() {
    let mut sc = instant_decoder(scenario("H9-steady", 175.0, P1440W_175, 2500.0));
    (sc.decoder_latency_us, sc.decoder_slots) = (1.4 * SEC / sc.fps, 64);
    sc.fps_part = vec![(0.0, 10.0, 1.0 / 3.0), (10.0, FOREVER, 0.95)];
    sc.phases = vec![10.0];
    let rows = &run(&sc)[0];
    let slow = |d: &Decision| d.why == Why::DecoderSlow;
    let binds = share_of(between(rows, 2.0, 30.0), |d| d.stage == Stage::Decoder);
    println!(
        "H9-steady: named {:.2}, binds {binds:.2}",
        share_of(rows, slow)
    );
    assert_eq!((share_of(rows, slow), binds), (0.0, 0.0));
}

/// Pictures come out 1.2 intervals apart from 10 s on, and the stay grows. Two smaller sizes have
/// to be no faster before the decoder is named.
#[test]
fn h9_a_stay_that_grows_is_named_soon() {
    for (id, slots) in [("H9-grows", 64), ("H9-waits", 1)] {
        let mut sc = instant_decoder(scenario(id, 60.0, P1080, 1000.0));
        sc.decoder_slots = slots;
        sc.decode_floor_us = 1.2 * SEC / sc.fps;
        sc.fps_part = vec![(0.0, 10.0, 0.5)];
        sc.phases = vec![10.0];
        let rows = &run(&sc)[0];
        let slow = |r: &&Row| r.decision.why == Why::DecoderSlow;
        let after = between(rows, 10.0, 30.0);
        let named = after
            .iter()
            .find(slow)
            .map_or(FOREVER, |r| r.t / SEC - 10.0);
        println!("{id}: named after {named:.2} s");
        assert!(named < 2.0, "{id}: {named}");
        assert!(after.iter().skip(120).all(|r| slow(&r)), "{id}");
    }
}

/// One frame in 220 is ready behind an earlier one.
#[test]
fn h10_a_frame_that_waits_now_and_then_shows_nothing() {
    let mut sc = instant_decoder(scenario("H10", 60.0, P1080, 1000.0));
    sc.stalls = (1..8)
        .map(|i| 3.6 * f64::from(i))
        .map(|at| (at, at + 0.03, 0.0))
        .collect();
    let rows = &run(&sc)[0];
    assert_eq!(share_of(rows, |d| d.why == Why::HostLate), 0.0);
}

/// Every other frame is tiny, or one in eight. The reason is that of the larger part.
#[test]
fn h10_the_larger_part_of_the_frames_says_what_the_picture_needs() {
    let changes = |rows: &[Row]| {
        let changed = |w: &&[Row]| w[0].decision.why != w[1].decision.why;
        rows.windows(2).filter(changed).count()
    };
    for (id, every) in [("H10-half", 2), ("H10-few", 8)] {
        let mut sc = instant_decoder(scenario(id, 60.0, P1080, 1000.0));
        sc.calm = (300..1500)
            .step_by(every)
            .map(|i| f64::from(i) / 60.0)
            .map(|at| (at - 0.008, at + 0.008, 0.0))
            .collect();
        let rows = &run(&sc)[0];
        println!("{id}: {} changes", changes(rows));
        assert!(changes(rows) <= 4, "{id}: {}", changes(rows));
    }
}

/// A game from 20 s on at 175 Hz, after a desktop from `desktop_s` on. The encoder works on two
/// frames at once: 4.45 ms each, and 7.9 ms once the game runs, for a frame of any size.
/// Every 30 KB over 430 KB take one more millisecond, so from 536 KB on, 750 Mbit/s, frames
/// go in faster than they come out.
fn h11(id: &'static str, desktop_s: f64) {
    let mut sc = instant_decoder(scenario(id, 175.0, 1218.0, 2500.0));
    (sc.encoder_pair, sc.encode_floor_us) = (true, 4.45e3);
    sc.encode_knee = (430.0, 1e3 / 30.0);
    sc.encode_least_us = vec![(20.0, FOREVER, 7.9e3)];
    sc.content = vec![(desktop_s, 20.0, 6.0)];
    (sc.secs, sc.phases) = (40.0, vec![20.0]);
    let rows = &run(&sc)[0];
    let game = between(rows, 22.0, 40.0);
    let inside = |p| quantile(game.iter().map(|r| r.encoder_us), p) * sc.fps / SEC;
    let (usual, worst, rate) = (inside(0.9), inside(1.0), settled(game));
    println!("{id}: {rate:.0} Mbit/s, {usual:.1} to {worst:.1} intervals in the encoder");
    assert!((500.0..750.0).contains(&rate), "{rate}");
    assert!(usual < 10.0, "{usual}");
    assert!(worst < 30.0, "{worst}");
}

#[test]
fn h12_an_encoder_close_to_the_interval_is_cut_only_where_frames_wait() {
    let mut sc = instant_decoder(scenario("H12-encoder-load", 240.0, 3000.0, 6000.0));
    let interval_us = SEC / sc.fps;
    sc.encode_floor_us = 0.72 * interval_us;
    sc.encode_knee = (400.0, 0.4 * interval_us / 300.0);
    sc.encode_least_us = vec![(10.0, FOREVER, 0.96 * interval_us)];
    sc.content = vec![(5.0, 20.0, 600.0)];
    sc.phases = vec![5.0, 10.0, 20.0];
    let rows = &run(&sc)[0];
    let kept = lowest(rows, 6.0, 20.0);
    let rate = rates(rows, 22.0, 30.0);
    let late = between(rows, 22.0, 30.0).iter().map(|r| r.encoder_us);
    let late = quantile(late, 0.9) / interval_us;
    println!("H12-encoder-load: lowest {kept:.0}, then {rate:.0} Mbit/s, {late:.2} intervals");
    assert!(kept >= 0.9 * 600.0, "{kept}");
    assert!((500.0..820.0).contains(&rate), "{rate}");
    assert!(late < 1.3, "{late}");
}

/// A phone's decoder at 120 Hz: 0.92 of an interval, 1.7 now and then, and less on big frames.
#[test]
fn h13_a_decoder_that_is_faster_on_big_frames_is_never_cut() {
    let mut sc = scenario("H13-phone", 120.0, 500.0, 5000.0);
    let interval_us = SEC / sc.fps;
    sc.decode_floor_us = 0.92 * interval_us;
    sc.decode_us_per_kb = -0.1 * interval_us / 300.0;
    sc.decode_tail = (50, 0.8 * interval_us);
    (sc.calm, sc.phases) = (vec![(10.0, 12.0, 0.0)], vec![10.0, 12.0]);
    let rows = &run(&sc)[0];
    let late = between(rows, 2.0, 30.0);
    let least = late.iter().map(|r| r.decision.rate_bps / 1e6);
    let least = least.fold(f64::INFINITY, f64::min);
    let named = share_of(rows, |d| d.why == Why::DecoderSlow);
    println!("H13-phone: lowest {least:.0} Mbit/s, named {named:.3}");
    assert!(least >= 495.0, "{least}");
    assert_eq!(named, 0.0);
}

/// Every picture comes out 1.3 intervals after its frame went in, and the pictures keep up. Frames
/// over 300 KB stay longer, up to 0.55 of an interval more from 700 KB on. No frame waits.
#[test]
fn h14_a_stay_that_steps_up_is_never_cut() {
    for (id, sigma) in [("H14-long-stay", 0.15), ("H14-long-stay-mixed", 0.5)] {
        let mut sc = instant_decoder(scenario(id, 240.0, 3000.0, 6000.0));
        let interval_us = SEC / sc.fps;
        sc.sigma = sigma;
        (sc.decoder_latency_us, sc.decoder_slots) = (1.3 * interval_us, 64);
        sc.decoder_latency_step = [300.0, 700.0, 0.55 * interval_us];
        let rows = &run(&sc)[0];
        let least = lowest(rows, 2.0, 30.0);
        let named = share_of(rows, |d| d.why == Why::DecoderSlow);
        println!("{id}: lowest {least:.0} Mbit/s, named {named:.3}");
        assert!(least >= 0.99 * 3000.0, "{id}: {least}");
        assert_eq!(named, 0.0, "{id}");
    }
}

/// Five calm seconds, five of motion, and the same once more. The first motion doubles its size
/// step by step, and the second one has it at once.
#[test]
fn h15_only_the_first_motion_ramps() {
    let mut sc = instant_decoder(scenario("H15-calm-first", 120.0, 500.0, 5000.0));
    sc.encode_floor_us = 1e3;
    sc.content = vec![(0.0, 5.0, 4.0), (10.0, 15.0, 4.0)];
    sc.phases = vec![5.0, 10.0, 15.0];
    let rows = &run(&sc)[0];
    let ramp = |from: f64| {
        let after = between(rows, from, 30.0);
        let full = |r: &&Row| r.decision.rate_bps >= 0.9 * 500e6;
        after
            .iter()
            .find(full)
            .map_or(FOREVER, |r| r.t / SEC - from)
    };
    let (first, second) = (ramp(5.0), ramp(15.0));
    println!("H15-calm-first: {first:.3} s, then {second:.3} s");
    assert!(first < 0.5, "{first}");
    assert!(second < 0.02, "{second}");
}

/// A repeated frame has no time of the encoder's, so the others are not slow beside it.
#[test]
fn h16_a_repeated_frame_makes_no_other_frame_slow() {
    let mut sc = instant_decoder(scenario("H16-repeats", 60.0, 500.0, 5000.0));
    sc.encode_floor_us = 0.5 * SEC / sc.fps;
    sc.repeat_every = 4;
    sc.content = vec![(5.0, 15.0, 4.0)];
    sc.phases = vec![5.0, 15.0];
    let rows = &run(&sc)[0];
    let least = lowest(rows, 2.0, 30.0);
    println!("H16-repeats: lowest {least:.0} Mbit/s");
    assert!(least >= 495.0, "{least}");
}

#[test]
fn h11_an_encoder_with_a_knee_leaves_the_least_size() {
    h11("H11-desktop", 0.0);
}

#[test]
fn h11_an_encoder_with_a_knee_stays_under_it() {
    h11("H11-seen-big", 1.0);
}

#[test]
fn silent_client_says_so() {
    let mut sc = scenario("X-silence", 60.0, P1080, 100.0);
    sc.blackout = vec![(5.0, FOREVER, 0.0)];
    let rows = &run(&sc)[0];
    assert_eq!(rows[rows.len() - 1].decision.why, Why::NoReports);
}

fn n1(id: &'static str, fps: f64, upper: f64) {
    let mut sc = scenario(id, fps, upper, 300.0);
    sc.jitter_us = 8e3;
    sc = instant_decoder(sc);
    let rows = &run(&sc)[0];
    let rate = settled(rows);
    let least = lowest(rows, 2.0, 30.0);
    assert!(rate > 0.7 * upper.min(210.0), "{rate}");
    assert!(least > 0.35 * upper.min(210.0), "{least}");
}

#[test]
fn n1_wait_without_size_at_60_hz() {
    n1("N1-60", 60.0, P2160);
}

#[test]
fn n1_wait_without_size_at_120_hz() {
    n1("N1-120", 120.0, P2160_120);
}

#[test]
fn n1_wait_without_size_at_240_hz() {
    n1("N1-240", 240.0, P1440_240);
}

fn n2(id: &'static str, path: f64) {
    let mut sc = scenario(id, 175.0, P1440W_175, path);
    sc.runs = (4, 3.3e3);
    sc = instant_decoder(sc);
    let rows = &run(&sc)[0];
    let rate = settled(rows);
    let least = lowest(rows, 2.0, 30.0);
    assert!(near(rate, 0.7 * path, 0.1), "{rate}");
    assert!(least > 0.7 * rate, "{least}");
}

#[test]
fn n2_sliced_hand_off_on_300_mbit() {
    n2("N2-300", 300.0);
}

#[test]
fn n2_sliced_hand_off_on_800_mbit() {
    n2("N2-800", 800.0);
}

#[test]
#[ignore = "a frame read in one go never shows a stretched arrival"]
fn n3_whole_frame_reads_stay_on_the_path() {
    let mut sc = scenario("N3", 60.0, P1080, 50.0);
    sc.whole_reads = true;
    let rows = &run(&sc)[0];
    let rate = settled(rows);
    assert!(near(rate, 35.0, 0.25), "{rate}");
    let share = late(&sc, between(rows, 2.0, 30.0));
    assert!(share < 0.05, "{share}");
}

#[test]
fn n4_two_addresses_on_one_path_share_it() {
    let mut sc = scenario("N4", 60.0, P1080, 100.0);
    sc.seats[0].phase = Some(0.0);
    sc.seats.push(Seat {
        address: 2,
        phase: Some(0.5),
        ..SEAT
    });
    let sessions = run(&sc);
    let first = rates(&sessions[0], 10.0, 30.0);
    let second = rates(&sessions[1], 10.0, 30.0);
    assert!(first + second <= 100.0, "{first} and {second}");
    assert!(near(first, second, 0.3), "{first} and {second}");
    let share = late(&sc, between(&sessions[0], 2.0, 30.0));
    assert!(share < 0.05, "{share}");
}

#[test]
fn n5_longer_base_delay_leaves_no_lasting_cut() {
    let mut sc = scenario("N5", 60.0, P1080, 50.0);
    sc.extra_delay_us = vec![(10.0, FOREVER, 20e3)];
    sc.phases = vec![10.0];
    let rows = &run(&sc)[0];
    let after = rates(rows, 11.5, 13.0);
    assert!(near(after, 35.0, 0.15), "{after}");
}

#[test]
fn n7_coarse_clock_at_240_hz() {
    let mut sc = scenario("N7", 240.0, P1440_240, 1000.0);
    sc.stamp_error_us = 1e3;
    sc = instant_decoder(sc);
    let rows = &run(&sc)[0];
    let share = late(&sc, between(rows, 2.0, 30.0));
    assert!(near(settled(rows), P1440_240, 0.1), "{}", settled(rows));
    assert!(share < 0.05, "{share}");
}

#[test]
fn n8_short_pause_at_240_hz_leaves_no_lasting_cut() {
    let mut sc = scenario("N8-240", 240.0, P1440_240, 300.0);
    sc.pauses = vec![(10.0, 10.0125, 0.0)];
    sc = instant_decoder(sc);
    sc.phases = vec![10.0];
    let rows = &run(&sc)[0];
    let before = rates(rows, 5.0, 10.0);
    let after = rates(rows, 11.0, 12.0);
    assert!(near(after, before, 0.15), "{before} to {after}");
}

#[test]
fn n8_pause_on_the_first_busy_frame_leaves_no_lasting_cut() {
    let mut sc = scenario("N8-calm", 60.0, P1080, 50.0);
    sc.calm = vec![(5.0, 10.0, 0.0)];
    sc.pauses = vec![(10.0, 10.06, 0.0)];
    sc.phases = vec![5.0, 10.0];
    let rows = &run(&sc)[0];
    let after = rates(rows, 11.0, 12.0);
    assert!(near(after, 35.0, 0.15), "{after}");
}

#[test]
#[ignore = "the queue of the fall drains at a third of the link's rate"]
fn n9_deep_fall_is_followed() {
    let mut sc = scenario("N9", 60.0, P1080, 30.0);
    sc.paths[0].push((10.0, FOREVER, 2.5));
    sc.phases = vec![10.0];
    let rows = &run(&sc)[0];
    let rate = rates(rows, 15.0, 30.0);
    let share = late(&sc, between(rows, 13.0, 30.0));
    assert!(near(rate, 1.75, 0.2), "{rate}");
    assert!(share < 0.05, "{share}");
}

#[test]
#[ignore = "frames under half the budget never lower the cost"]
fn n10_encoder_that_makes_little_recovers_from_a_dip() {
    let mut sc = scenario("N10", 60.0, P1080, 100.0);
    sc.seats[0].fill = 0.3;
    sc.paths[0].push((10.0, 12.0, 10.0));
    sc.phases = vec![10.0, 12.0];
    let rows = &run(&sc)[0];
    let before = rates(rows, 5.0, 10.0);
    let after = rates(rows, 20.0, 30.0);
    assert!(after >= 0.8 * before, "{before} to {after}");
}

#[test]
fn n10_quiet_content_behind_a_longer_delay() {
    let once = vec![(10.0, 20.0, 30e3)];
    let pulses: Spans = (10..20)
        .step_by(2)
        .map(f64::from)
        .map(|t| (t, t + 1.0, 30e3))
        .collect();
    for (id, path, every, delay) in [
        ("N10-quiet-60fps", 100.0, 1, &once),
        ("N10-quiet-10fps", 100.0, 6, &once),
        ("N10-quiet-2fps", 100.0, 30, &once),
        ("N10-quiet-1000", 1000.0, 6, &once),
        ("N10-quiet-pulses-60fps", 100.0, 1, &pulses),
        ("N10-quiet-pulses-10fps", 100.0, 6, &pulses),
    ] {
        let mut sc = scenario(id, 60.0, P1080, path);
        (sc.calm, sc.calm_every) = (vec![(10.0, 20.0, 0.0)], every);
        sc.extra_delay_us = delay.clone();
        let rows = &run(&sc)[0];
        let budgets = |a, b| between(rows, a, b).iter().map(|r| r.decision.budget);
        let before = quantile(budgets(5.0, 10.0), 0.5);
        let least = budgets(10.0, 21.0).fold(before, f64::min) / before;
        let quiet = between(rows, 10.0, 21.0);
        let cuts = quiet.iter().filter(|r| r.trouble).count();
        println!("{id}: budget down to {least:.2}, {cuts} cuts");
        assert!(least > 0.9, "{id}: {least}");
        assert_eq!(share_of(quiet, |d| d.why == Why::LinkBehind), 0.0, "{id}");
    }
}

/// The link falls to a fifth under a picture that needs a little more than that, and the client
/// takes each frame in one read, so only the growing delay tells. Each bound holds for a picture
/// that needs a few percent more or less, too.
#[test]
fn n10_small_frames_on_a_link_that_falls_are_a_queue() {
    for (id, fps, path, most_s, most_us) in [
        ("N10-fall-60-100", 60.0, 100.0, 0.33, 100e3),
        ("N10-fall-120-100", 120.0, 100.0, 0.25, 70e3),
        ("N10-fall-60-300", 60.0, 300.0, 1.86, 450e3),
        ("N10-fall-120-300", 120.0, 300.0, 0.99, 200e3),
    ] {
        let mut sc = scenario(id, fps, P2160, path);
        sc.whole_reads = true;
        let content = 0.3 * settled(&run(&sc)[0]);
        sc.content = vec![(5.0, 30.0, content)];
        sc.paths[0].push((10.0, 30.0, 0.2 * path));
        let rows = &run(&sc)[0];
        let after = between(rows, 10.0, 30.0);
        let binds = after.iter().find(|r| mbps(r) < content);
        let binds_s = binds.map_or(f64::INFINITY, |r| r.t / SEC - 10.0);
        let worst_us = after.iter().map(|r| r.arrive_us).fold(0.0, f64::max);
        println!("{id}: {content:.0} Mbit/s, binds after {binds_s:.3} s, latest {worst_us:.0} us");
        assert!(binds_s < most_s, "{id}: {binds_s}");
        assert!(worst_us < most_us, "{id}: {worst_us}");
    }
}

fn n11(id: &'static str, path: f64) {
    let sc = scenario(id, 60.0, P1080, path);
    let rows = &run(&sc)[0];
    let rate = settled(rows);
    let share = late(&sc, between(rows, 2.0, 30.0));
    assert!(rate <= path, "{rate}");
    assert!(share < 0.05, "{share}");
}

#[test]
#[ignore = "three packets per frame are more than the link carries"]
fn n11_slow_link_from_the_first_frame_1_mbit() {
    n11("N11-1", 1.0);
}

#[test]
#[ignore = "budgets of a few packets come in steps of one packet"]
fn n11_slow_link_from_the_first_frame_3_mbit() {
    n11("N11-3", 3.0);
}

#[test]
fn n12_one_address_on_two_paths() {
    let mut sc = scenario("N12", 60.0, P1080, 1000.0);
    sc.paths.push(vec![(0.0, FOREVER, 50.0)]);
    sc.seats.push(Seat { path: 1, ..SEAT });
    sc.host_port_mbps = Some(1000.0);
    let sessions = run(&sc);
    let wired = settled(&sessions[0]);
    let slow = settled(&sessions[1]);
    assert!(near(wired, P1080, 0.05), "{wired}");
    assert!(near(slow, 35.0, 0.25), "{slow}");
}

#[test]
fn n13_fixed_rate_stays_and_names_the_link() {
    let mut sc = scenario("N13", 60.0, P1080, 20.0);
    sc.seats[0].fixed_mbps = Some(30.0);
    let rows = &run(&sc)[0];
    assert!(rows.iter().all(|r| near(mbps(r), 30.0, 1e-6)));
    let named = |r: &&Row| {
        r.decision.stage == Stage::Link
            && matches!(r.decision.why, Why::Bound | Why::LinkBehind | Why::LinkLoss)
    };
    let half = &rows[rows.len() / 2..];
    assert!(half.iter().filter(named).count() * 10 >= half.len() * 9);
}

/// A decoder that keeps up and takes three or six intervals for a frame now and then. The frames
/// behind that one wait less and less, whatever their size.
#[test]
fn h17_a_decoder_that_hitches_leaves_the_rate() {
    for (id, every, hitch, floor) in [
        ("H17-often", 50, 3.0, 0.92),
        ("H17-fast", 50, 3.0, 0.5),
        ("H17-rare", 200, 6.0, 0.92),
    ] {
        let mut sc = scenario(id, 120.0, 500.0, 5000.0);
        let interval_us = SEC / sc.fps;
        sc.decode_floor_us = floor * interval_us;
        sc.decode_us_per_kb = -0.1 * interval_us / 300.0;
        (sc.decode_tail, sc.sigma, sc.secs) = ((every, hitch * interval_us), 0.5, 120.0);
        sc.calm = vec![(10.0, 12.0, 0.0), (40.0, 42.0, 0.0), (80.0, 82.0, 0.0)];
        let rows = &run(&sc)[0];
        let least = lowest(rows, 2.0, 120.0);
        println!("{id}: lowest {least:.0} Mbit/s");
        assert!(least >= 495.0, "{id}: {least}");
    }
}

/// Milliseconds a phone's Wi-Fi stood still, and those from one stall's end to the next: part of
/// all stalls against the longest of that part.
const STALL_MS: [(f64, f64); 9] = [
    (0.0, 8.0),
    (0.25, 12.0),
    (0.5, 20.0),
    (0.75, 27.0),
    (0.9, 44.0),
    (0.96, 95.0),
    (0.99, 244.0),
    (0.998, 789.0),
    (1.0, 1853.0),
];
const STALL_GAP_MS: [(f64, f64); 9] = [
    (0.0, 0.0),
    (0.1, 16.0),
    (0.25, 46.0),
    (0.5, 88.0),
    (0.75, 105.0),
    (0.9, 215.0),
    (0.96, 292.0),
    (0.99, 418.0),
    (1.0, 793.0),
];

/// Times of `secs` seconds in which a link stands still for longer than `over_us`, drawn from
/// microseconds between stalls and of stalls.
fn stalls(secs: f64, over_us: f64, between_us: &Curve, stall_us: &Curve) -> Spans {
    let mut rng = Rng(0x5EED);
    let (mut from_us, mut spans) = (0.0, vec![]);
    while from_us < secs * SEC {
        from_us += between_points(between_us, rng.unit());
        let us = between_points(stall_us, rng.unit());
        if us > over_us {
            spans.push((from_us / SEC, (from_us + us) / SEC, 0.0));
        }
        from_us += us;
    }
    spans
}

/// A link of 320 Mbit/s that stands still as that phone's did, in stalls longer than `over_ms`.
fn stalling_link(id: &'static str, over_ms: f64) -> Scenario {
    let mut sc = instant_decoder(scenario(id, 120.0, 500.0, 320.0));
    (sc.depth_us, sc.secs) = (2e6, 60.0);
    let us = |ms: &[(f64, f64)]| ms.iter().map(|m| (m.0, m.1 * 1e3)).collect();
    sc.pauses = stalls(sc.secs, over_ms * 1e3, &us(&STALL_GAP_MS), &us(&STALL_MS));
    sc
}

/// The rate a stalling link keeps, and the parts of the time at the least rate and under half of
/// the 224 Mbit/s it carries without a stall.
fn stalled(id: &'static str, over_ms: f64) -> [f64; 3] {
    let sc = stalling_link(id, over_ms);
    let rows = &run(&sc)[0];
    let rate = rates(rows, 2.0, sc.secs);
    let part = |mbps| share_of(between(rows, 2.0, sc.secs), |d| d.rate_bps < mbps * 1e6);
    let [least, low] = [part(10.0), part(0.5 * 224.0)];
    println!("{id}: {rate:.0} Mbit/s, {least:.3} at the least, {low:.3} under half");
    [rate, least, low]
}

#[test]
fn a_link_that_stalls_keeps_its_rate() {
    let [rate, least, low] = stalled("W-stalls", 0.0);
    assert!(rate >= 0.5 * 224.0, "{rate}");
    assert!(least < 0.05, "{least}");
    assert!(low < 0.2, "{low}");
}

/// The fourteen longest stalls take 5 % of the time.
#[test]
fn a_long_stall_costs_little_more_than_itself() {
    let [rate, _, low] = stalled("W-long-stalls", 100.0);
    assert!(rate >= 0.9 * 224.0, "{rate}");
    assert!(low < 0.08, "{low}");
}
