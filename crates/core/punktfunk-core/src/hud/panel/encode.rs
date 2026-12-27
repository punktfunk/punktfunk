//! A [`Panel`] as text for the toolkits outside Rust, and the vectors that hold their decoders
//! to it.
//!
//! `clients/shared/stats-panel-vectors.json` is the output of the cases below. After a deliberate
//! change, rewrite it with `cargo test -p punktfunk-core --features quic --lib write_panel_vectors
//! -- --ignored` and review the diff.

use super::{Battery, ChartKind, HudLine, Key, Panel, Section};

/// `panel` as text, for a toolkit outside Rust to draw: the form that crosses the C ABI and JNI.
///
/// One record per line: a tag, then its fields, split by tabs. A field can be empty.
/// - `chip` or `grid` is the first record. A chip holds `field <text>` records. A grid holds
///   `player <text>`, `mode <text>`, `fact <text>`, `preset <text>` and three `column` records.
/// - `section <title> <note>` belongs to the last `column`, `chart <kind> <top>` and
///   `row <role> <key> <label> <value> <unit>` to the last `section`, `series <key> <points>` to
///   the last `chart`, `pair <label> <value>` to the last `row`.
/// - `battery <percent> <1 = low>` and `note <role> <text>` belong to the whole panel.
/// - `<kind>` is `frames`, `stack`, `link` or `load`. `<key>` is `received`, `presented`, `host`,
///   `network`, `host_network`, `decode`, `display`, `bitrate`, `target`, `lost`, `gpu` or `cpu`,
///   and empty for a row that names no series. `<role>` is the code of [`Role`](super::Role).
/// - `<points>` are split by spaces, the newest last, at most 60. `-` = not measured.
///
/// A name or a code never changes its meaning. A decoder skips a tag, a kind or a key it does not
/// know and the fields past the ones it knows, so a later record does not break an older app. A
/// control character in a text, a tab or a line break among them, becomes a space.
pub fn encode_panel(panel: &Panel) -> String {
    let mut out = Records(String::new());
    match panel {
        Panel::Chip(c) => {
            out.push("chip", &[]);
            out.each("field", &c.fields);
            out.battery(c.battery);
            out.notes(&c.notes);
        }
        Panel::Grid(g) => {
            out.push("grid", &[]);
            out.each("player", &g.head.player);
            out.push("mode", &[&g.head.mode]);
            out.each("fact", &g.head.facts);
            out.each("preset", &g.head.preset);
            out.battery(g.head.battery);
            for column in &g.columns {
                out.push("column", &[]);
                column.iter().for_each(|s| out.section(s));
            }
            out.notes(&g.foot);
        }
    }
    out.0
}

struct Records(String);

impl Records {
    fn push(&mut self, tag: &str, fields: &[&str]) {
        self.0.push_str(tag);
        for f in fields {
            self.0.push('\t');
            self.0.push_str(&f.replace(char::is_control, " "));
        }
        self.0.push('\n');
    }

    fn each<'a>(&mut self, tag: &str, texts: impl IntoIterator<Item = &'a String>) {
        texts.into_iter().for_each(|t| self.push(tag, &[t]));
    }

    fn battery(&mut self, battery: Option<Battery>) {
        if let Some(b) = battery {
            let low = if b.is_low() { "1" } else { "0" };
            self.push("battery", &[&b.percent.to_string(), low]);
        }
    }

    fn notes(&mut self, notes: &[HudLine]) {
        for n in notes {
            self.push("note", &[&(n.role as u8).to_string(), &n.text]);
        }
    }

    fn section(&mut self, s: &Section) {
        self.push("section", &[s.title, s.note.as_deref().unwrap_or("")]);
        if let Some(c) = &s.chart {
            self.push("chart", &[kind(c.kind), &number(c.top)]);
            for line in &c.series {
                let points = line.points.iter();
                let points: Vec<String> = points.map(|p| p.map_or("-".into(), number)).collect();
                self.push("series", &[key(line.key), &points.join(" ")]);
            }
        }
        for r in &s.rows {
            let role = (r.role as u8).to_string();
            let key = r.key.map_or("", key);
            self.push("row", &[&role, key, r.label, &r.value, r.unit]);
            for (label, value) in &r.pairs {
                self.push("pair", &[label, value]);
            }
        }
    }
}

/// At most two decimals: `120`, `48.2`, `6.04`.
fn number(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn kind(k: ChartKind) -> &'static str {
    match k {
        ChartKind::Frames => "frames",
        ChartKind::Stack => "stack",
        ChartKind::Link => "link",
        ChartKind::Load => "load",
    }
}

fn key(k: Key) -> &'static str {
    match k {
        Key::Received => "received",
        Key::Presented => "presented",
        Key::Host => "host",
        Key::Network => "network",
        Key::HostNetwork => "host_network",
        Key::Decode => "decode",
        Key::Display => "display",
        Key::Bitrate => "bitrate",
        Key::Target => "target",
        Key::Lost => "lost",
        Key::Gpu => "gpu",
        Key::Cpu => "cpu",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{history, snapshot};
    use super::super::{panel, StatsVerbosity};
    use super::*;
    use crate::hud::{Extra, Role, StatsSnapshot, Summary};
    use serde_json::{json, Value};
    use StatsVerbosity::{Compact, Detailed, Normal};

    const FILE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../clients/shared/stats-panel-vectors.json"
    );

    /// The third second of a session on a low battery that just lost frames.
    fn last() -> StatsSnapshot {
        let mut s = snapshot();
        s.pad_slots = 0b10;
        s.lost = 3;
        s.battery = s.battery.map(|b| Battery { percent: 18, ..b });
        s.extras = vec![
            Extra {
                text: "weak network".into(),
                tier: Compact,
                advanced_only: false,
                role: Role::Warn,
            },
            Extra::detail("present: mailbox"),
        ];
        s
    }

    fn cases() -> Vec<(&'static str, String)> {
        let s = last();
        // Nothing is on the glass yet and the host does not report its load.
        let mut first = s.clone();
        (first.lost, first.presented) = (0, None);
        first.display = Summary::default();
        first.host_load.cpu_pct = None;
        // The target before Automatic lowered it.
        let mut second = s.clone();
        (second.lost, second.target_kbps, second.bytes) = (0, 80_000, 9_130_000);
        let h = history(&[&first, &second, &s]);
        [
            ("compact", Compact, false),
            ("normal-standard", Normal, false),
            ("normal-advanced", Normal, true),
            ("detailed-standard", Detailed, false),
            ("detailed-advanced", Detailed, true),
        ]
        .map(|(name, tier, advanced)| {
            let p = pf_l10n::with_language("en", || panel(&s, &h, tier, advanced));
            (name, encode_panel(&p.unwrap()))
        })
        .into()
    }

    fn vectors() -> Value {
        let cases = cases()
            .into_iter()
            .map(|(name, text)| json!({ "name": name, "lines": text.lines().collect::<Vec<_>>() }));
        json!({
            "$comment": "The statistics panel as text, one case per size and vocabulary, in English. Written by punktfunk-core's hud::encode_panel, whose comment is the format; the Kotlin and Swift decoders replay it. The encoded text is every line of `lines` with a line feed after it. Never edited by hand: hud/panel/encode.rs says how to rewrite it.",
            "cases": cases.collect::<Vec<_>>(),
        })
    }

    #[test]
    fn the_checked_in_vectors_are_what_the_panel_encodes() {
        let raw = include_str!("../../../../../../clients/shared/stats-panel-vectors.json");
        let file: Value = serde_json::from_str(raw).expect("vector file parses");
        assert!(
            file == vectors(),
            "clients/shared/stats-panel-vectors.json is stale: rewrite it (module doc) and review the diff"
        );
    }

    #[test]
    #[ignore = "rewrites clients/shared/stats-panel-vectors.json"]
    fn write_panel_vectors() {
        let text = serde_json::to_string_pretty(&vectors()).expect("serialize") + "\n";
        std::fs::write(FILE, text).expect("write the vector file");
    }

    /// A preset or a screen is named by a person or a host, so its text can hold anything.
    #[test]
    fn a_text_cannot_break_a_record() {
        let mut s = last();
        s.preset = Some("TV\tden\nrow\r\u{85}x".into());
        let text = encode_panel(&panel(&s, &history(&[&s]), Normal, false).unwrap());
        assert!(text.contains("\npreset\tTV den row  x\n"), "{text}");
    }

    #[test]
    fn a_number_is_short() {
        for (v, want) in [(0.0, "0"), (120.0, "120"), (48.2, "48.2"), (6.036, "6.04")] {
            assert_eq!(number(v), want);
        }
    }
}
