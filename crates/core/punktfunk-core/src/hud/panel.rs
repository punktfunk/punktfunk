//! The overlay as a structure a client lays out itself: a second form of the snapshot
//! [`format`](super::format) writes as text.
//!
//! Compact is a [`Chip`] of fields. Normal and Detailed are a [`Grid`]: a head of stream facts,
//! three columns of sections and a foot of notes. Detailed adds a chart to a section, drawn from
//! the [`History`], more rows, and the figures that belong to a row as pairs under it.
//!
//! Both forms read their figures through the same helpers, and
//! `every_row_says_what_the_text_says` holds them together. A row is there while its figure is
//! measured, whatever its value, so a figure that reaches zero never resizes the panel.

use super::{
    advanced_stages, audio_format, battery, chroma_field, clock_suspect, codec_field,
    compact_fields, decode_inside_display, decoder_field, display_split, excluded_floor, extras,
    headline, mode_parts, ms, player_label, rate_cut, rate_line, screen_field, standard_host,
    standard_stages, text, Battery, History, HudLine, Role, Sample, StatsSnapshot, StatsVerbosity,
};
use pf_l10n::client as m;

mod encode;
pub use encode::encode_panel;

#[derive(Clone, PartialEq, Debug)]
pub enum Panel {
    /// Compact.
    Chip(Chip),
    /// Normal and Detailed.
    Grid(Grid),
}

/// One line of fields.
#[derive(Clone, PartialEq, Debug)]
pub struct Chip {
    /// The player label where there is one, then the text form's Compact fields.
    pub fields: Vec<String>,
    /// Set only while the device runs on a low battery.
    pub battery: Option<Battery>,
    /// The platform's own lines at Compact, such as a weak-network warning.
    pub notes: Vec<HudLine>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Grid {
    pub head: Head,
    /// Left to right: frames, latency, link. A column without a figure is empty.
    pub columns: [Vec<Section>; 3],
    /// Whole sentences and platform lines, often none.
    pub foot: Vec<HudLine>,
}

/// What the stream is. The preset and the battery belong at the right end.
#[derive(Clone, PartialEq, Debug)]
pub struct Head {
    /// The controller slots this session holds ([`player_label`]).
    pub player: Option<String>,
    /// `2560×1440 · 120 Hz`.
    pub mode: String,
    pub facts: Vec<String>,
    pub preset: Option<String>,
    /// Set only while the device runs on its battery.
    pub battery: Option<Battery>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Section {
    pub title: &'static str,
    /// Shown after the title: the unit every row shares, or what the figures are.
    pub note: Option<String>,
    /// Detailed only.
    pub chart: Option<Chart>,
    pub rows: Vec<Row>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Row {
    pub label: &'static str,
    pub value: String,
    /// Empty where the section's note carries it, and for a plain count.
    pub unit: &'static str,
    /// [`Role::Warn`] while the number is a fault, else [`Role::Primary`].
    pub role: Role,
    /// The series of the section's chart that this row names.
    pub key: Option<Key>,
    /// Label and value of each figure that belongs to this row. Detailed only.
    pub pairs: Vec<(&'static str, String)>,
}

impl Row {
    fn new(label: &'static str, value: String, unit: &'static str) -> Row {
        Row {
            label,
            value,
            unit,
            role: Role::Primary,
            key: None,
            pairs: Vec::new(),
        }
    }

    fn key(self, key: Key) -> Row {
        Row {
            key: Some(key),
            ..self
        }
    }

    fn pairs(self, pairs: impl IntoIterator<Item = (&'static str, String)>) -> Row {
        Row {
            pairs: pairs.into_iter().collect(),
            ..self
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Chart {
    pub kind: ChartKind,
    /// The value at the chart's top edge, never under 1. A point above it is drawn at the edge.
    pub top: f32,
    /// In the order of the rows that name them. A stack's first series is the lowest.
    pub series: Vec<Series>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChartKind {
    /// Frame rates against the refresh rate.
    Frames,
    /// Latency stages on top of each other: the upper edge is their sum.
    Stack,
    /// The bitrate against its target. [`Key::Lost`] marks the seconds that lost frames.
    Link,
    /// Percentages.
    Load,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Series {
    pub key: Key,
    /// One per sample of the [`History`], oldest first, so the newest is the last of at most
    /// [`History::LEN`]. `None` = not measured in that second.
    pub points: Vec<Option<f32>>,
}

/// A figure a chart draws, in the unit its row shows. `Lost` is a count of frames.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Received,
    Presented,
    Host,
    Network,
    HostNetwork,
    Decode,
    Display,
    Bitrate,
    Target,
    Lost,
    Gpu,
    Cpu,
}

/// A latency chart's lowest top, ms, so that a fast link does not draw noise at full height.
const LATENCY_TOP_MS: f32 = 12.0;
/// Air above the kept minute's highest target or bitrate.
const LINK_HEADROOM: f32 = 1.2;

/// The overlay for `s` at `tier` as a structure, in the Advanced vocabulary when `advanced`.
/// `None` at Off.
pub fn panel(
    s: &StatsSnapshot,
    history: &History,
    tier: StatsVerbosity,
    advanced: bool,
) -> Option<Panel> {
    let detailed = tier == StatsVerbosity::Detailed;
    let view = View {
        s,
        history,
        advanced,
        detailed,
    };
    match tier {
        StatsVerbosity::Off => None,
        StatsVerbosity::Compact => {
            let player = player_label(s.pad_slots);
            Some(Panel::Chip(Chip {
                fields: player
                    .into_iter()
                    .chain(compact_fields(s, advanced))
                    .collect(),
                battery: battery(s, tier),
                notes: extras(s, tier, advanced).collect(),
            }))
        }
        StatsVerbosity::Normal | StatsVerbosity::Detailed => {
            let mut columns = [
                vec![view.frames()],
                Vec::from_iter(view.latency()),
                vec![view.link()],
            ];
            if detailed {
                columns[0].extend(view.host_load());
                columns[2].extend(view.audio());
            }
            let mut foot = view.notes();
            foot.extend(extras(s, tier, advanced));
            Some(Panel::Grid(Grid {
                head: view.head(battery(s, tier)),
                columns,
                foot,
            }))
        }
    }
}

struct View<'a> {
    s: &'a StatsSnapshot,
    history: &'a History,
    advanced: bool,
    detailed: bool,
}

impl View<'_> {
    fn head(&self, battery: Option<Battery>) -> Head {
        let s = self.s;
        let (size, hz, host_renders) = mode_parts(s);
        let mut facts = Vec::from_iter(host_renders);
        facts.extend(codec_field(s));
        facts.extend(s.hdr.tag().map(String::from));
        if self.detailed || !self.advanced {
            facts.extend(decoder_field(s));
            facts.extend(chroma_field(s));
        }
        facts.extend(screen_field(s));
        Head {
            player: player_label(s.pad_slots),
            mode: format!("{size} · {hz} Hz"),
            facts,
            preset: s.preset.clone(),
            battery,
        }
    }

    fn frames(&self) -> Section {
        let s = self.s;
        let row = |label, fps: f64| Row::new(label, format!("{fps:.0}"), "");
        let mut rows = vec![row(m::overlay_label_received(), s.received_fps()).key(Key::Received)];
        if !self.advanced {
            rows.extend(s.decoded_fps().map(|v| row(m::overlay_label_decoded(), v)));
        }
        let presented = s.presented_fps();
        rows.extend(presented.map(|v| row(m::overlay_label_presented(), v).key(Key::Presented)));
        let title = m::overlay_section_frames();
        self.section(title, Some("fps".into()), rows, Some(ChartKind::Frames))
    }

    /// `None` until the window measured a latency.
    fn latency(&self) -> Option<Section> {
        let (note, rows) = if self.advanced {
            self.advanced_latency()?
        } else {
            (m::overlay_section_avg(), self.standard_latency())
        };
        let title = m::overlay_section_latency();
        let note = Some(format!("ms · {note}"));
        (!rows.is_empty()).then(|| self.section(title, note, rows, Some(ChartKind::Stack)))
    }

    fn standard_latency(&self) -> Vec<Row> {
        let st = standard_stages(self.s);
        let (host, ml) = (standard_host(self.s), &self.s.moonlight);
        let spread = [
            (m::overlay_label_min(), ms(host.min_us)),
            (m::overlay_label_max(), ms(host.max_us)),
        ];
        let split = ml.render.is_measured().then(|| {
            [
                (m::overlay_label_queue(), ms(ml.queue.mean_us)),
                (m::overlay_label_render(), ms(ml.render.mean_us)),
            ]
        });
        let host = stage(m::overlay_label_host(), st.host_us, Key::Host);
        let display = stage(m::overlay_label_display(), st.display_us, Key::Display);
        let mut rows = Vec::from_iter(host.map(|r| r.pairs(spread)));
        rows.extend(stage(m::overlay_label_decode(), st.decode_us, Key::Decode));
        rows.extend(display.map(|r| r.pairs(split.into_iter().flatten())));
        rows
    }

    /// Where the headline stops, and its rows.
    fn advanced_latency(&self) -> Option<(&'static str, Vec<Row>)> {
        let s = self.s;
        let (p50, p95, ep) = headline(s)?;
        let p95 = ("p95", ms(p95));
        let end_to_end = Row::new(m::overlay_label_end_to_end(), ms(p50), "");
        if !self.detailed {
            return Some((ep.label(), vec![end_to_end, Row::new(p95.0, p95.1, "")]));
        }
        let st = advanced_stages(s, ep);
        let host_stages = s.host_queue.is_measured().then(|| {
            [
                (m::overlay_label_queue(), ms(s.host_queue.p50_us)),
                (m::overlay_label_encode(), ms(s.host_encode.p50_us)),
                (m::overlay_label_xfer(), ms(s.host_xfer.p50_us)),
                (m::overlay_label_pace(), ms(s.host_pace.p50_us)),
            ]
        });
        let mut split = Vec::new();
        if let Some((pace, latch, os)) = display_split(s) {
            split.push((m::overlay_label_pace(), ms(pace)));
            split.push((m::overlay_label_latch(), ms(latch)));
            split.extend(os.map(|v| (m::overlay_label_os_floor(), ms(v))));
        }
        let host = stage(m::overlay_label_host(), st.host_us, Key::Host);
        let both = m::overlay_label_host_network();
        let display = stage(m::overlay_label_display(), st.display_us, Key::Display);
        let mut rows = vec![end_to_end.pairs([p95])];
        rows.extend(host.map(|r| r.pairs(host_stages.into_iter().flatten())));
        rows.extend(stage(
            m::overlay_label_network(),
            st.network_us,
            Key::Network,
        ));
        rows.extend(stage(both, st.host_network_us, Key::HostNetwork));
        rows.extend(stage(m::overlay_label_decode(), st.decode_us, Key::Decode));
        rows.extend(display.map(|r| r.pairs(split)));
        Some((ep.label(), rows))
    }

    fn link(&self) -> Section {
        let s = self.s;
        let bitrate = format!("{:.1}", s.mbps());
        let mut rows =
            vec![Row::new(m::overlay_label_bitrate(), bitrate, "Mb/s").key(Key::Bitrate)];
        if self.detailed && s.target_kbps > 0 {
            let target = format!("{:.0}", f64::from(s.target_kbps) / 1000.0);
            rows.push(Row::new(m::overlay_label_target(), target, "Mb/s").key(Key::Target));
        }
        let (lost, unit) = match s.lost_share() {
            Some(p) => (format!("{p:.1}"), "%"),
            None => (s.lost.to_string(), ""),
        };
        let mut lost = Row::new(m::overlay_label_lost(), lost, unit).key(Key::Lost);
        if s.lost > 0 {
            lost.role = Role::Warn;
        }
        rows.push(lost);
        let skipped = m::overlay_label_skipped();
        if !self.advanced {
            let share = s.skipped_pct();
            rows.extend(share.map(|p| Row::new(skipped, format!("{p:.1}"), "%")));
        } else if self.detailed {
            rows.extend(s.skipped.map(|k| Row::new(skipped, k.to_string(), "")));
            rows.push(Row::new("FEC", s.fec.to_string(), ""));
        }
        if self.detailed || !self.advanced {
            let rtt = m::overlay_label_rtt();
            rows.extend(s.rtt_us.map(|r| Row::new(rtt, ms(r), "ms")));
        }
        self.section(m::overlay_section_link(), None, rows, Some(ChartKind::Link))
    }

    /// `None` from a host that reports no load.
    fn host_load(&self) -> Option<Section> {
        let load = self.s.host_load;
        let row =
            |label, pct: Option<u8>, key| pct.map(|v| Row::new(label, v.to_string(), "").key(key));
        let mut rows = Vec::from_iter(row(m::overlay_label_gpu(), load.gpu_pct, Key::Gpu));
        rows.extend(row(m::overlay_label_cpu(), load.cpu_pct, Key::Cpu));
        let title = m::overlay_section_host_load();
        (!rows.is_empty())
            .then(|| self.section(title, Some("%".into()), rows, Some(ChartKind::Load)))
    }

    /// `None` without sound to measure.
    fn audio(&self) -> Option<Section> {
        let s = self.s;
        let mut rows = Vec::new();
        if s.audio_buffer_ms > 0 {
            let buffer = s.audio_buffer_ms.to_string();
            rows.push(Row::new(m::overlay_label_buffer(), buffer, "ms"));
            if s.av_measured || s.av_offset_ms != 0 {
                let offset = format!("{:+}", s.av_offset_ms);
                rows.push(Row::new(m::overlay_label_av_offset(), offset, "ms"));
            }
        }
        // Two rows in milliseconds share the caption's unit. A lone row keeps its own.
        let shared = rows.len() > 1 && !s.mic_used;
        if shared {
            rows.iter_mut().for_each(|r| r.unit = "");
        }
        if s.mic_used {
            let rate = format!("{:.0}", f64::from(s.mic_sent) / s.secs());
            let dropped = (m::overlay_label_dropped(), s.mic_dropped.to_string());
            rows.push(Row::new(m::overlay_label_mic(), rate, "f/s").pairs([dropped]));
        }
        let note = shared.then(|| "ms".into());
        (!rows.is_empty()).then(|| self.section(m::overlay_section_audio(), note, rows, None))
    }

    /// The text form's whole sentences, in its order.
    fn notes(&self) -> Vec<HudLine> {
        let s = self.s;
        let mut out = Vec::new();
        if self.advanced && self.detailed {
            out.extend(decode_inside_display(s));
            out.extend(excluded_floor(s));
            out.extend(clock_suspect(s));
        }
        if self.advanced && s.same_host_clock && s.endpoint().is_some() {
            out.push(text(Role::Muted, m::overlay_same_host_clock().into()));
        }
        out.extend(audio_format(s));
        if self.advanced {
            if self.detailed && s.skipped_overflow > 0 {
                let skipped = s.skipped.unwrap_or(s.skipped_overflow);
                let t = m::overlay_skipped_overflow(skipped, s.skipped_overflow);
                out.push(text(Role::Warn, t));
            }
            out.extend(rate_cut(s).map(|t| text(Role::Warn, t)));
            out.extend(rate_line(s));
        }
        out
    }

    /// Normal is the same section without its chart, the keys that name the chart's series, and
    /// the pairs.
    fn section(
        &self,
        title: &'static str,
        note: Option<String>,
        mut rows: Vec<Row>,
        kind: Option<ChartKind>,
    ) -> Section {
        if !self.detailed {
            for r in &mut rows {
                r.key = None;
                r.pairs.clear();
            }
        }
        let chart = kind.filter(|_| self.detailed).map(|kind| {
            let keys = rows.iter().filter_map(|r| r.key);
            let series: Vec<Series> = keys
                .map(|key| Series {
                    key,
                    points: self.history.samples().map(|x| self.point(key, x)).collect(),
                })
                .collect();
            Chart {
                kind,
                top: self.top(kind, &series),
                series,
            }
        });
        Section {
            title,
            note,
            chart,
            rows,
        }
    }

    fn point(&self, key: Key, x: &Sample) -> Option<f32> {
        let ms = |us: u32| us as f32 / 1000.0;
        // Standard's `display` has its floor off already, whatever the platform shaves.
        let shaves = self.advanced && self.s.shave_os_floor;
        let floor = x.os_floor_us.filter(|_| shaves).unwrap_or(0);
        let st = if self.advanced {
            &x.advanced
        } else {
            &x.standard
        };
        match key {
            Key::Received => Some(x.received_fps),
            Key::Presented => x.presented_fps,
            Key::Host => st.host_us.map(ms),
            Key::Network => st.network_us.map(ms),
            Key::HostNetwork => st.host_network_us.map(ms),
            Key::Decode => st.decode_us.map(ms),
            Key::Display => st.display_us.map(|d| ms(d.saturating_sub(floor))),
            Key::Bitrate => Some(x.mbps),
            Key::Target => x.target_mbps,
            Key::Lost => Some(x.lost as f32),
            Key::Gpu => x.host_load.gpu_pct.map(f32::from),
            Key::Cpu => x.host_load.cpu_pct.map(f32::from),
        }
    }

    fn top(&self, kind: ChartKind, series: &[Series]) -> f32 {
        let top = match kind {
            ChartKind::Frames => self.s.millihz() as f32 / 1000.0,
            ChartKind::Stack => (0..self.history.samples().len())
                .map(|i| series.iter().filter_map(|l| l.points[i]).sum())
                .fold(LATENCY_TOP_MS, f32::max),
            ChartKind::Link => {
                let samples = self.history.samples();
                let highest = samples.map(|x| x.mbps.max(x.target_mbps.unwrap_or(0.0)));
                highest.fold(0.0, f32::max) * LINK_HEADROOM
            }
            ChartKind::Load => 100.0,
        };
        top.max(1.0)
    }
}

/// A latency row that names its band of the stack, where the stage was measured.
fn stage(label: &'static str, us: Option<u32>, key: Key) -> Option<Row> {
    us.map(|us| Row::new(label, ms(us), "").key(key))
}

#[cfg(test)]
mod tests {
    use super::super::{format, join, Extra, Hdr, HostLoad, MoonlightStats, RateCut, Summary};
    use super::*;
    use StatsVerbosity::{Compact, Detailed, Normal, Off};

    fn sum(mid_us: u32, min_us: u32, max_us: u32) -> Summary {
        Summary {
            n: 100,
            mean_us: mid_us,
            min_us,
            max_us,
            p50_us: mid_us,
            p95_us: max_us,
            p99_us: max_us,
        }
    }

    /// A session that measures every figure, on a device that runs on its battery.
    pub(super) fn snapshot() -> StatsSnapshot {
        StatsSnapshot {
            window_ms: 1000,
            width: 2560,
            height: 1440,
            refresh_hz: 120,
            codec: "HEVC".into(),
            bit_depth: 10,
            hdr: Hdr::Hdr,
            decoder: "native-vulkan".into(),
            preset: Some("TV".into()),
            received: 118,
            bytes: 6_025_000,
            decoded: Some(118),
            presented: Some(117),
            target_kbps: 50_000,
            auto_rate: true,
            e2e: sum(14_200, 9000, 19_800),
            host_net: sum(9800, 9000, 12_000),
            host: sum(3100, 2000, 6000),
            net: sum(6700, 5000, 9000),
            decode: sum(2100, 2000, 3000),
            display: sum(2300, 2000, 3000),
            pace: sum(600, 500, 700),
            latch: sum(1700, 1500, 2000),
            host_queue: sum(600, 500, 700),
            host_encode: sum(1800, 1500, 2000),
            host_xfer: sum(200, 100, 300),
            host_pace: sum(500, 400, 600),
            moonlight: MoonlightStats {
                host: sum(3000, 2100, 6300),
                decode: sum(2000, 1900, 2500),
                queue: sum(1200, 1000, 1500),
                render: sum(1100, 1000, 1500),
            },
            on_glass: true,
            skipped: Some(1),
            fec: 12,
            rtt_us: Some(600),
            audio_buffer_ms: 28,
            av_offset_ms: 4,
            av_measured: true,
            mic_sent: 50,
            mic_used: true,
            host_load: HostLoad {
                gpu_pct: Some(97),
                cpu_pct: Some(43),
            },
            battery: Some(Battery {
                percent: 23,
                charging: false,
            }),
            ..StatsSnapshot::default()
        }
    }

    pub(super) fn history(windows: &[&StatsSnapshot]) -> History {
        let mut h = History::default();
        for s in windows {
            h.push(Sample::of(s, s.millihz()));
        }
        h
    }

    fn grid_of(s: &StatsSnapshot, h: &History, tier: StatsVerbosity, advanced: bool) -> Grid {
        match panel(s, h, tier, advanced) {
            Some(Panel::Grid(g)) => g,
            other => panic!("{tier:?}: {other:?}"),
        }
    }

    fn grid(s: &StatsSnapshot, tier: StatsVerbosity, advanced: bool) -> Grid {
        grid_of(s, &history(&[s]), tier, advanced)
    }

    fn chip(s: &StatsSnapshot, advanced: bool) -> Chip {
        match panel(s, &History::default(), Compact, advanced) {
            Some(Panel::Chip(c)) => c,
            other => panic!("{other:?}"),
        }
    }

    fn rows(g: &Grid) -> impl Iterator<Item = &Row> {
        g.columns.iter().flatten().flat_map(|s| &s.rows)
    }

    /// A column as lines: each section's caption, then its rows with their pairs.
    fn lines(column: &[Section]) -> Vec<String> {
        let mut out = Vec::new();
        for s in column {
            out.push(
                s.note
                    .as_ref()
                    .map_or(s.title.into(), |n| format!("{} · {n}", s.title)),
            );
            for r in &s.rows {
                let mut t = format!("{} {} {}", r.label, r.value, r.unit);
                t.truncate(t.trim_end().len());
                for (label, value) in &r.pairs {
                    t.push_str(&format!(", {label} {value}"));
                }
                out.push(t);
            }
        }
        out
    }

    fn every_grid() -> impl Iterator<Item = (StatsVerbosity, bool)> {
        [
            (Normal, false),
            (Normal, true),
            (Detailed, false),
            (Detailed, true),
        ]
        .into_iter()
    }

    #[test]
    fn normal_puts_each_figure_in_its_column() {
        let s = snapshot();
        let g = grid(&s, Normal, false);
        assert_eq!(g.head.mode, "2560×1440 · 120 Hz");
        assert_eq!(g.head.facts, ["HEVC 10-bit", "HDR", "native-vulkan"]);
        assert_eq!((g.head.player, g.head.preset), (None, s.preset.clone()));
        assert_eq!(
            lines(&g.columns[0]),
            [
                "Frames · fps",
                "received 118",
                "decoded 118",
                "presented 117"
            ]
        );
        assert_eq!(
            lines(&g.columns[1]),
            [
                "Latency · ms · avg",
                "host 3.0",
                "decode 2.0",
                "display 2.3"
            ]
        );
        assert_eq!(
            lines(&g.columns[2]),
            [
                "Link",
                "bitrate 48.2 Mb/s",
                "lost 0.0 %",
                "skipped 0.8 %",
                "rtt 0.6 ms"
            ]
        );
        assert!(g.foot.is_empty());

        let g = grid(&s, Normal, true);
        assert_eq!(g.head.facts, ["HEVC 10-bit", "HDR"]);
        assert_eq!(
            lines(&g.columns[0]),
            ["Frames · fps", "received 118", "presented 117"]
        );
        assert_eq!(
            lines(&g.columns[1]),
            [
                "Latency · ms · capture→on-glass",
                "end-to-end 14.2",
                "p95 19.8"
            ]
        );
        assert_eq!(
            lines(&g.columns[2]),
            ["Link", "bitrate 48.2 Mb/s", "lost 0.0 %"]
        );
    }

    #[test]
    fn detailed_adds_rows_pairs_and_sections() {
        let mut s = snapshot();
        let load = ["Host load · %", "gpu 97", "cpu 43"];
        let audio = [
            "Audio",
            "buffer 28 ms",
            "a/v +4 ms",
            "mic 50 f/s, dropped 0",
        ];
        let g = grid(&s, Detailed, false);
        assert_eq!(
            lines(&g.columns[0]),
            [
                &[
                    "Frames · fps",
                    "received 118",
                    "decoded 118",
                    "presented 117"
                ][..],
                &load
            ]
            .concat()
        );
        assert_eq!(
            lines(&g.columns[1]),
            [
                "Latency · ms · avg",
                "host 3.0, min 2.1, max 6.3",
                "decode 2.0",
                "display 2.3, queue 1.2, render 1.1",
            ]
        );
        let link = [
            "Link",
            "bitrate 48.2 Mb/s",
            "target 50 Mb/s",
            "lost 0.0 %",
            "skipped 0.8 %",
            "rtt 0.6 ms",
        ];
        assert_eq!(lines(&g.columns[2]), [&link[..], &audio].concat());

        s.chroma_444 = true;
        s.screen = Some("HDMI-A-1".into());
        s.mic_used = false;
        let g = grid(&s, Detailed, true);
        assert_eq!(
            g.head.facts,
            [
                "HEVC 10-bit",
                "HDR",
                "native-vulkan",
                "4:4:4",
                "Screen HDMI-A-1"
            ]
        );
        assert_eq!(
            lines(&g.columns[0]),
            [
                &["Frames · fps", "received 118", "presented 117"][..],
                &load
            ]
            .concat()
        );
        assert_eq!(
            lines(&g.columns[1]),
            [
                "Latency · ms · capture→on-glass",
                "end-to-end 14.2, p95 19.8",
                "host 3.1, queue 0.6, encode 1.8, xfer 0.2, pace 0.5",
                "network 6.7",
                "decode 2.1",
                "display 2.3, pace 0.6, latch 1.7",
            ]
        );
        assert_eq!(
            lines(&g.columns[2]),
            [
                "Link",
                "bitrate 48.2 Mb/s",
                "target 50 Mb/s",
                "lost 0.0 %",
                "skipped 1",
                "FEC 12",
                "rtt 0.6 ms",
                "Audio · ms",
                "buffer 28",
                "a/v +4",
            ]
        );
    }

    #[test]
    fn off_is_nothing_and_compact_is_the_texts_line() {
        let mut s = snapshot();
        s.pad_slots = 0b10;
        s.lost = 3;
        s.extras = vec![Extra {
            text: "weak network".into(),
            tier: Compact,
            advanced_only: false,
            role: Role::Warn,
        }];
        assert_eq!(panel(&s, &History::default(), Off, false), None);
        for advanced in [false, true] {
            let c = chip(&s, advanced);
            let text = format(&s, Compact, advanced);
            assert_eq!(c.fields[0], text[0].text);
            assert_eq!(c.fields[1..], text[1].fields);
            assert_eq!(c.notes, text[2..]);
            assert_eq!(
                grid(&s, Normal, advanced).head.player.as_ref(),
                Some(&c.fields[0])
            );
        }
    }

    /// The text carries each figure under the same word. The labels of `apart` stand elsewhere in
    /// their line, or have no word in the text.
    #[test]
    fn every_row_says_what_the_text_says() {
        let mut s = snapshot();
        s.lost = 3;
        s.mic_dropped = 7;
        s.os_floor = sum(400, 300, 500);
        let apart = ["received", "p95", "bitrate", "min", "max"];
        for (tier, advanced) in every_grid() {
            let text = join(&format(&s, Detailed, advanced), "\n");
            let says = |label: &str, value: &str| {
                let found = if apart.contains(&label) {
                    text.contains(value)
                } else {
                    text.contains(&format!("{label} {value}"))
                };
                assert!(
                    found,
                    "{tier:?} {advanced}: {label} {value} is not in\n{text}"
                );
            };
            for r in rows(&grid(&s, tier, advanced)) {
                if (r.label, advanced) == ("lost", true) {
                    says("lost", "3 (2.5%)");
                    assert_eq!((r.value.as_str(), r.unit), ("2.5", "%"));
                } else {
                    says(r.label, &r.value);
                }
                r.pairs.iter().for_each(|(label, value)| says(label, value));
            }
        }
    }

    /// Each language names a figure in the panel with the word its text form uses.
    #[test]
    fn a_label_is_the_texts_word_in_every_language() {
        let mut s = snapshot();
        s.lost = 3;
        s.mic_dropped = 7;
        s.os_floor = sum(400, 300, 500);
        s.rate_cut = Some(RateCut::Loss);
        let mut combined = s.clone();
        combined.host = Summary::default();
        for lang in ["en", "de", "es", "fr", "it", "pt-BR"] {
            pf_l10n::with_language(lang, || {
                for s in [&s, &combined] {
                    let text = [false, true].map(|a| join(&format(s, Detailed, a), "\n"));
                    let text = text.concat().to_lowercase();
                    for advanced in [false, true] {
                        for r in rows(&grid(s, Detailed, advanced)) {
                            for label in r.pairs.iter().map(|p| p.0).chain([r.label]) {
                                let word = label.to_lowercase();
                                assert!(text.contains(&word), "{lang}: {label} is not in\n{text}");
                            }
                        }
                    }
                }
            });
        }
    }

    #[test]
    fn a_figure_at_zero_keeps_its_row() {
        let s = snapshot();
        let mut still = s.clone();
        (still.received, still.bytes, still.fec, still.mic_sent) = (0, 0, 0, 0);
        (still.decoded, still.presented, still.skipped) = (Some(0), Some(0), Some(0));
        (still.av_offset_ms, still.host_load.gpu_pct) = (0, Some(0));
        still.moonlight.queue.mean_us = 0;
        for (tier, advanced) in every_grid() {
            let labels = |s| -> Vec<&str> {
                let g = grid(s, tier, advanced);
                rows(&g)
                    .flat_map(|r| [r.label].into_iter().chain(r.pairs.iter().map(|p| p.0)))
                    .collect()
            };
            assert_eq!(labels(&still), labels(&s), "{tier:?} {advanced}");
        }
    }

    #[test]
    fn a_figure_the_session_cannot_measure_has_no_row() {
        let mut s = snapshot();
        (s.host, s.host_queue) = (Summary::default(), Summary::default());
        s.moonlight.host = Summary::default();
        s.host_load = HostLoad::default();
        (s.decoded, s.skipped, s.rtt_us) = (None, None, None);
        (s.audio_buffer_ms, s.mic_used, s.target_kbps) = (0, false, 0);
        let g = grid(&s, Detailed, false);
        assert_eq!(
            lines(&g.columns[0]),
            ["Frames · fps", "received 118", "presented 117"]
        );
        assert_eq!(
            lines(&g.columns[1]),
            [
                "Latency · ms · avg",
                "decode 2.0",
                "display 2.3, queue 1.2, render 1.1"
            ]
        );
        assert_eq!(
            lines(&g.columns[2]),
            ["Link", "bitrate 48.2 Mb/s", "lost 0.0 %"]
        );
        let advanced = lines(&grid(&s, Detailed, true).columns[1]);
        assert_eq!(advanced[2], "host+network 9.8");
        assert_eq!(advanced.len(), 5);

        for x in [&mut s.e2e, &mut s.host_net] {
            *x = Summary::default();
        }
        assert!(grid(&s, Normal, true).columns[1].is_empty());
    }

    #[test]
    fn a_lost_frame_turns_its_row() {
        let mut s = snapshot();
        for (lost, role) in [(0, Role::Primary), (3, Role::Warn)] {
            s.lost = lost;
            for (tier, advanced) in every_grid() {
                for r in rows(&grid(&s, tier, advanced)) {
                    let want = if r.label == "lost" {
                        role
                    } else {
                        Role::Primary
                    };
                    assert_eq!(r.role, want, "{tier:?} {advanced} {}", r.label);
                }
            }
        }
        // A share of a few frames misleads: the row counts, as the text does.
        s.received = 4;
        let lost = lines(&grid(&s, Normal, false).columns[2]);
        assert_eq!(lost[2], "lost 3");
    }

    #[test]
    fn the_battery_shows_only_while_it_drains() {
        let mut s = snapshot();
        let mut at = |battery: Option<(u8, bool)>| {
            s.battery = battery.map(|(percent, charging)| Battery { percent, charging });
            let head = grid(&s, Normal, false).head.battery;
            (
                head.map(|b| b.is_low()),
                chip(&s, false).battery.map(|b| b.is_low()),
            )
        };
        assert_eq!(at(Some((21, false))), (Some(false), None));
        assert_eq!(at(Some((20, false))), (Some(true), Some(true)));
        assert_eq!(at(Some((5, true))), (None, None));
        assert_eq!(at(None), (None, None));
    }

    #[test]
    fn the_foot_holds_the_texts_sentences() {
        let mut s = snapshot();
        (s.audio_lossless, s.audio_rate_hz, s.audio_bits) = (true, 48_000, 24);
        s.extras = vec![Extra::detail("present: mailbox")];
        s.rate_cut = Some(RateCut::Loss);
        s.skipped_overflow = 1;
        s.same_host_clock = true;
        s.skew_trimmed = 2;
        s.decode_overlaps_display = true;
        (s.shave_os_floor, s.os_floor) = (true, sum(400, 300, 500));
        let foot = |tier, advanced| -> Vec<(Role, String)> {
            let g = grid(&s, tier, advanced);
            g.foot.into_iter().map(|l| (l.role, l.text)).collect()
        };
        let lossless = (Role::Muted, "audio lossless 48 kHz / 24-bit".to_string());
        for tier in [Normal, Detailed] {
            assert_eq!(foot(tier, false), std::slice::from_ref(&lossless));
        }
        let clock = (Role::Muted, "(same-host clock)".to_string());
        let cut = "bitrate lowered: packet loss · 0 loss repairs/min";
        let cut = (Role::Warn, cut.to_string());
        assert_eq!(
            foot(Normal, true),
            [clock.clone(), lossless.clone(), cut.clone()]
        );
        let all = foot(Detailed, true);
        assert!(all[0].1.contains("inside display"), "{all:?}");
        assert!(all[1].1.starts_with("os present +0.4 excluded"), "{all:?}");
        assert_eq!(all[2].0, Role::Warn);
        assert_eq!(all[3..5], [clock, lossless]);
        assert_eq!(all[5], (Role::Warn, "skipped 1 (⚠ 1 overflow)".into()));
        assert_eq!(all[6..], [cut, (Role::Muted, "present: mailbox".into())]);
    }

    fn chart(g: &Grid, column: usize, section: usize) -> &Chart {
        g.columns[column][section].chart.as_ref().unwrap()
    }

    /// The rows are the legend: every series has the row that names it, and no other row has a key.
    #[test]
    fn a_detailed_chart_draws_the_series_its_rows_name() {
        let s = snapshot();
        for (tier, advanced) in every_grid() {
            for section in grid(&s, tier, advanced).columns.iter().flatten() {
                let keys: Vec<Key> = section.rows.iter().filter_map(|r| r.key).collect();
                let Some(c) = &section.chart else {
                    assert!(keys.is_empty() && (tier == Normal || section.title == "Audio"));
                    continue;
                };
                assert_eq!(tier, Detailed);
                assert_eq!(c.series.iter().map(|l| l.key).collect::<Vec<_>>(), keys);
                assert!(c.series.iter().all(|l| l.points.len() == 1));
            }
        }
        let g = grid(&s, Detailed, true);
        let first =
            |c: &Chart| -> Vec<f32> { c.series.iter().filter_map(|l| l.points[0]).collect() };
        assert_eq!(first(chart(&g, 0, 0)), [118.0, 117.0]);
        assert_eq!(first(chart(&g, 0, 1)), [97.0, 43.0]);
        assert_eq!(first(chart(&g, 1, 0)), [3.1, 6.7, 2.1, 2.3]);
        assert_eq!(first(chart(&g, 2, 0)), [48.2, 50.0, 0.0]);
    }

    #[test]
    fn a_chart_scales_to_its_rule() {
        let calm = snapshot();
        let mut spike = calm.clone();
        spike.net = sum(26_700, 26_000, 27_000);
        spike.lost = 3;
        spike.bytes *= 2;
        let h = history(&[&calm, &spike, &calm]);
        let g = grid_of(&calm, &h, Detailed, true);
        assert_eq!(chart(&g, 0, 0).top, 120.0);
        assert_eq!(chart(&g, 0, 1).top, 100.0);
        assert!(
            (chart(&g, 1, 0).top - 34.2).abs() < 0.01,
            "the minute's highest sum"
        );
        let lost = &chart(&g, 2, 0).series[2];
        assert_eq!(
            (lost.key, &lost.points[..]),
            (Key::Lost, &[Some(0.0), Some(3.0), Some(0.0)][..])
        );
        // Standard's stages sum to 7.3 ms, under the lowest top.
        assert_eq!(chart(&grid_of(&calm, &h, Detailed, false), 1, 0).top, 12.0);

        let mut unknown = calm.clone();
        unknown.refresh_hz = 0;
        let g = grid(&unknown, Detailed, false);
        assert_eq!(chart(&g, 0, 0).top, 1.0, "a painter divides by it");
    }

    #[test]
    fn the_link_chart_holds_the_minutes_highest_rate() {
        let at = |target_kbps, bytes| StatsSnapshot {
            target_kbps,
            bytes,
            ..snapshot()
        };
        let (low, high) = (at(20_000, 2_000_000), at(80_000, 2_000_000));
        let (burst, open) = (at(20_000, 12_500_000), at(0, 2_000_000));
        for (windows, highest) in [
            (vec![&low], 20.0),
            // The target dropped: its older points stay under the top.
            (vec![&high, &low], 80.0),
            (vec![&high, &burst, &low], 100.0),
            (vec![&open], 16.0),
        ] {
            let g = grid_of(windows.last().unwrap(), &history(&windows), Detailed, true);
            let top = chart(&g, 2, 0).top;
            assert!((top - highest * 1.2).abs() < 0.01, "{highest}: {top}");
        }
    }

    /// The drain cannot know that a platform shaves the OS floor, so the chart takes it off.
    #[test]
    fn a_shaved_floor_leaves_the_chart_too() {
        let mut s = snapshot();
        s.os_floor = sum(1700, 1500, 2000);
        let h = history(&[&s]);
        s.shave_os_floor = true;
        for advanced in [false, true] {
            let g = grid_of(&s, &h, Detailed, advanced);
            let display = chart(&g, 1, 0).series.last().unwrap();
            let row = rows(&g).find(|r| r.key == Some(Key::Display)).unwrap();
            assert_eq!(
                display.points[0].map(|v| format!("{v:.1}")),
                Some(row.value.clone())
            );
        }
    }
}
