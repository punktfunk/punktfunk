//! A record run through the rule: what it would have decided from the same facts.

use super::*;
use crate::abr::frame_rule::Host;
use crate::abr::rule_feed::{port, RuleFeed};

/// Every decision the rule takes on the record's facts, after its time in microseconds.
pub(crate) fn decisions(record: &Record) -> Vec<(u64, frame_rule::Decision)> {
    let config = record.entries.iter().find_map(|(_, e)| match e {
        Entry::Config(c) => Some(c),
        _ => None,
    });
    let mut host = Host::new(config.and_then(|c| port(c.host_link)));
    let mut feed = RuleFeed::new(0, 0.0);
    let mut out = Vec::new();
    for (at_us, entry) in &record.entries {
        let (next, decision) = feed.step(host, *at_us, entry);
        host = next;
        out.extend(decision.map(|d| (*at_us, d)));
    }
    out
}

/// [`timeline`] with the decisions the rule takes on the record's facts in place of those the
/// file holds: one line when the target, the stage, the reason or the hold changes, and one at
/// each trouble.
pub fn replay(record: &Record) -> String {
    let mut replayed = record.clone();
    let entries = &mut replayed.entries;
    entries.retain(|(_, e)| !matches!(e, Entry::Decision(_)));
    let mut told = Told::default();
    for (at_us, decision) in decisions(record) {
        let told = told.take(&decision);
        entries.extend(told.map(|d| (at_us, Entry::Decision(d))));
    }
    // Stable, so a decision stays behind the entries of its own moment.
    entries.sort_by_key(|(at_us, _)| *at_us);
    let mut out = String::from(
        "replayed alone: a session that shared its path ran beside others this file does not hold\n",
    );
    if record.part > 0 {
        out.push_str(
            "an earlier file has the session's start: the rule starts anew with this one\n",
        );
    }
    out + &timeline(&replayed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// `PUNKTFUNK_ABR_RECORDS` lists files as a `PATH` does. A line per file: the seconds each
    /// stage bound the rate, the seconds a stage was named too slow, and the lowest rate asked.
    #[test]
    #[ignore = "reads session records named in PUNKTFUNK_ABR_RECORDS"]
    fn what_binds_in_records() {
        let files = std::env::var_os("PUNKTFUNK_ABR_RECORDS").expect("PUNKTFUNK_ABR_RECORDS");
        for file in std::env::split_paths(&files) {
            let record = read(&std::fs::read(&file).expect("read record")).expect("parse record");
            let is_sent = |(at_us, e): &(u64, Entry)| matches!(e, Entry::Sent(_)).then_some(*at_us);
            let from = record.entries.iter().find_map(is_sent).unwrap_or(0);
            let taken = decisions(&record);
            let mut seconds = BTreeMap::<String, f64>::new();
            let mut lowest = f64::INFINITY;
            let mut told = Told::default();
            let entries = taken.iter().filter(|(_, d)| told.take(d).is_some()).count();
            let reasons = taken
                .windows(2)
                .filter(|w| w[0].1.why != w[1].1.why)
                .count();
            let minutes = taken.last().map_or(0, |d| d.0.saturating_sub(from)) as f64 / 60e6;
            for pair in taken.windows(2).filter(|pair| pair[0].0 >= from) {
                let [(at, d), (next, _)] = pair else { continue };
                let lasts = next.saturating_sub(*at) as f64 / 1e6;
                *seconds.entry(format!("{:?}", d.stage)).or_default() += lasts;
                if matches!(
                    d.why,
                    frame_rule::Why::EncoderSlow | frame_rule::Why::DecoderSlow
                ) {
                    *seconds.entry(format!("{:?}", d.why)).or_default() += lasts;
                }
                lowest = lowest.min(d.target / d.budget * d.rate_bps / 1e6);
            }
            let seconds: Vec<_> = seconds.iter().map(|(k, s)| format!("{k} {s:.1}")).collect();
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            println!(
                "{name}: {} | lowest {lowest:.1} Mbit/s | {:.0} entries, {:.0} reasons a minute",
                seconds.join(", "),
                entries as f64 / minutes,
                reasons as f64 / minutes
            );
        }
    }
}
