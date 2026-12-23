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
    let mut told = None;
    for (at_us, decision) in decisions(record) {
        let d = Decision::from(&decision);
        let tells = Some((d.target, d.stage, d.why, d.hold_video));
        if std::mem::replace(&mut told, tells) != tells || decision.trouble {
            entries.push((at_us, Entry::Decision(d)));
        }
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
