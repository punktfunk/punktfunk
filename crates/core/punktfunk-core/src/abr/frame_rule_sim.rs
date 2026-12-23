//! A small model of a path, a client and a host around [`frame_rule::step`], and the scenarios
//! that drive it. `PUNKTFUNK_ABR_TIMELINE_DIR` names a folder for one CSV and one summary per
//! session. Times are microseconds, sizes bytes, speeds bytes per microsecond.

use super::frame_rule::{
    step, Config, Decision, Fact, HandIn, Host, Picture, Report, Run, Sent, Stage, Why, PACKET,
    TRAIN_INDEX, TRAIN_PACKETS, TRAIN_WAIT_US,
};
use std::collections::VecDeque;
use std::fmt::Write as _;

/// Bytes per microsecond of 1 Mbit/s.
const MBIT: f64 = 0.125;
const SEC: f64 = 1e6;
/// Speed of a burst that leaves back to back.
const UNPACED: f64 = 20_000.0 * MBIT;
/// Packets one read returns at most.
const READ_PACKETS: usize = 32;
/// The client reports an incomplete train this long after its first packet.
const TRAIN_REPORT_US: f64 = 100e3;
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
    /// Mbit/s a picture needs, where that is less than the encoder may make.
    content: Spans,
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
    decode_floor_us: f64,
    decode_us_per_kb: f64,
    /// Least time from a frame's way into the decoder to its picture.
    decoder_latency_us: f64,
    /// Frames the decoder takes in before it makes the client wait.
    decoder_slots: usize,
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
        content: vec![],
        keyframe_every: 0,
        double_every: 0,
        stalls: vec![],
        encode_floor_us: 3e3,
        encode_us_per_kb: 0.0,
        encoder_latency_us: 0.0,
        encoder_slots: 1,
        encoder_hitch_us: vec![],
        decode_floor_us: 3e3,
        decode_us_per_kb: 10.0,
        decoder_latency_us: 0.0,
        decoder_slots: 1,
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
    /// Time inside the encoder.
    encoder_us: f64,
    sample: Option<f64>,
    trouble: bool,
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
    /// Pictures out of the frames inside the decoder.
    pictures: VecDeque<f64>,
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
            if !train {
                self.decode(at, v, done, s.sent.bytes());
            }
        }
    }

    fn decode(&mut self, at: usize, v: &mut Viewer, complete_us: f64, bytes: f64) {
        let slots = self.sc.decoder_slots;
        v.pictures.retain(|out| *out > complete_us);
        let inside = v.pictures.len();
        let hand_in_us = if inside >= slots {
            v.pictures[inside - slots]
        } else {
            complete_us
        };
        let work = self.sc.decode_floor_us + self.sc.decode_us_per_kb * bytes / 1e3;
        let free = v
            .pictures
            .back()
            .map_or(hand_in_us, |out| out.max(hand_in_us));
        let out = free + work * self.rng.five_percent();
        let out = out.max(hand_in_us + self.sc.decoder_latency_us);
        v.pictures.push_back(out);
        let row = v.rows.last_mut().expect("a decoded frame has a row");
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
        rng: Rng(0x5EED),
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
            pictures: VecDeque::new(),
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

        let packets = if train {
            TRAIN_PACKETS
        } else {
            let m = if sc.keyframe_every > 0 && v.index.is_multiple_of(sc.keyframe_every) {
                6.0
            } else if sc.double_every > 0 && v.index.is_multiple_of(sc.double_every) {
                2.0
            } else if span(&sc.calm, now).is_some() {
                0.05
            } else {
                (sc.sigma * world.rng.normal()).exp().clamp(0.5, 2.0)
            };
            let content = span(&sc.content, now).map_or(f64::INFINITY, |s| s.1 * MBIT * t);
            (decision.target.min(content) * m * v.seat.fill / PACKET)
                .round()
                .max(1.0) as u32
        };
        let pace = decision.pace.filter(|_| !train).unwrap_or(UNPACED);
        let ready = if train {
            now
        } else {
            v.cadence.max(now.min(v.cadence + t))
        };
        let shared = (1..).zip(&free).filter(|f| host.one_path(f.0, v.id));
        let start = shared.map(|f| *f.1).fold(now, f64::max);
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
        let bytes = f64::from(packets) * PACKET;
        let work = sc.encode_floor_us + sc.encode_us_per_kb * bytes / 1e3;
        let encode_us = work * world.rng.five_percent() + value(&sc.encoder_hitch_us, ready);
        let done = v.encoder_free.max(ready) + encode_us;
        let (into, done) = match sc.encoder_latency_us {
            0.0 if sc.encoder_slots > 1 => (v.encoder_freed.max(ready), done),
            0.0 => (v.encoder_free.max(ready), done),
            latency_us => (ready, done.max(ready + latency_us)),
        };
        let encode_stay_us = done - into;
        let encode_us = done - into.max(v.encoder_free);
        let encode_wait_us = into - ready;
        v.encoder_freed = std::mem::replace(&mut v.encoder_free, done);
        // Frames missed in a stall are ready together at its end.
        let stall = |c: f64| {
            let hit = sc.stalls.iter().find(|s| c >= s.0 * SEC && c < s.1 * SEC);
            hit.map_or(c, |s| s.1 * SEC)
        };
        let sent = Sent {
            index: v.index,
            runs,
            queued: !train && start > stall(v.cadence) + 1.0,
            packets,
            encode_wait_us: Some(encode_wait_us),
            encode_us: Some(encode_us),
            encode_stay_us: Some(encode_stay_us).filter(|stay| *stay > encode_us),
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
                encoder_us: encode_stay_us,
                sample: None,
            });
            let calm = span(&sc.calm, v.cadence).is_some();
            v.cadence += t * if calm { f64::from(sc.calm_every) } else { 1.0 };
            v.due = stall(v.cadence).max(free[frame.1]);
        }
        let jitter_us = sc.jitter_us * world.rng.unit();
        v.sending = Some(Sending {
            sent,
            packets,
            next: 0,
            jitter_us,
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
             arrival_share,decode_us,picture_us,lost_bytes,trouble,stage,reason\n",
        );
        let or_empty = |x: Option<f64>| x.map_or(String::new(), |x| format!("{x:.2}"));
        for r in rows {
            let d = &r.decision;
            let _ = writeln!(
                csv,
                "{:.5},{},{:.0},{:.0},{:.0},{:.3},{},{},{},{},{:.3},{},{},{:.0},{},{:?},{:?}",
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
                or_empty(r.decode_us),
                or_empty(r.picture_us),
                r.lost,
                u8::from(r.trouble),
                d.stage,
                d.why,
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
/// Rate at which the default decoder's growth fills its share: 0.3 of a second at 10 us per KB.
const DEFAULT_DECODER_MBPS: f64 = 240.0;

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
    assert!(near(rate, DEFAULT_DECODER_MBPS, 0.15), "{rate}");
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
    let growth = decode_growth(sc, rows);
    assert!(growth <= 0.33, "{growth}");
    let picture = worst_picture(sc, between(rows, 2.0, 30.0));
    assert!(picture < 2.0, "{picture}");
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
    let after = settles_after(rows);
    let want = upper.min(0.7 * path).min(DEFAULT_DECODER_MBPS);
    assert!(near(rate, want, 0.15), "{rate}");
    assert!(after < 1.0, "{after}");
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
    assert!(near(rate, DEFAULT_DECODER_MBPS, 0.15), "{rate}");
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
fn encoder_line_binds() {
    let mut sc = scenario("X-encoder", 60.0, P2160, 1000.0);
    sc.encode_us_per_kb = 20.0;
    let rows = &run(&sc)[0];
    assert!(near(settled(rows), 120.0, 0.15), "{}", settled(rows));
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
    let worst = late.iter().filter_map(inside).fold(0.0, f64::max) * sc.fps / SEC;
    let rate = |p| quantile(late.iter().map(mbps), p);
    let named = share_of(late, |d| d.stage == stage);
    println!(
        "{id}: {:.0} Mbit/s, {:.0} to {:.0}, {worst:.1} intervals inside, named {named:.2}",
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
    assert!(
        rate(0.0) >= 0.75 * rate(1.0),
        "{} to {}",
        rate(0.0),
        rate(1.0)
    );
    assert!(named > 0.95, "{named}");
}

#[test]
fn h1_a_pipelined_decoder_that_falls_behind_is_answered() {
    let sc = |id| pipelined(id, false, 4e3, 30.0, 1000.0);
    h1_knee(sc("H1-knee-decoder"), false, 5.0);
    h1_knee(with_gaps(sc("H1-knee-decoder-gaps")), false, 5.0 + 4.0);
}

#[test]
fn h1_a_pipelined_encoder_that_falls_behind_is_answered() {
    let sc = |id| pipelined(id, true, 4e3, 30.0, 1000.0);
    h1_knee(sc("H1-knee-encoder"), true, 5.0);
    h1_knee(with_gaps(sc("H1-knee-encoder-gaps")), true, 5.0 + 4.0);
}

/// The Windows driver takes a second frame in while it encodes the first. It holds the rate the
/// host's own encoder does at the same speed.
#[test]
fn h1_a_driver_that_limits_has_a_line() {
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
        rate(0.0) >= 0.75 * rate(1.0),
        "{} to {}",
        rate(0.0),
        rate(1.0)
    );
    assert!(named > 0.95, "{named}");
}

/// One frame at a time, and `floor` intervals for the smallest ones.
fn h1_slow(id: &'static str, encoder: bool, floor: f64) {
    let mut sc = pipelined(id, encoder, floor * SEC / 60.0, 5.0, 100.0);
    (sc.encoder_latency_us, sc.decoder_latency_us) = (f64::from(encoder), 0.0);
    sc.calm = vec![(0.0, 1.0, 0.0)];
    sc.secs = 10.0;
    let rows = &run(&sc)[0];
    let (_, slow) = stage_of(encoder);
    let named = share_of(between(rows, 3.0, 10.0), |d| d.why == slow);
    println!("{id}: {:.0} Mbit/s, named {named:.2}", settled(rows));
    assert!(named > 0.95, "{named}");
}

#[test]
fn h1_a_decoder_too_slow_for_the_refresh_says_so() {
    h1_slow("H1-slow-decoder", false, 0.9);
}

#[test]
fn h1_a_decoder_that_never_catches_up_says_so() {
    h1_slow("H1-slower-decoder", false, 1.2);
}

#[test]
fn h1_an_encoder_too_slow_for_the_refresh_says_so() {
    h1_slow("H1-slow-encoder", true, 0.9);
}

#[test]
fn h1_an_encoder_that_never_catches_up_says_so() {
    h1_slow("H1-slower-encoder", true, 1.2);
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
/// takes each frame in one read, so only the growing delay tells. Each bound is two half windows
/// more than a rule takes that cuts at the first rise.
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
