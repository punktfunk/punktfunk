//! What one client measured with one host, mode and codec: how long the encoder and the decoder
//! take, what the link does, and what the rule made of it. A record folds into a [`Profile`], two
//! profiles of one [`Context`] merge into one, and a profile is a JSON file.
//!
//! Every part is a sum, a least, a most or a [`Sketch`], so the order of merges changes nothing.
//! A merge keeps how often each time was seen. It loses the order of the times, the session each
//! came from, and with it whether the decoder took frames singly or several at once that day.

use crate::abr::record::{Decision, Entry, Record, Sent};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

/// A reader refuses a file of another format.
pub(crate) const VERSION: u32 = 2;
/// Bins to each doubling: a bin is 4.4 % wide.
const BINS: f64 = 16.0;
/// The first read of a frame this much later than usual is a stall of the link: one interval at
/// 120 Hz.
const STALL_US: f64 = 8e3;
/// The link's usual delay is the least of so long: two clocks drift apart by less in it.
const USUAL_US: f64 = 5e6;
/// Fewer frames of one size, or of one tenth of a session, do not say what is usual.
const ENOUGH: usize = 100;

/// How often each value was seen, in bins of equal ratio.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub(crate) struct Sketch(BTreeMap<u16, u64>);

impl From<Sketch> for String {
    fn from(s: Sketch) -> String {
        let bins: Vec<String> = s.0.iter().map(|(bin, n)| format!("{bin}:{n}")).collect();
        bins.join(" ")
    }
}

impl TryFrom<String> for Sketch {
    type Error = std::num::ParseIntError;

    fn try_from(s: String) -> Result<Sketch, Self::Error> {
        let bin = |pair: &str| {
            let (bin, n) = pair.split_once(':').unwrap_or((pair, ""));
            Ok((bin.parse()?, n.parse()?))
        };
        s.split_whitespace()
            .map(bin)
            .collect::<Result<_, _>>()
            .map(Sketch)
    }
}

impl Sketch {
    pub(crate) fn add(&mut self, value: f64) {
        *self
            .0
            .entry((value.max(1.0).log2() * BINS) as u16)
            .or_default() += 1;
    }

    pub(crate) fn merge(&mut self, from: &Sketch) {
        sum(&mut self.0, &from.0);
    }

    pub(crate) fn count(&self) -> u64 {
        self.0.values().sum()
    }

    /// Part of all values against the largest of that part, through every bin's edge.
    pub(crate) fn curve(&self) -> Vec<(f64, f64)> {
        let edge = |bin: u16| (f64::from(bin) / BINS).exp2();
        let mut points: Vec<(f64, f64)> = vec![];
        let mut seen = 0;
        for (&bin, n) in &self.0 {
            let part = |seen: u64| seen as f64 / self.count() as f64;
            points.push((part(seen), edge(bin)));
            seen += n;
            points.push((part(seen), edge(bin + 1)));
        }
        points
    }

    /// The value that `part` of all stay under.
    pub(crate) fn quantile(&self, part: f64) -> Option<f64> {
        let curve = self.curve();
        let at = curve.partition_point(|p| p.0 < part).max(1);
        let (low, high) = (curve.get(at - 1)?, curve.get(at)?);
        let share = (part - low.0) / (high.0 - low.0);
        Some(low.1 + (high.1 - low.1) * share.clamp(0.0, 1.0))
    }
}

fn sum<K: Ord + Clone, V: Copy + Default + std::ops::AddAssign>(
    into: &mut BTreeMap<K, V>,
    from: &BTreeMap<K, V>,
) {
    for (key, value) in from {
        *into.entry(key.clone()).or_default() += *value;
    }
}

/// What two sessions share when their times say something of each other. It names no device.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Context {
    /// The client's operating system, empty when it did not say.
    pub(crate) system: String,
    pub(crate) codec: String,
    pub(crate) encoder: String,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) refresh_hz: u32,
    /// Whether the encoder worked on several frames at once. A frame's time means another thing
    /// then.
    pub(crate) encoder_pipelined: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Profile {
    pub(crate) version: u32,
    pub(crate) context: Context,
    pub(crate) sessions: u32,
    pub(crate) length_ms: u64,
    /// The least and the most the mode can use, `0` when the host did not say.
    pub(crate) rates_kbps: (u32, u32),
    pub(crate) encoder: Stage,
    /// No frames for a client that never says when a picture is out.
    pub(crate) decoder: Stage,
    pub(crate) link: Link,
    pub(crate) rule: Rule,
}

/// The times of an encoder or a decoder, microseconds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Stage {
    pub(crate) frames: u64,
    /// By powers of two of 4 KB.
    pub(crate) sizes: BTreeMap<u32, Size>,
    /// A frame past it was never seen.
    pub(crate) largest_bytes: u64,
    /// How far the usual time moved from the session's, down and up, by the session's tenths.
    /// The times in `sizes` are without it.
    pub(crate) drift_us: (f64, f64),
    /// What frames took that stood over three intervals alone. `sizes` leaves out these and the
    /// ones that waited behind them.
    pub(crate) hitches_us: Sketch,
    /// The whole stay while the frame rate holds.
    pub(crate) stay_us: Sketch,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Size {
    /// Of all its frames together.
    pub(crate) bytes: u64,
    /// In sessions where the stage took one frame at a time: the time after the way in and after
    /// the way out of the frame before.
    pub(crate) single_us: Sketch,
    /// In sessions where it worked on several at once: the whole stay.
    pub(crate) several_us: Sketch,
    /// Frames inside once one of this size is in, while the frame rate holds.
    pub(crate) inside: BTreeMap<u32, u64>,
    /// From the way out of the frame before to this one's, where both went in under half an
    /// interval apart.
    pub(crate) close_us: Sketch,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Link {
    /// Speed of a frame's packets past the first read, where they came slower than they left.
    pub(crate) speed_kbps: Sketch,
    /// How long nothing came, and from one such time's end to the next.
    pub(crate) stall_us: Sketch,
    pub(crate) between_stalls_us: Sketch,
    /// Packets of the frames that were reported, and those that never came.
    pub(crate) packets: u64,
    pub(crate) lost_packets: u64,
}

/// What the rule did, from the decisions the host wrote. Empty where the host's rule did not run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Rule {
    /// Milliseconds each stage set the rate.
    pub(crate) bound_ms: BTreeMap<String, u64>,
    /// Milliseconds each reason was shown.
    pub(crate) shown_ms: BTreeMap<String, u64>,
    /// Falls of the rate by over a twentieth, by the stage and the reason after them.
    pub(crate) cuts: BTreeMap<String, u32>,
}

/// One frame's way through a stage.
struct Pass {
    into_us: f64,
    out_us: f64,
    bytes: f64,
}

impl Profile {
    /// The profile of one file. A session's later files count no session. `None` when the record names no mode.
    pub(crate) fn of(record: &Record) -> Option<Profile> {
        let c = record.entries.iter().rev().find_map(|(_, e)| match e {
            Entry::Config(c) => Some(c),
            _ => None,
        })?;
        let interval_us = 1e9 / f64::from(c.refresh_mhz.max(1));
        let [encoder, decoder] = passes(record).map(|p| Stage::of(&p, interval_us));
        Some(Profile {
            version: VERSION,
            context: Context {
                system: c.client_os.clone(),
                codec: c.codec.clone(),
                encoder: c.encoder.clone(),
                width: c.width,
                height: c.height,
                refresh_hz: (c.refresh_mhz + 500) / 1000,
                encoder_pipelined: encoder.sizes.values().any(|of| of.several_us.count() > 0),
            },
            sessions: u32::from(record.part == 0),
            length_ms: record.entries.last().map_or(0, |(at, _)| at / 1000),
            rates_kbps: (c.lower_kbps.unwrap_or(0), c.upper_kbps.unwrap_or(0)),
            encoder,
            decoder,
            link: Link::of(record),
            rule: Rule::of(record),
        })
    }

    /// Adds what another session of the same context measured. `false` for another context.
    pub(crate) fn merge(&mut self, from: &Profile) -> bool {
        if self.context != from.context {
            return false;
        }
        self.sessions += from.sessions;
        self.length_ms += from.length_ms;
        let (low, high) = from.rates_kbps;
        self.rates_kbps = (self.rates_kbps.0.max(low), self.rates_kbps.1.max(high));
        self.encoder.merge(&from.encoder);
        self.decoder.merge(&from.decoder);
        let (link, other) = (&mut self.link, &from.link);
        link.speed_kbps.merge(&other.speed_kbps);
        link.stall_us.merge(&other.stall_us);
        link.between_stalls_us.merge(&other.between_stalls_us);
        link.packets += other.packets;
        link.lost_packets += other.lost_packets;
        sum(&mut self.rule.bound_ms, &from.rule.bound_ms);
        sum(&mut self.rule.shown_ms, &from.rule.shown_ms);
        sum(&mut self.rule.cuts, &from.rule.cuts);
        true
    }

    pub(crate) fn write(&self) -> String {
        serde_json::to_string_pretty(self).expect("a profile is plain data") + "\n"
    }

    pub(crate) fn read(text: &str) -> Result<Profile, String> {
        let profile: Profile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        match profile.version {
            VERSION => Ok(profile),
            v => Err(format!("profile format {v}, this reader knows {VERSION}")),
        }
    }
}

/// The ways of all frames through the encoder and the decoder. The first frame starts both, so
/// its times are not theirs.
fn passes(record: &Record) -> [Vec<Pass>; 2] {
    let mut encoder = vec![];
    let mut decoder: BTreeMap<u32, (f64, Option<u64>, Option<u64>)> = BTreeMap::new();
    for (at_us, entry) in &record.entries {
        match entry {
            Entry::Sent(s) => {
                let bytes = s.bytes() as f64;
                decoder.insert(s.index, (bytes, None, None));
                // A repeat has no time of its own.
                if let Some(us) = s.encode_stay_us.or(s.encode_us).filter(|_| !s.repeat) {
                    let out_us = start_us(*at_us, s);
                    let into_us = out_us - f64::from(us);
                    encoder.push(Pass {
                        into_us,
                        out_us,
                        bytes,
                    });
                }
            }
            Entry::HandedToDecoder(t) => {
                decoder.entry(t.index).and_modify(|f| f.1 = t.at_us);
            }
            Entry::PictureOut(t) => {
                decoder.entry(t.index).and_modify(|f| f.2 = t.at_us);
            }
            _ => {}
        }
    }
    let decoder = decoder.into_values().filter_map(|(bytes, into, out)| {
        let (into_us, out_us) = (into? as f64, out? as f64);
        (out_us >= into_us).then_some(Pass {
            into_us,
            out_us,
            bytes,
        })
    });
    [encoder, decoder.collect()].map(|p: Vec<Pass>| p.into_iter().skip(1).collect())
}

/// When the first packet of a frame left, by the entry written at its last.
fn start_us(at_us: u64, sent: &Sent) -> f64 {
    at_us as f64 - f64::from(sent.runs.end_us())
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

impl Stage {
    fn of(passed: &[Pass], interval_us: f64) -> Stage {
        let mut stage = Stage::default();
        let (Some(first), Some(last)) = (passed.first(), passed.last()) else {
            return stage;
        };
        // The frame's place, and whether it found another inside.
        let (mut usual, mut free_us, mut hitch_ends_us) = (vec![], f64::MIN, f64::MIN);
        let mut inside = VecDeque::new();
        let mut before_us = f64::MIN;
        let size = |bytes: f64| (bytes / 4e3).max(1.0).log2().ceil() as u32;
        for (i, p) in passed.iter().enumerate() {
            let stay_us = p.out_us - p.into_us;
            let after_us = p.out_us - p.into_us.max(free_us);
            let is_behind = p.into_us < free_us;
            stage.frames += 1;
            stage.largest_bytes = stage.largest_bytes.max(p.bytes as u64);
            if after_us > 3.0 * interval_us {
                stage.hitches_us.add(after_us);
                hitch_ends_us = p.out_us;
            } else if p.into_us >= hitch_ends_us {
                usual.push((i, is_behind, stay_us, after_us));
            }
            inside.retain(|out: &f64| *out > p.into_us);
            let apart_us = p.into_us - before_us;
            if apart_us < 1.5 * interval_us {
                stage.stay_us.add(stay_us);
                let of = stage.sizes.entry(size(p.bytes)).or_default();
                *of.inside.entry(inside.len() as u32 + 1).or_default() += 1;
            }
            if is_behind && apart_us < 0.5 * interval_us {
                let of = stage.sizes.entry(size(p.bytes)).or_default();
                of.close_us.add(p.out_us - free_us);
            }
            inside.push_back(p.out_us);
            (before_us, free_us) = (p.into_us, free_us.max(p.out_us));
        }

        // A frame that usually stays over an interval while the frame rate holds, or that comes out
        // sooner behind another than alone, was not worked on alone.
        let after = |behind| {
            let of = usual.iter().filter(|u| u.1 == behind);
            median(of.map(|u| u.3).collect())
        };
        let sooner = usual.iter().any(|u| u.1) && after(true) < after(false);
        let several = sooner || stage.stay_us.quantile(0.5) > Some(interval_us);

        let mut counts = BTreeMap::<u32, usize>::new();
        for (i, ..) in &usual {
            *counts.entry(size(passed[*i].bytes)).or_default() += 1;
        }
        // The smallest frames say how the base moved: their size costs nothing.
        let base = counts.iter().find(|(_, n)| **n >= ENOUGH);
        let base = base.map(|(size, _)| *size);
        let length_us = (last.into_us - first.into_us).max(1.0);
        let tenth = |i: usize| (10.0 * (passed[i].into_us - first.into_us) / length_us) as usize;
        let mut tenths = vec![vec![]; 11];
        for (i, _, stay_us, _) in &usual {
            if Some(size(passed[*i].bytes)) == base {
                tenths[tenth(*i)].push(*stay_us);
            }
        }
        let all = median(tenths.concat());
        let moved = |v: Vec<f64>| match v.len() {
            0..ENOUGH => 0.0,
            _ => median(v) - all,
        };
        let moved: Vec<f64> = tenths.into_iter().map(moved).collect();
        for m in &moved {
            stage.drift_us = (m.min(stage.drift_us.0), m.max(stage.drift_us.1));
        }

        for (i, _, stay_us, after_us) in usual {
            let of = stage.sizes.entry(size(passed[i].bytes)).or_default();
            of.bytes += passed[i].bytes as u64;
            let moved = moved[tenth(i)];
            if several {
                of.several_us.add(stay_us - moved);
            } else {
                of.single_us.add(after_us - moved);
            }
        }
        stage
    }

    fn merge(&mut self, from: &Stage) {
        self.frames += from.frames;
        for (size, other) in &from.sizes {
            let of = self.sizes.entry(*size).or_default();
            of.bytes += other.bytes;
            of.single_us.merge(&other.single_us);
            of.several_us.merge(&other.several_us);
            sum(&mut of.inside, &other.inside);
            of.close_us.merge(&other.close_us);
        }
        self.largest_bytes = self.largest_bytes.max(from.largest_bytes);
        let (down, up) = from.drift_us;
        self.drift_us = (self.drift_us.0.min(down), self.drift_us.1.max(up));
        self.hitches_us.merge(&from.hitches_us);
        self.stay_us.merge(&from.stay_us);
    }

    /// Frames of every size inside at once, reached by one in a hundred.
    pub(crate) fn holds(&self) -> usize {
        let mut inside = BTreeMap::new();
        for of in self.sizes.values() {
            sum(&mut inside, &of.inside);
        }
        reached(&inside)
    }

    /// Smallest first, without the sizes that too few frames had.
    pub(crate) fn usual_sizes(&self) -> impl Iterator<Item = &Size> {
        (self.sizes.values()).filter(|of| of.times().0.count() >= ENOUGH as u64)
    }
}

/// The least count that at most one in a hundred is above.
fn reached(inside: &BTreeMap<u32, u64>) -> usize {
    let above = |n: u32| inside.range(n + 1..).map(|(_, c)| c).sum::<u64>();
    let all: u64 = inside.values().sum();
    let enough = inside.keys().find(|n| above(**n) * 100 <= all);
    enough.map_or(1, |n| *n as usize)
}

impl Size {
    /// The size of a frame, KB.
    pub(crate) fn kb(&self) -> f64 {
        let frames = self.single_us.count() + self.several_us.count();
        self.bytes as f64 / frames.max(1) as f64 / 1e3
    }

    /// What frames took, and how many were worked on at once: what most of them say.
    pub(crate) fn times(&self) -> (&Sketch, usize) {
        if self.several_us.count() > self.single_us.count() {
            (&self.several_us, reached(&self.inside).max(2))
        } else {
            (&self.single_us, 1)
        }
    }
}

impl Link {
    fn of(record: &Record) -> Link {
        let mut link = Link::default();
        let mut sent = BTreeMap::new();
        // Delays of the last seconds that no later one is under.
        let mut least = VecDeque::<(f64, f64)>::new();
        let mut stall: Option<(f64, f64)> = None;
        for (at_us, entry) in &record.entries {
            let a = match entry {
                Entry::Sent(s) => {
                    sent.insert(s.index, (*at_us, *s));
                    continue;
                }
                Entry::Arrival(a) => a,
                _ => continue,
            };
            let Some((at_us, s)) = sent.remove(&a.index) else {
                continue;
            };
            if let Some(packets) = a.packets {
                link.packets += u64::from(s.packets);
                link.lost_packets += u64::from(s.packets.saturating_sub(packets.into()));
            }
            let Some(first_us) = a.first_read_us else {
                continue;
            };
            let left_us = start_us(at_us, &s);
            let delay_us = first_us as f64 - left_us;
            while least.back().is_some_and(|l| l.1 >= delay_us) {
                least.pop_back();
            }
            least.push_back((left_us, delay_us));
            while least[0].0 < left_us - USUAL_US {
                least.pop_front();
            }
            let wait_us = delay_us - least[0].1;
            if wait_us > STALL_US {
                let until_us = left_us + wait_us;
                match &mut stall {
                    Some((_, end_us)) if left_us <= *end_us => *end_us = end_us.max(until_us),
                    _ => {
                        if let Some((from_us, end_us)) = stall.replace((left_us, until_us)) {
                            link.stall_us.add(end_us - from_us);
                            link.between_stalls_us.add(left_us - end_us);
                        }
                    }
                }
            } else if let (Some(span_us), Some(bytes)) = (a.span_us, a.later_bytes) {
                let kbps = f64::from(bytes) * 8e3 / f64::from(span_us.max(1));
                let paced = s.pace_kbps > 0 && kbps > 0.9 * f64::from(s.pace_kbps);
                // Under sixteen packets the clock's own steps say as much as the link.
                if !paced && bytes > 16 * 1200 {
                    link.speed_kbps.add(kbps);
                }
            }
        }
        if let Some((from_us, end_us)) = stall {
            link.stall_us.add(end_us - from_us);
        }
        link
    }
}

impl Rule {
    fn of(record: &Record) -> Rule {
        let mut rule = Rule::default();
        let mut before: Option<(u64, &Decision)> = None;
        let end_us = record.entries.last().map_or(0, |(at_us, _)| *at_us);
        let decided = record.entries.iter().filter_map(|(at_us, e)| match e {
            Entry::Decision(d) => Some((*at_us, d)),
            _ => None,
        });
        for (at_us, d) in decided {
            if let Some((from_us, last)) = before.replace((at_us, d)) {
                rule.lasted(last, at_us - from_us);
                if f64::from(d.target) < 0.95 * f64::from(last.target) {
                    *rule
                        .cuts
                        .entry(format!("{:?} {:?}", d.stage, d.why))
                        .or_default() += 1;
                }
            }
        }
        if let Some((from_us, last)) = before {
            rule.lasted(last, end_us.saturating_sub(from_us));
        }
        rule
    }

    fn lasted(&mut self, d: &Decision, us: u64) {
        *self.bound_ms.entry(format!("{:?}", d.stage)).or_default() += us / 1000;
        *self.shown_ms.entry(format!("{:?}", d.why)).or_default() += us / 1000;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abr::record::read;

    /// `PUNKTFUNK_ABR_RECORDS` lists records as a `PATH` does, and `PUNKTFUNK_ABR_PROFILE_DIR`
    /// names the folder for one profile per context.
    #[test]
    #[ignore = "reads session records named in PUNKTFUNK_ABR_RECORDS"]
    fn profiles_of_records() {
        let files = std::env::var_os("PUNKTFUNK_ABR_RECORDS").expect("PUNKTFUNK_ABR_RECORDS");
        let dir = std::env::var_os("PUNKTFUNK_ABR_PROFILE_DIR").expect("PUNKTFUNK_ABR_PROFILE_DIR");
        let mut profiles: Vec<Profile> = vec![];
        for file in std::env::split_paths(&files) {
            let record = read(&std::fs::read(&file).expect("read record")).expect("parse record");
            let Some(of) = Profile::of(&record) else {
                continue;
            };
            if !profiles.iter_mut().any(|p| p.merge(&of)) {
                profiles.push(of);
            }
        }
        for (i, p) in profiles.iter().enumerate() {
            let c = &p.context;
            let system = if c.system.is_empty() {
                "unknown"
            } else {
                &c.system
            };
            let (w, h, hz, codec) = (c.width, c.height, c.refresh_hz, &c.codec);
            let path =
                std::path::Path::new(&dir).join(format!("{i}-{system}-{w}x{h}-{hz}-{codec}.json"));
            std::fs::write(path, p.write()).expect("write profile");
        }
    }

    /// Two sessions of one device as one: the same kind of profile, whichever came first.
    #[test]
    fn merges_and_reads_back() {
        let read = |text| Profile::read(text).expect("parse profile");
        let small = read(include_str!(
            "../../../testdata/stage-profiles/macos-5120x1440-240-hevc.json"
        ));
        let large = read(include_str!(
            "../../../testdata/stage-profiles/macos-5120x1440-240-hevc-large.json"
        ));
        let pipelined = read(include_str!(
            "../../../testdata/stage-profiles/macos-5120x1440-240-hevc-long.json"
        ));
        let (mut both, mut other) = (small.clone(), large.clone());
        assert!(both.merge(&large) && other.merge(&small));
        assert_eq!(both, other);
        assert_eq!(read(&both.write()), both);
        assert_eq!(both.sessions, 2);
        let frames = small.encoder.frames + large.encoder.frames;
        assert_eq!(both.encoder.frames, frames);
        // Frames that only one session had keep their times.
        let largest = |p: &Profile| {
            p.decoder
                .usual_sizes()
                .last()
                .map(|of| of.several_us.clone())
        };
        assert_eq!(largest(&both), largest(&large));

        assert!(!both.merge(&pipelined), "the encoder worked another way");
        let version = VERSION + 1;
        let later = Profile { version, ..small };
        assert!(Profile::read(&later.write()).is_err());
    }
}
