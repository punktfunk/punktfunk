//! A record as text: a timeline of seconds for a person, or one CSV row per frame.

use super::*;
use crate::transport::{IFACE_KIND_ETHERNET, IFACE_KIND_OTHER, IFACE_KIND_WIFI};
use std::collections::HashMap;
use std::fmt::Write;

const SECOND_US: u64 = 1_000_000;

/// One frame the host sent, with what the client said about it.
struct Frame {
    sent_us: u64,
    sent: Sent,
    arrival: Option<Arrival>,
    handed_us: Option<u64>,
    picture_us: Option<u64>,
}

impl Frame {
    /// First read on the client less first byte on the host: two clocks, so only its change
    /// means something.
    fn transit_us(&self) -> Option<i64> {
        let start = self.sent_us as i64 - i64::from(self.sent.runs.end_us());
        Some(self.arrival?.first_read_us? as i64 - start)
    }

    /// From the frame's last packet until the decoder took it.
    fn wait_us(&self) -> Option<i64> {
        let a = self.arrival?;
        let last = a.first_read_us? + u64::from(a.span_us?);
        Some(self.handed_us? as i64 - last as i64)
    }

    fn decode_us(&self) -> Option<i64> {
        Some(self.picture_us? as i64 - self.handed_us? as i64)
    }
}

/// The frames of a record in the order sent. An index that comes again after 2^32 frames takes
/// the reports from then on.
fn frames(record: &Record) -> Vec<Frame> {
    let mut frames: Vec<Frame> = Vec::new();
    let mut newest: HashMap<u32, usize> = HashMap::new();
    for (at, entry) in &record.entries {
        let index = match entry {
            Entry::Sent(sent) => {
                newest.insert(sent.index, frames.len());
                frames.push(Frame {
                    sent_us: *at,
                    sent: *sent,
                    arrival: None,
                    handed_us: None,
                    picture_us: None,
                });
                continue;
            }
            Entry::Arrival(a) => a.index,
            Entry::HandedToDecoder(t) | Entry::PictureOut(t) => t.index,
            _ => continue,
        };
        let Some(&i) = newest.get(&index) else {
            continue;
        };
        match entry {
            Entry::Arrival(a) => frames[i].arrival = Some(*a),
            Entry::HandedToDecoder(t) => frames[i].handed_us = t.at_us,
            Entry::PictureOut(t) => frames[i].picture_us = t.at_us,
            _ => {}
        }
    }
    frames
}

fn clock(at_us: u64) -> String {
    let s = at_us / SECOND_US;
    format!("{}:{:02}", s / 60, s % 60)
}

fn mbps(kbps: u32) -> f64 {
    f64::from(kbps) / 1_000.0
}

fn link(l: LinkFacts) -> String {
    let kind = match l.kind {
        IFACE_KIND_ETHERNET => "Ethernet",
        IFACE_KIND_WIFI => "Wi-Fi",
        IFACE_KIND_OTHER => "another link",
        _ => "an unknown link",
    };
    match l.mbps {
        0 => kind.into(),
        n => format!("{kind} at {n} Mbit/s"),
    }
}

fn stage(stage: Stage) -> &'static str {
    match stage {
        Stage::Link => "the link",
        Stage::Encoder => "the encoder",
        Stage::Decoder => "the decoder",
        Stage::Mode => "the mode",
        Stage::Fixed => "the user's fixed rate",
    }
}

fn why(why: Why) -> Option<&'static str> {
    Some(match why {
        Why::NoReports => "no reports from the client",
        Why::LinkTooSlow => "the link carries less than the mode needs",
        Why::HostLate => "the host sends late",
        Why::LinkBehind => "the link falls behind",
        Why::LinkLoss => "the link loses packets",
        Why::EncoderSlow => "the encoder is slower than the refresh",
        Why::DecoderSlow => "the decoder is slower than the refresh",
        Why::PictureNeedsNoMore => "the picture needs no more",
        Why::Bound => return None,
    })
}

fn decision(d: &Decision) -> String {
    let asked = f64::from(d.rate_kbps) * f64::from(d.target) / f64::from(d.budget.max(1));
    let mut out = format!(
        "decision: {:.1} Mbit/s from {}, {:.1} asked of the encoder",
        mbps(d.rate_kbps),
        stage(d.stage),
        asked / 1e3,
    );
    // A byte in `cost_ps` picoseconds is 8e6 / cost_ps Mbit/s.
    if let (Some(pace), Some(cost)) = (d.pace_kbps, d.cost_ps) {
        let _ = write!(
            out,
            ", pace {:.1} (factor {:.2} of {:.1})",
            mbps(pace),
            f64::from(d.factor_pct) / 100.0,
            8e6 / f64::from(cost.max(1)),
        );
    }
    if let Some(why) = why(d.why) {
        let _ = write!(out, ", {why}");
    }
    if d.hold_video {
        out.push_str(", video held");
    }
    out
}

/// What a line of its own says; `None` for a frame's entries.
fn event(entry: &Entry) -> Option<String> {
    let or = |s: &str, none: &str| String::from(if s.is_empty() { none } else { s });
    Some(match entry {
        Entry::Config(c) => format!(
            "session: {}x{} at {:.2} Hz, {} on {}, client {} on {}, host on {}, stamp error {}, {}",
            c.width,
            c.height,
            f64::from(c.refresh_mhz) / 1_000.0,
            or(&c.codec, "no codec"),
            or(&c.encoder, "an encoder not open yet"),
            or(&c.client_os, "of an unknown system"),
            link(c.client_link),
            link(c.host_link),
            c.stamp_error_us
                .map_or("not stated".into(), |us| format!("{us} us")),
            match c.control {
                Control::ClientAsks => "Automatic, the client asks",
                Control::Fixed => "fixed rate",
                Control::HostDecides => "Automatic, the host decides",
            },
        ),
        Entry::Rate { kbps, by } => format!(
            "rate: {:.1} Mbit/s, set by {}",
            mbps(*kbps),
            match by {
                AskedBy::Client => "the client's controller",
                AskedBy::Host => "the host",
                AskedBy::Share => "the share between sessions",
                AskedBy::Fixed => "the user",
            }
        ),
        Entry::Train(s) => format!(
            "opening train: {} packets, {} bytes in {} us",
            s.packets,
            s.bytes(),
            s.runs.end_us(),
        ),
        Entry::TrainArrival(a) => format!(
            "opening train arrived: {} packets, the last {} us after the first",
            a.packets.unwrap_or(0),
            a.span_us.unwrap_or(0),
        ),
        Entry::Decision(d) => decision(d),
        Entry::Missing(n) => format!("{n} entries missing: the writer was behind"),
        Entry::End => "session ended".into(),
        Entry::Sent(_) | Entry::Arrival(_) | Entry::HandedToDecoder(_) | Entry::PictureOut(_) => {
            return None
        }
    })
}

/// The middle and the largest value in milliseconds, `-` for none.
fn middle_and_worst_ms(values: impl Iterator<Item = i64>) -> String {
    let mut v: Vec<i64> = values.collect();
    v.sort_unstable();
    let ms = |us: i64| us as f64 / 1_000.0;
    v.last().map_or("-".into(), |worst| {
        format!("{:.1}/{:.1}", ms(v[(v.len() - 1) / 2]), ms(*worst))
    })
}

/// The line of the frames sent in one second. `origin_us`: the transit the others are read from.
fn second(at_us: u64, sent: &[Frame], origin_us: Option<i64>) -> String {
    let bytes: u64 = sent.iter().map(|f| f.sent.bytes()).sum();
    // Of the frames reported, so that a frame whose report is still out is not a loss.
    let came = |f: &Frame| Some((f.sent.packets, u32::from(f.arrival?.packets?)));
    let lost: u32 = sent
        .iter()
        .filter_map(came)
        .map(|(s, r)| s.saturating_sub(r))
        .sum();
    format!(
        "{:>6} {:>8.1} {:>8.1} {:>6} {:>8} {:>6} {:>13} {:>11} {:>11}",
        clock(at_us),
        mbps(sent.last().map_or(0, |f| f.sent.target_kbps)),
        bytes as f64 * 8.0 / 1e6,
        sent.len(),
        sent.iter().filter(|f| f.arrival.is_some()).count(),
        lost,
        middle_and_worst_ms(
            sent.iter()
                .filter_map(|f| Some(f.transit_us()? - origin_us?))
        ),
        middle_and_worst_ms(sent.iter().filter_map(Frame::wait_us)),
        middle_and_worst_ms(sent.iter().filter_map(Frame::decode_us)),
    )
}

/// The record as one line per second, and one per change of the session, rate and note. The rates
/// are Mbit/s, the last three columns the second's middle and worst value in milliseconds.
pub fn timeline(record: &Record) -> String {
    let frames = frames(record);
    let origin_us = frames.iter().find_map(Frame::transit_us);
    let mut out = format!(
        "session of unix time {}, file {}; transit, wait, decode: middle/worst\n\
         {:>6} {:>8} {:>8} {:>6} {:>8} {:>6} {:>13} {:>11} {:>11}\n",
        record.started_unix_ms / 1_000,
        record.part,
        "time",
        "target",
        "sent",
        "frames",
        "reported",
        "lost",
        "transit",
        "wait",
        "decode"
    );
    let mut lines: Vec<(u64, String)> = record
        .entries
        .iter()
        .filter_map(|(at, e)| {
            let text = event(e)?;
            Some((
                *at,
                format!("{:>6}.{:03} {text}", clock(*at), at / 1_000 % 1_000),
            ))
        })
        .collect();
    let mut next = 0;
    for sent in frames.chunk_by(|a, b| a.sent_us / SECOND_US == b.sent_us / SECOND_US) {
        let at = sent[0].sent_us / SECOND_US;
        if at > next {
            let text = format!(
                "{:>6} no frame sent for {} s",
                clock(next * SECOND_US),
                at - next
            );
            lines.push((next * SECOND_US, text));
        }
        next = at + 1;
        // The second's line comes after what happened in it.
        lines.push((
            next * SECOND_US - 1,
            second(at * SECOND_US, sent, origin_us),
        ));
    }
    lines.sort_by_key(|l| l.0);
    for (_, line) in lines {
        out.push_str(&line);
        out.push('\n');
    }
    if record.skipped > 0 {
        let _ = writeln!(out, "{} entries of an unknown kind", record.skipped);
    }
    if let Some(at) = record.cut_at {
        let _ = writeln!(out, "the file breaks off at byte {at}");
    }
    out
}

/// One row per frame the host sent, the client's facts joined. A field is empty where nothing was
/// measured. `runs` lists each run as `start:bytes:fed`. The client's times are of its own clock.
/// A new column goes last, so that a reader that counts columns still finds the others.
pub fn csv(record: &Record) -> String {
    let mut out = String::from(
        "index,sent_us,key,repeat,queued,bytes,packets,refused,parity_pct,encode_us,\
         encode_wait_us,pace_kbps,target_kbps,runs,first_read_us,span_us,later_bytes,\
         longest_gap_us,packets_received,last_quarter,handed_us,picture_us,encode_stay_us,qp\n",
    );
    fn or_empty(v: Option<impl std::fmt::Display>) -> String {
        v.map_or(String::new(), |v| v.to_string())
    }
    for f in frames(record) {
        let s = &f.sent;
        let runs: Vec<String> = s
            .runs
            .iter()
            .map(|r| format!("{}:{}:{}", r.start_us, r.bytes, r.fed_us))
            .collect();
        let a = f.arrival.unwrap_or_default();
        let _ = writeln!(
            out,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            s.index,
            f.sent_us,
            u8::from(s.key),
            u8::from(s.repeat),
            u8::from(s.queued),
            s.bytes(),
            s.packets,
            s.refused,
            s.parity_pct,
            or_empty(s.encode_us),
            or_empty(s.encode_wait_us),
            s.pace_kbps,
            s.target_kbps,
            runs.join(" "),
            or_empty(a.first_read_us),
            or_empty(a.span_us),
            or_empty(a.later_bytes),
            or_empty(a.longest_gap_us),
            or_empty(a.packets),
            or_empty(a.last_quarter),
            or_empty(f.handed_us),
            or_empty(f.picture_us),
            or_empty(s.encode_stay_us),
            or_empty(s.qp),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::{every_kind, file, DECISION};
    use super::*;

    /// Two frames a second for the seconds given, the reports 5 ms after each. Frame 2 lost
    /// three packets, frame 3's report never came.
    fn small() -> Record {
        let mut entries = every_kind()[..1].to_vec();
        entries.push((
            0,
            Entry::Rate {
                kbps: 20_000,
                by: AskedBy::Host,
            },
        ));
        for (i, second) in [(0, 0), (1, 0), (2, 1), (3, 1), (4, 4)] {
            let at = second * SECOND_US + u64::from(i % 2) * 500_000 + 100;
            let mut runs = Runs::default();
            runs.add(false, (0, 100), 250_000, 0);
            entries.push((
                at,
                Entry::Sent(Sent {
                    index: u32::MAX.wrapping_add(i),
                    key: i == 0,
                    packets: 180,
                    parity_pct: 10,
                    pace_kbps: 900_000,
                    target_kbps: 20_000,
                    encode_us: Some(4_000),
                    encode_stay_us: (i == 3).then_some(9_000),
                    qp: (i == 0).then_some(14),
                    runs,
                    ..Sent::default()
                }),
            ));
            if i == 3 {
                continue;
            }
            // The client's clock is an hour ahead. Frame 1 stalls, on the way and in the
            // decoder, and the last second's transit is 2 ms longer.
            let (transit, decode) = match i {
                1 => (3_000, 90_100),
                4 => (2_000, 4_100),
                _ => (0, 4_100),
            };
            let read = 3_600_000_000 + at + transit;
            let time = |at_us| FrameTime {
                index: u32::MAX.wrapping_add(i),
                at_us: Some(at_us),
            };
            entries.extend([
                (
                    at + 5_000,
                    Entry::Arrival(Arrival {
                        index: u32::MAX.wrapping_add(i),
                        first_read_us: Some(read),
                        span_us: Some(1_500),
                        later_bytes: Some(200_000),
                        longest_gap_us: Some(100),
                        packets: Some(if i == 2 { 177 } else { 180 }),
                        last_quarter: Some(45),
                    }),
                ),
                (at + 5_000, Entry::HandedToDecoder(time(read + 1_800))),
                (at + 9_000, Entry::PictureOut(time(read + 1_800 + decode))),
            ]);
        }
        entries.push((
            1_250_000,
            Entry::Rate {
                kbps: 12_000,
                by: AskedBy::Client,
            },
        ));
        let decision = Decision {
            pace_kbps: Some(130_000),
            hold_video: false,
            ..DECISION
        };
        entries.push((1_300_000, Entry::Decision(decision)));
        entries.push((4_900_000, Entry::Missing(3)));
        entries.push((5_000_000, Entry::End));
        let mut f = file(&entries);
        f.extend([KIND_SENT, 40, 0, 1]);
        read(&f).unwrap()
    }

    #[test]
    fn the_timeline_has_a_line_per_second_and_per_event() {
        let want = "\
session of unix time 1766470000, file 3; transit, wait, decode: middle/worst
  time   target     sent frames reported   lost       transit        wait      decode
  0:00.000 session: 2560x1440 at 59.94 Hz, hevc on nvenc, client android on Wi-Fi at 866 Mbit/s, host on Ethernet at 2500 Mbit/s, stamp error 384 us, Automatic, the client asks
  0:00.000 rate: 20.0 Mbit/s, set by the host
  0:00     20.0      4.0      2        2      0       0.0/3.0     0.3/0.3    4.1/90.1
  0:01.250 rate: 12.0 Mbit/s, set by the client's controller
  0:01.300 decision: 72.0 Mbit/s from the decoder, 67.2 asked of the encoder, pace 130.0 (factor 1.25 of 103.9), the picture needs no more
  0:01     20.0      4.0      2        1      3       0.0/0.0     0.3/0.3     4.1/4.1
  0:02 no frame sent for 2 s
  0:04.900 3 entries missing: the writer was behind
  0:04     20.0      2.0      1        1      0       2.0/2.0     0.3/0.3     4.1/4.1
  0:05.000 session ended
the file breaks off at byte ";
        let got = timeline(&small());
        assert_eq!(got.get(..want.len()), Some(want), "{got}");
    }

    #[test]
    fn the_csv_has_a_row_per_frame() {
        let got = csv(&small());
        let rows: Vec<&str> = got.lines().collect();
        assert_eq!(rows.len(), 1 + 5);
        let columns = |row: &str| row.split(',').count();
        assert!(rows.iter().all(|r| columns(r) == columns(rows[0])));
        assert_eq!(
            rows[1],
            "4294967295,100,1,0,0,250000,180,0,10,4000,,900000,20000,0:250000:100,\
             3600000100,1500,200000,100,180,45,3600001900,3600006000,,14"
        );
        assert_eq!(
            rows[4],
            "2,1500100,0,0,0,250000,180,0,10,4000,,900000,20000,0:250000:100,,,,,,,,,9000,"
        );
    }
}
