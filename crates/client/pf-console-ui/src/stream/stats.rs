//! The statistics over a stream: [`StatsPanel`] lays out and draws the core's [`hud::Panel`]. Every
//! word, number, row, series and scale is the core's.
//!
//! Normal and Detailed are one plate: a head, three columns of sections and a foot of sentences.
//! Compact is a capsule, and beside it a plate for the sentences it has.
//!
//! The plate keeps its size from one second to the next. A text whose digits change is written
//! with digits of one width ([`Pen::figures`]), and a row has room for three before the point
//! ([`roomy`]). A row, a section or a sentence that goes leaves its room empty ([`Keep`]) until
//! the tier or the scale is another.
//!
//! The layout is a list of [`Mark`]s in design units, made once for each panel the host hands
//! over. Painting scales it.

use super::chrome::{base, fit_scale, Hud, Room};
use crate::glyphs::battery_cell;
use crate::render::{self, Painter};
use crate::screens::licenses::wrap;
use crate::theme::{
    corner, fill, shaded, stroke, Fonts, Frame, Tone, Type, ERROR, FAILURE_RED, HALF_CAP, W,
};
use crate::widgets::{video_plate, Look, Pill, Size};
use punktfunk_core::hud::{
    self, Battery, Chart, ChartKind, History, HudCorner, HudLine, Key, Role, Row, Section,
};
use skia_safe::{gradient, Canvas, Color4f, PathBuilder, PathEffect, Point, RRect, Rect, TileMode};
use std::rc::Rc;

/// The plate's air on every side. The head, a rule, the columns and the foot are [`BLOCK_GAP`]
/// apart. Design units, as every length here.
const INSET: f32 = 12.0;
const BLOCK_GAP: f32 = 8.0;
const RULE_H: f32 = 1.0;
const COLUMN_GAP: f32 = 28.0;
const SECTION_GAP: f32 = 10.0;
/// The head, a caption and a row; a sentence and a line of pairs, and the air under the last one.
const ROW_H: f32 = 18.0;
const LINE_H: f32 = 17.0;
const PAIRS_AIR: f32 = 2.0;
/// Between a key, a label, a number and its unit; between two pairs; between two things at the
/// head's right end.
const GAP: f32 = 6.0;
const PAIR_GAP: f32 = 12.0;
const HEAD_GAP: f32 = 12.0;
/// The mark before a label that names a series.
const KEY: f32 = 8.0;
const CHART_H: f32 = 34.0;
/// Over a chart and under it.
const CHART_AIR: [f32; 2] = [3.0, 5.0];
/// The least widths of the frames, latency and link columns. A longer language widens them, a
/// value never does.
const NORMAL: [f32; 3] = [85.0, 99.0, 114.0];
const DETAILED: [f32; 3] = [150.0, 190.0, 170.0];
/// A battery with its nub, and the box it stands in.
const BATTERY: f32 = 18.0;
const BATTERY_BOX: f32 = 20.0;
/// The capsule's air at both ends, and between its fields and the battery.
const CAPSULE_AIR: f32 = 14.0;
const CAPSULE_BATTERY_GAP: f32 = 10.0;
/// The widest a sentence runs on under the capsule.
const NOTE_W: f32 = 320.0;

/// The capsule's text, a video pill's.
const FIELD: Type = Type {
    size: base::FONT_PX as f64,
    weight: W::Medium,
};
/// A pair's number.
const PAIR: Type = Type {
    weight: W::Medium,
    ..Type::FINE
};

/// White over the picture, by what it is: a rule, a chart's foot, the line of a series that counts
/// and of one beside it, the fill under a line at the chart's top, and the target's key.
const RULE: f32 = 0.12;
const FOOT: f32 = 0.16;
const STRONG: f32 = 0.9;
const DIM: f32 = 0.45;
const FILL: f32 = 0.18;
const TARGET_KEY: f32 = 0.6;
/// The bands of a stack, from its foot up.
const BANDS: [f32; 4] = [0.74, 0.52, 0.35, 0.22];
const LINE_W: f32 = 1.25;
/// The mark at the foot of a second that lost frames.
const LOST_H: f32 = 10.0;

/// The statistics in their corner, ready to draw.
#[derive(Clone, PartialEq)]
pub(super) struct StatsPanel {
    pub shows: Rc<hud::Panel>,
    pub corner: HudCorner,
    /// Its size over the display scale.
    pub size: f32,
    /// Units of the display scale.
    pub w: f32,
    pub h: f32,
    marks: Rc<[Mark]>,
    keep: Keep,
}

/// The room of everything shown since the tier or the scale changed.
#[derive(Clone, PartialEq, Default)]
struct Keep {
    tier: Option<Tier>,
    /// The sections of each column, from its top.
    cells: [Vec<Cell>; 3],
    /// The least width that the head, or the capsule, takes.
    wide: f32,
    foot: f32,
}

/// Which of the three arrangements a panel is.
#[derive(Clone, Copy, PartialEq)]
enum Tier {
    Compact,
    Normal,
    Detailed,
}

/// A section's caption, widest label, number and unit, and its height.
#[derive(Clone, Copy, PartialEq, Default)]
struct Cell {
    caption: f32,
    label: f32,
    number: f32,
    unit: f32,
    h: f32,
}

/// One thing to draw, design units from the panel's corner.
#[derive(Clone, PartialEq)]
enum Mark {
    Plate(Rect),
    Capsule(Rect),
    /// A line over the plate's whole width.
    Rule(f32),
    /// `words` from `x` on a baseline.
    Text {
        style: Type,
        ink: Color4f,
        at: (f32, f32),
        words: String,
    },
    /// [`Mark::Text`] with digits of one width.
    Figures {
        style: Type,
        ink: Color4f,
        at: (f32, f32),
        words: String,
    },
    /// A series' key: its left edge and its middle.
    Key {
        at: (f32, f32),
        ink: Color4f,
        dashed: bool,
    },
    Battery {
        at: (f32, f32),
        percent: u8,
        ink: Color4f,
    },
    Chart(Rect, Chart),
}

/// `value` with room for three digits before the point.
fn roomy(value: &str) -> String {
    let whole = value.split('.').next().unwrap_or_default();
    let digits = whole.chars().filter(char::is_ascii_digit).count();
    let mut out = value.to_owned();
    (digits..3).for_each(|_| out.push('0'));
    out
}

fn percent(b: Battery) -> String {
    format!("{} %", b.percent)
}

/// Red once the core calls the charge low.
fn battery_ink(b: Battery) -> Color4f {
    match b.is_low() {
        true => FAILURE_RED,
        false => white(Tone::SECOND),
    }
}

/// Text ink over the picture: white on any palette.
fn white(tone: Tone) -> Color4f {
    Frame::default().ink(tone)
}

/// A sentence is red where it warns.
fn note_ink(line: &HudLine) -> Color4f {
    match line.role {
        Role::Warn => ERROR,
        _ => white(Tone::SECOND),
    }
}

impl Cell {
    /// The widths of `section`. Its height comes with [`Pen::section`].
    fn of(pen: &Pen, section: &Section) -> Cell {
        let note = section.note.as_ref().map_or(0.0, |n| {
            pen.wide(Type::FINE, " · ") + pen.wide(Type::FINE, n)
        });
        let widest = |f: &dyn Fn(&Row) -> f32| section.rows.iter().map(f).fold(0.0, f32::max);
        Cell {
            caption: pen.wide(Type::LEGEND, section.title) + note,
            label: widest(&|r| pen.wide(Type::FINE, r.label)),
            number: widest(&|r| pen.even(Type::NOTE, &roomy(&r.value))),
            unit: widest(&|r| pen.wide(Type::FINE, r.unit)),
            h: 0.0,
        }
    }

    fn grow(&mut self, was: &Cell) {
        self.caption = self.caption.max(was.caption);
        self.label = self.label.max(was.label);
        self.number = self.number.max(was.number);
        self.unit = self.unit.max(was.unit);
        self.h = self.h.max(was.h);
    }

    /// The unit's column with the gap before it. Without a unit there is none.
    fn units(&self) -> f32 {
        match self.unit > 0.0 {
            true => GAP + self.unit,
            false => 0.0,
        }
    }

    /// The width it takes. In Detailed a key leads each label.
    fn needs(&self, detailed: bool) -> f32 {
        let (lead, air) = match detailed {
            true => (KEY + GAP, 2.0 * GAP),
            false => (0.0, GAP),
        };
        (lead + self.label + air + self.number + self.units()).max(self.caption)
    }
}

/// Makes the marks. It measures at one pixel to a unit: Geist is as wide at every scale.
struct Pen<'a> {
    fonts: &'a Fonts,
    marks: Vec<Mark>,
}

impl Pen<'_> {
    fn wide(&self, style: Type, words: &str) -> f32 {
        self.fonts.at(style, 1.0).measure(words)
    }

    /// Writes `words` from `x` on `baseline`. Answers where they end.
    fn text(
        &mut self,
        style: Type,
        ink: Color4f,
        (x, baseline): (f32, f32),
        words: impl Into<String>,
    ) -> f32 {
        let words = words.into();
        let end = x + self.wide(style, &words);
        self.marks.push(Mark::Text {
            style,
            ink,
            at: (x, baseline),
            words,
        });
        end
    }

    /// How wide [`Self::figures`] writes `words`.
    fn even(&self, style: Type, words: &str) -> f32 {
        self.fonts.at(style, 1.0).measure_figures(words)
    }

    /// [`Self::text`] for `words` whose digits change: every digit has one width, so what stands
    /// beside them keeps its place.
    fn figures(&mut self, style: Type, ink: Color4f, at: (f32, f32), words: &str) -> f32 {
        self.marks.push(Mark::Figures {
            style,
            ink,
            at,
            words: words.to_owned(),
        });
        at.0 + self.even(style, words)
    }

    /// A battery and its percent from `x`, `line` high from `y`.
    fn battery(&mut self, b: Battery, (x, y): (f32, f32), line: f32) {
        let ink = battery_ink(b);
        self.marks.push(Mark::Battery {
            at: (x, y + line / 2.0),
            percent: b.percent,
            ink,
        });
        let at = (x + BATTERY_BOX + GAP, baseline(Type::FINE, y, line));
        self.figures(Type::FINE, ink, at, &percent(b));
    }

    /// `lines` wrapped to `width` from `(x, y)`. Answers their height and the widest of them.
    fn notes(&mut self, lines: &[HudLine], (x, y): (f32, f32), width: f32) -> (f32, f32) {
        let (mut h, mut widest) = (0.0, 0.0f32);
        for line in lines {
            for part in wrap(&line.text, width, |t| self.wide(Type::FINE, t)) {
                let at = (x, baseline(Type::FINE, y + h, LINE_H));
                widest = widest.max(self.text(Type::FINE, note_ink(line), at, part) - x);
                h += LINE_H;
            }
        }
        (h, widest)
    }

    /// Player, mode and facts from the left. The preset and the battery end at `right`; without
    /// one nothing is written. Answers the width it all takes.
    fn head(&mut self, head: &hud::Head, right: Option<f32>) -> f32 {
        let mark = self.marks.len();
        let base = baseline(Type::NOTE, INSET, ROW_H);
        let (strong, dim) = (white(Tone::TEXT), white(Tone::SECOND));
        let mut x = INSET;
        if let Some(player) = &head.player {
            x = self.text(Type::NOTE, strong, (x, base), format!("{player} · "));
        }
        x = self.text(Type::NOTE, strong, (x, base), head.mode.as_str());
        for fact in &head.facts {
            x = self.text(Type::NOTE, dim, (x, base), format!(" · {fact}"));
        }
        let left = x - INSET;
        let preset = (head.preset.as_ref()).map(|p| (p, self.wide(Type::FINE, p)));
        let battery = head.battery.map(|b| {
            let figure = self.even(Type::FINE, &percent(b));
            (b, BATTERY_BOX + GAP + figure)
        });
        let ends = [preset.map(|p| p.1), battery.map(|b| b.1)];
        let ends = ends.into_iter().flatten();
        let end: f32 = ends.map(|w| w + HEAD_GAP).sum::<f32>() - HEAD_GAP;
        let Some(right) = right else {
            self.marks.truncate(mark);
            return left + if end > 0.0 { COLUMN_GAP + end } else { 0.0 };
        };
        let mut x = right - end;
        if let Some((preset, w)) = preset {
            self.text(Type::FINE, white(Tone::THIRD), (x, base), preset.as_str());
            x += w + HEAD_GAP;
        }
        if let Some((b, _)) = battery {
            self.battery(b, (x, INSET), ROW_H);
        }
        left
    }

    /// `section` from `(x, y)` in a column `w` wide whose texts have `cell`'s room. Answers its
    /// height.
    fn section(
        &mut self,
        section: &Section,
        cell: &Cell,
        (x, top): (f32, f32),
        w: f32,
        detailed: bool,
    ) -> f32 {
        let caption = (x, baseline(Type::LEGEND, top, ROW_H));
        let dim = white(Tone::THIRD);
        let end = self.text(Type::LEGEND, dim, caption, section.title);
        if let Some(note) = &section.note {
            self.text(Type::FINE, dim, (end, caption.1), format!(" · {note}"));
        }
        let mut y = top + ROW_H;
        if let Some(chart) = &section.chart {
            let at = Rect::from_xywh(x, y + CHART_AIR[0], w, CHART_H);
            self.marks.push(Mark::Chart(at, chart.clone()));
            y = at.bottom + CHART_AIR[1];
        }
        let label = if detailed { x + KEY + GAP } else { x };
        let number = match detailed {
            true => x + w - cell.units(),
            false => label + cell.label + GAP + cell.number,
        };
        for row in &section.rows {
            let base = baseline(Type::NOTE, y, ROW_H);
            if let Some((key, chart)) = row.key.zip(section.chart.as_ref()) {
                self.marks.push(Mark::Key {
                    at: (x, y + ROW_H / 2.0),
                    ink: key_ink(chart, key),
                    dashed: key == Key::Target,
                });
            }
            self.text(Type::FINE, white(Tone::SECOND), (label, base), row.label);
            let ink = match row.role {
                Role::Warn => ERROR,
                _ => white(Tone::TEXT),
            };
            let from = number - self.even(Type::NOTE, &row.value);
            self.figures(Type::NOTE, ink, (from, base), &row.value);
            if !row.unit.is_empty() {
                self.text(Type::FINE, dim, (number + GAP, base), row.unit);
            }
            y += ROW_H;
            y += self.pairs(&row.pairs, (label, y), x + w - label);
        }
        y - top
    }

    /// The figures that belong to a row, as many to a line as `width` holds whatever they are.
    /// Answers their height.
    fn pairs(
        &mut self,
        pairs: &[(&'static str, String)],
        (left, y): (f32, f32),
        width: f32,
    ) -> f32 {
        let (mut x, mut room, mut h) = (left, width, 0.0);
        for (label, value) in pairs {
            let label = format!("{label} ");
            let most = self.wide(Type::FINE, &label) + self.even(PAIR, &roomy(value));
            if h == 0.0 || most > room {
                (x, room) = (left, width);
                h += LINE_H;
            }
            room -= most + PAIR_GAP;
            let base = baseline(Type::FINE, y + h - LINE_H, LINE_H);
            let end = self.text(Type::FINE, white(Tone::THIRD), (x, base), label);
            x = self.figures(PAIR, white(Tone::SECOND), (end, base), value) + PAIR_GAP;
        }
        if h > 0.0 {
            h += PAIRS_AIR;
        }
        h
    }

    /// Normal and Detailed. Answers the plate's size.
    fn grid(&mut self, grid: &hud::Grid, keep: &mut Keep, detailed: bool) -> (f32, f32) {
        for (cells, sections) in keep.cells.iter_mut().zip(&grid.columns) {
            cells.resize(cells.len().max(sections.len()), Cell::default());
            for (cell, section) in cells.iter_mut().zip(sections) {
                cell.grow(&Cell::of(self, section));
            }
        }
        keep.wide = keep.wide.max(self.head(&grid.head, None));

        let top = INSET + ROW_H + BLOCK_GAP + RULE_H + BLOCK_GAP;
        let least = if detailed { DETAILED } else { NORMAL };
        let (mut x, mut foot) = (INSET, top);
        for ((cells, sections), least) in keep.cells.iter_mut().zip(&grid.columns).zip(least) {
            let w = cells
                .iter()
                .map(|c| c.needs(detailed))
                .fold(least, f32::max);
            let mut y = top;
            for (i, cell) in cells.iter_mut().enumerate() {
                if let Some(section) = sections.get(i) {
                    cell.h = cell.h.max(self.section(section, cell, (x, y), w, detailed));
                }
                foot = foot.max(y + cell.h);
                y += cell.h + SECTION_GAP;
            }
            x += w + COLUMN_GAP;
        }
        let w = (x - COLUMN_GAP - INSET).max(keep.wide);
        self.head(&grid.head, Some(INSET + w));
        self.marks.push(Mark::Rule(INSET + ROW_H + BLOCK_GAP));

        let notes = foot + 2.0 * BLOCK_GAP + RULE_H;
        keep.foot = keep.foot.max(self.notes(&grid.foot, (INSET, notes), w).0);
        if !grid.foot.is_empty() {
            self.marks.push(Mark::Rule(foot + BLOCK_GAP));
        }
        if keep.foot > 0.0 {
            foot = notes + keep.foot;
        }
        (w + 2.0 * INSET, foot + INSET)
    }

    /// Compact. The capsule stands in the corner and the sentences on its inner side. Answers
    /// the size of both.
    fn chip(&mut self, chip: &hud::Chip, keep: &mut Keep, corner: HudCorner) -> (f32, f32) {
        let battery = chip.battery.map_or(0.0, |b| {
            CAPSULE_BATTERY_GAP + BATTERY_BOX + GAP + self.even(Type::FINE, &percent(b))
        });
        let dot = 2.0 * GAP + self.wide(FIELD, "·");
        let dots = dot * chip.fields.len().saturating_sub(1) as f32;
        let fields = chip.fields.iter().map(|f| self.even(FIELD, f));
        let content = fields.sum::<f32>() + dots + battery;
        keep.wide = keep.wide.max(content + 2.0 * CAPSULE_AIR);
        let (w, h) = (
            keep.wide,
            Pill::new(Size::Chip, Look::Video, "").height(1.0) as f32,
        );

        // The sentences first: the capsule's place hangs on their size.
        let (mut size, mut at) = ((w, h), (0.0, 0.0));
        if !chip.notes.is_empty() {
            let mark = self.marks.len();
            let (lines, widest) = self.notes(&chip.notes, (INSET, INSET), NOTE_W);
            let (nw, nh) = (widest + 2.0 * INSET, lines + 2.0 * INSET);
            size = (w.max(nw), h + base::PILL_GAP + nh);
            let across = |w: f32| if corner.right() { size.0 - w } else { 0.0 };
            let (dx, dy) = match corner.bottom() {
                true => (across(nw), 0.0),
                false => (across(nw), h + base::PILL_GAP),
            };
            at = (across(w), if dy > 0.0 { 0.0 } else { nh + base::PILL_GAP });
            for m in &mut self.marks[mark..] {
                if let Mark::Text { at, .. } = m {
                    *at = (at.0 + dx, at.1 + dy);
                }
            }
            let plate = Rect::from_xywh(dx, dy, nw, nh);
            self.marks.insert(mark, Mark::Plate(plate));
        }
        let capsule = Rect::from_xywh(at.0, at.1, w, h);
        self.marks.push(Mark::Capsule(capsule));
        let base = baseline(FIELD, at.1, h);
        let mut x = at.0 + (w - content) / 2.0;
        for (i, field) in chip.fields.iter().enumerate() {
            if i > 0 {
                x = self.text(FIELD, white(Tone::THIRD), (x + GAP, base), "·") + GAP;
            }
            x = self.figures(FIELD, white(Tone::TEXT), (x, base), field);
        }
        if let Some(b) = chip.battery {
            self.battery(b, (x + CAPSULE_BATTERY_GAP, at.1), h);
        }
        size
    }
}

/// Where text of `style` stands in a line `h` high from `y`: its capitals are in the middle.
fn baseline(style: Type, y: f32, h: f32) -> f32 {
    y + h / 2.0 + (style.size * HALF_CAP) as f32
}

/// The share of white that a series has, in its chart and in its key.
fn share(chart: &Chart, key: Key) -> f32 {
    match chart.kind {
        ChartKind::Stack => {
            let band = chart.series.iter().position(|l| l.key == key);
            BANDS[band.unwrap_or(0).min(BANDS.len() - 1)]
        }
        _ if matches!(key, Key::Presented | Key::Bitrate | Key::Gpu) => STRONG,
        _ => DIM,
    }
}

fn key_ink(chart: &Chart, key: Key) -> Color4f {
    match key {
        Key::Lost => ERROR,
        Key::Target => Frame::default().fg(TARGET_KEY),
        _ => Frame::default().fg(share(chart, key)),
    }
}

impl StatsPanel {
    /// The panel of `shows` in the corner and at the size that `hud` names. It is smaller where it
    /// and its margins don't fit the room. `was` is the panel before it at the same scale: one of
    /// the same tier leaves this one its room.
    pub(super) fn fit(
        fonts: &Fonts,
        shows: &hud::Panel,
        hud: &Hud,
        room: &Room,
        was: Option<&StatsPanel>,
    ) -> StatsPanel {
        let tier = match shows {
            hud::Panel::Chip(_) => Tier::Compact,
            hud::Panel::Grid(g) => match g.columns.iter().flatten().any(|s| s.chart.is_some()) {
                true => Tier::Detailed,
                false => Tier::Normal,
            },
        };
        let was = was.filter(|was| was.keep.tier == Some(tier));
        let mut keep = was.map_or_else(Keep::default, |was| was.keep.clone());
        keep.tier = Some(tier);
        let mut pen = Pen {
            fonts,
            marks: Vec::new(),
        };
        let (w, h) = match shows {
            hud::Panel::Chip(chip) => pen.chip(chip, &mut keep, hud.stats_corner),
            hud::Panel::Grid(grid) => {
                let size = pen.grid(grid, &mut keep, tier == Tier::Detailed);
                pen.marks.insert(0, Mark::Plate(Rect::from_size(size)));
                size
            }
        };
        let s = room.scale * hud.stats_scale.clamp(0.5, 4.0);
        let margins = 2.0 * base::OSD_MARGIN;
        let s = fit_scale(s, (w + margins) * s, room.width as f32);
        let s = fit_scale(s, (h + margins) * s, room.height as f32);
        let size = s / room.scale;
        StatsPanel {
            shows: Rc::new(shows.clone()),
            corner: hud.stats_corner,
            size,
            w: w * size,
            h: h * size,
            marks: pen.marks.into(),
            keep,
        }
    }
}

impl Painter for StatsPanel {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (self.w, self.h)
    }

    fn paint(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        k: f64,
        _: &render::Look,
    ) {
        let s = k as f32 * self.size;
        let (left, top) = (rect.left, rect.top);
        // On whole pixels: a hairline between two of them is a grey smear.
        let px = |r: &Rect| {
            let (x, y) = (
                |v: f32| (left + v * s).round(),
                |v: f32| (top + v * s).round(),
            );
            Rect::new(x(r.left), y(r.top), x(r.right), y(r.bottom))
        };
        let at = |(x, y): (f32, f32)| (left + x * s, top + y * s);
        for mark in self.marks.iter() {
            match mark {
                Mark::Plate(r) => {
                    video_plate(canvas, ui, px(r), corner::BLOCK as f32 * s, f64::from(s));
                }
                Mark::Capsule(r) => {
                    let pill = Pill::new(Size::Chip, Look::Video, "");
                    pill.capsule(canvas, ui, px(r), f64::from(s));
                }
                Mark::Rule(y) => {
                    let y = (top + y * s).round();
                    let line = Rect::new(rect.left, y, rect.right, y + (RULE_H * s).max(1.0));
                    canvas.draw_rect(line, &fill(Frame::default().fg(RULE)));
                }
                Mark::Text {
                    style,
                    ink,
                    at: from,
                    words,
                } => {
                    let (x, y) = at(*from);
                    let text = fonts.at(*style, f64::from(s));
                    text.draw(canvas, words, f64::from(x), f64::from(y), *ink);
                }
                Mark::Figures {
                    style,
                    ink,
                    at: from,
                    words,
                } => {
                    let text = fonts.at(*style, f64::from(s));
                    text.figures(canvas, words, at(*from).into(), *ink);
                }
                Mark::Key {
                    at: from,
                    ink,
                    dashed,
                } => paint_key(canvas, at(*from), s, *ink, *dashed),
                Mark::Battery {
                    at: from,
                    percent,
                    ink,
                } => {
                    let (x, cy) = at(*from);
                    let (from, w) = ((f64::from(x), f64::from(cy)), f64::from(BATTERY * s));
                    battery_cell(canvas, from, w, f64::from(s), *percent, *ink);
                }
                Mark::Chart(r, chart) => paint_chart(canvas, px(r), s, chart),
            }
        }
    }
}

/// A square, or for the target the dashes it has in the chart, from `x` round `cy`.
fn paint_key(canvas: &Canvas, (x, cy): (f32, f32), s: f32, ink: Color4f, dashed: bool) {
    let side = KEY * s;
    if dashed {
        let mut line = stroke(ink, s.max(1.0));
        line.set_path_effect(PathEffect::dash(&[3.0 * s, 2.0 * s], 0.0));
        canvas.draw_line((x, cy), (x + side, cy), &line);
        return;
    }
    let r = Rect::from_xywh(x, cy - side / 2.0, side, side);
    canvas.draw_rrect(RRect::new_rect_xy(r, 2.0 * s, 2.0 * s), &fill(ink));
}

/// `chart` in `r`, px: a minute, its newest second at the right edge. A chart in which nothing was
/// measured draws nothing.
fn paint_chart(canvas: &Canvas, r: Rect, s: f32, chart: &Chart) {
    let seconds = chart.series.iter().map(|l| l.points.len()).max();
    let measured = |l: &hud::Series| l.points.iter().any(Option::is_some);
    let Some(n) = seconds.filter(|_| chart.series.iter().any(measured)) else {
        return;
    };
    let plot = Plot {
        r,
        s,
        // A minute of nothing but zeros has a top of zero, and 0 / 0 is no height.
        top: chart.top.max(f32::MIN_POSITIVE),
        n,
    };
    let ink = |a: f32| Frame::default().fg(a);
    canvas.save();
    canvas.clip_rect(r, None, true);
    if chart.kind == ChartKind::Stack {
        plot.stack(canvas, &chart.series);
    } else {
        // The one that counts lies over the one beside it, on its own fill.
        let mut lines: Vec<&hud::Series> = chart.series.iter().collect();
        lines.sort_by_key(|l| share(chart, l.key) == STRONG);
        for line in &lines {
            if matches!(line.key, Key::Presented | Key::Bitrate) {
                plot.area(canvas, &line.points);
            }
        }
        for line in &lines {
            match line.key {
                Key::Lost => {}
                Key::Target => {
                    let mut paint = stroke(ink(DIM), s);
                    paint.set_path_effect(PathEffect::dash(&[3.0 * s, 3.0 * s], 0.0));
                    plot.line(canvas, &line.points, &paint);
                }
                key => {
                    let mut paint = stroke(ink(share(chart, key)), LINE_W * s);
                    paint.set_stroke_join(skia_safe::paint::Join::Round);
                    plot.line(canvas, &line.points, &paint);
                }
            }
        }
        for line in lines.iter().filter(|l| l.key == Key::Lost) {
            plot.lost(canvas, &line.points);
        }
    }
    let foot = Rect::new(r.left, r.bottom - s.max(1.0), r.right, r.bottom);
    canvas.draw_rect(foot, &fill(ink(FOOT)));
    canvas.restore();
}

/// Where the samples of a chart in `r` lie, px at `s` to a design unit.
struct Plot {
    r: Rect,
    s: f32,
    /// The value at the top edge.
    top: f32,
    /// How many samples there are. The last one is the newest.
    n: usize,
}

impl Plot {
    /// The pixels between two samples.
    fn step(&self) -> f32 {
        self.r.width() / (History::LEN - 1) as f32
    }

    fn at(&self, i: usize, v: f32) -> Point {
        let back = (self.n - 1 - i) as f32;
        let high = (v / self.top).clamp(0.0, 1.0) * (self.r.height() - 3.0 * self.s);
        Point::new(
            self.r.right - back * self.step(),
            self.r.bottom - self.s - high,
        )
    }

    /// The samples as lines, one for each stretch without a gap. A line reaches half a step past
    /// both its ends, so that a second alone shows too.
    fn stretches(&self, sample: impl Fn(usize) -> Option<f32>) -> Vec<Vec<Point>> {
        let half = self.step() / 2.0;
        let mut out: Vec<Vec<Point>> = Vec::new();
        let mut open = false;
        for i in 0..self.n {
            let Some(p) = sample(i).map(|v| self.at(i, v)) else {
                open = false;
                continue;
            };
            if !open {
                out.push(vec![Point::new(p.x - half, p.y)]);
            }
            open = true;
            let line = out.last_mut().expect("one is open");
            line.push(p);
            if sample(i + 1).filter(|_| i + 1 < self.n).is_none() {
                line.push(Point::new(p.x + half, p.y));
            }
        }
        out
    }

    fn line(&self, canvas: &Canvas, points: &[Option<f32>], paint: &skia_safe::Paint) {
        for line in self.stretches(|i| points.get(i).copied().flatten()) {
            let mut path = PathBuilder::new();
            path.add_polygon(&line, false);
            canvas.draw_path(&path.detach(), paint);
        }
    }

    /// The fill under a line, which fades out to the chart's foot.
    fn area(&self, canvas: &Canvas, points: &[Option<f32>]) {
        let mut paint = shaded();
        paint.set_shader(gradient::shaders::linear_gradient(
            (Point::new(0.0, self.r.top), Point::new(0.0, self.r.bottom)),
            &gradient::Gradient::new(
                gradient::Colors::new_evenly_spaced(
                    &[FILL, 0.0].map(|a| Frame::default().fg(a)),
                    TileMode::Clamp,
                    None,
                ),
                gradient::Interpolation::default(),
            ),
            None,
        ));
        for mut line in self.stretches(|i| points.get(i).copied().flatten()) {
            let (first, last) = (line[0].x, line[line.len() - 1].x);
            line.push(Point::new(last, self.r.bottom));
            line.push(Point::new(first, self.r.bottom));
            let mut path = PathBuilder::new();
            path.add_polygon(&line, true);
            canvas.draw_path(&path.detach(), &paint);
        }
    }

    /// Each series on the ones before it. A stage that a second did not measure has no height
    /// there, and a second without any is a gap.
    fn stack(&self, canvas: &Canvas, series: &[hud::Series]) {
        let point = |l: &hud::Series, i: usize| l.points.get(i).copied().flatten();
        let sum = |i: usize, bands: usize| {
            let any = series.iter().any(|l| point(l, i).is_some());
            any.then(|| series[..bands].iter().filter_map(|l| point(l, i)).sum())
        };
        for band in 0..series.len() {
            let tone = BANDS[band.min(BANDS.len() - 1)];
            let foot = self.stretches(|i| sum(i, band));
            let top = self.stretches(|i| sum(i, band + 1));
            for (foot, mut edge) in foot.into_iter().zip(top) {
                edge.extend(foot.into_iter().rev());
                let mut path = PathBuilder::new();
                path.add_polygon(&edge, true);
                canvas.draw_path(&path.detach(), &fill(Frame::default().fg(tone)));
            }
        }
    }

    /// A red mark at the foot of each second that lost frames.
    fn lost(&self, canvas: &Canvas, points: &[Option<f32>]) {
        let w = self.r.width() / History::LEN as f32;
        for (i, v) in points.iter().enumerate() {
            if v.is_some_and(|v| v > 0.0) {
                let left = self.r.right - (self.n - i) as f32 * w;
                let air = self.s / 2.0;
                let foot = self.r.bottom - self.s;
                let mark = Rect::new(left - air, foot - LOST_H * self.s, left + w + air, foot);
                canvas.draw_rect(mark, &fill(ERROR));
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::chrome::draw_hud;
    use super::*;
    use crate::theme::{test_fonts, TEST_FALLBACK};
    use punktfunk_core::hud::{
        Extra, HostLoad, MoonlightStats, Sample, Stages, StatsSnapshot, StatsVerbosity, Summary,
    };
    use skia_safe::{IRect, Surface};

    const TIERS: [StatsVerbosity; 3] = [
        StatsVerbosity::Compact,
        StatsVerbosity::Normal,
        StatsVerbosity::Detailed,
    ];

    pub(crate) fn sum(p50_us: u32, p95_us: u32) -> Summary {
        Summary {
            n: 120,
            mean_us: p50_us,
            min_us: p50_us,
            max_us: p95_us,
            p50_us,
            p95_us,
            p99_us: p95_us,
        }
    }

    /// A line of the platform's own, in the foot from Normal up.
    pub(crate) fn words(text: &str) -> Extra {
        Extra {
            tier: StatsVerbosity::Normal,
            advanced_only: false,
            ..Extra::detail(text)
        }
    }

    /// `base` ± `wobble` in second `t`, with an event at 38 to 41 that `dip` is the height of.
    fn wave(t: usize, base: f32, wobble: f32, seed: f32, dip: f32) -> f32 {
        let at = t as f32;
        let swing = (at / 3.1 + seed).sin() * 0.6 + (at / 1.3 + seed * 2.0).sin() * 0.4;
        let event = if (38..=41).contains(&t) {
            dip * (1.0 - (at - 39.2).abs() / 3.0)
        } else {
            0.0
        };
        (base + wobble * swing + event).max(0.0)
    }

    /// A minute of a good stream that stumbled 20 seconds ago.
    pub(crate) fn minute() -> History {
        let us = |ms: f32| Some((ms * 1000.0) as u32);
        let mut minute = History::default();
        for t in 0..History::LEN {
            let host_us = us(wave(t, 3.1, 0.25, 1.9, 1.6));
            let stages = Stages {
                host_us,
                decode_us: us(wave(t, 2.1, 0.08, 3.3, 0.0)),
                display_us: us(wave(t, 2.3, 0.15, 4.1, 0.9)),
                ..Stages::default()
            };
            minute.push(Sample {
                received_fps: wave(t, 118.6, 0.9, 0.3, -21.0),
                presented_fps: Some(wave(t, 117.4, 1.0, 1.1, -33.0)),
                refresh_hz: 120.0,
                mbps: wave(t, 48.2, 1.6, 2.0, -27.0),
                target_mbps: Some(50.0),
                lost: [3, 1].get(t.wrapping_sub(39)).copied().unwrap_or(0),
                standard: stages,
                advanced: Stages {
                    network_us: us(wave(t, 6.7, 0.6, 2.6, 15.0)),
                    ..stages
                },
                host_load: HostLoad {
                    gpu_pct: Some(wave(t, 96.5, 1.6, 0.9, 0.0).min(100.0) as u8),
                    cpu_pct: Some(wave(t, 43.0, 4.0, 1.7, 9.0) as u8),
                },
                ..Sample::default()
            });
        }
        minute
    }

    /// The last second of [`minute`].
    fn second() -> StatsSnapshot {
        StatsSnapshot {
            window_ms: 1000,
            width: 2560,
            height: 1440,
            refresh_hz: 120,
            codec: "HEVC".into(),
            bit_depth: 10,
            hdr: hud::Hdr::Hdr,
            decoder: "native-vulkan".into(),
            preset: Some("TV".into()),
            received: 118,
            bytes: 6_025_000,
            decoded: Some(118),
            presented: Some(117),
            target_kbps: 50_000,
            e2e: sum(14_200, 19_800),
            host_net: sum(9800, 12_000),
            host: sum(3100, 6300),
            net: sum(6700, 9000),
            decode: sum(2100, 2600),
            display: sum(2300, 2900),
            pace: sum(600, 900),
            latch: sum(1700, 2000),
            host_queue: sum(600, 700),
            host_encode: sum(1800, 2000),
            host_xfer: sum(200, 300),
            host_pace: sum(500, 600),
            moonlight: MoonlightStats {
                host: Summary {
                    min_us: 2100,
                    ..sum(3100, 6300)
                },
                decode: sum(2100, 2600),
                queue: sum(1200, 1500),
                render: sum(1100, 1300),
            },
            on_glass: true,
            skipped: Some(0),
            rtt_us: Some(600),
            audio_buffer_ms: 28,
            av_offset_ms: 4,
            av_measured: true,
            battery: Some(Battery {
                percent: 23,
                charging: false,
            }),
            host_load: HostLoad {
                gpu_pct: Some(97),
                cpu_pct: Some(43),
            },
            extras: vec![Extra::detail("present: mailbox · vrr yes")],
            ..StatsSnapshot::default()
        }
    }

    /// `snap` with every figure it has at its least, or at the most that one can be.
    fn swept(snap: StatsSnapshot, most: bool) -> StatsSnapshot {
        let n = if most { 480 } else { 60 };
        let time = |s: Summary| match (s.is_measured(), most) {
            (false, _) => s,
            (_, true) => sum(888_800, 888_800),
            (_, false) => sum(100, 100),
        };
        let moonlight = snap.moonlight;
        StatsSnapshot {
            received: n,
            decoded: Some(n),
            presented: Some(if most { n } else { 0 }),
            bytes: if most { 111_100_000 } else { 0 },
            target_kbps: if most { 888_000 } else { 1000 },
            lost: if most { 1_000_000 } else { 0 },
            skipped: snap.skipped.map(|_| if most { 888 } else { 0 }),
            rtt_us: Some(if most { 888_800 } else { 0 }),
            audio_buffer_ms: if most { 888 } else { 1 },
            av_offset_ms: if most { 888 } else { 1 },
            e2e: time(snap.e2e),
            host_net: time(snap.host_net),
            host: time(snap.host),
            net: time(snap.net),
            decode: time(snap.decode),
            display: time(snap.display),
            pace: time(snap.pace),
            latch: time(snap.latch),
            host_queue: time(snap.host_queue),
            host_encode: time(snap.host_encode),
            host_xfer: time(snap.host_xfer),
            host_pace: time(snap.host_pace),
            moonlight: MoonlightStats {
                host: time(moonlight.host),
                decode: time(moonlight.decode),
                queue: time(moonlight.queue),
                render: time(moonlight.render),
            },
            host_load: HostLoad {
                gpu_pct: Some(if most { 100 } else { 0 }),
                cpu_pct: Some(if most { 100 } else { 0 }),
            },
            ..snap
        }
    }

    const ROOM: Room = Room {
        width: 1920,
        height: 1080,
        scale: 1.0,
        faces: 0,
        language: "en",
    };

    fn fit(fonts: &Fonts, shows: &hud::Panel, was: Option<&StatsPanel>) -> StatsPanel {
        StatsPanel::fit(fonts, shows, &Hud::EMPTY, &ROOM, was)
    }

    /// Where the captions, labels and units under the head stand. A pair's label ends in a space.
    fn stand(panel: &StatsPanel) -> Vec<((f32, f32), String)> {
        let still = |w: &str| w.chars().any(char::is_alphabetic);
        let words = panel.marks.iter().filter_map(|m| match m {
            Mark::Text { at, words, .. } if at.1 > INSET + ROW_H && still(words) => {
                Some((*at, words.clone()))
            }
            _ => None,
        });
        words.collect()
    }

    /// The least and the greatest figure of each row take the same room: the plate has one size and
    /// every word its place. The capsule alone grows with its first long figure.
    #[test]
    fn the_panel_keeps_its_size_whatever_the_figures() {
        let fonts = test_fonts(&[]);
        for tier in [StatsVerbosity::Normal, StatsVerbosity::Detailed] {
            for advanced in [false, true] {
                let of = |most| {
                    let snap = swept(second(), most);
                    hud::panel(&snap, &minute(), tier, advanced).expect("on")
                };
                let (least, most) = (fit(&fonts, &of(false), None), fit(&fonts, &of(true), None));
                let what = format!("{tier:?} {advanced}");
                assert_eq!((least.w, least.h), (most.w, most.h), "{what}");
                let rows = |panel| {
                    let mut words = stand(panel);
                    words.retain(|(_, w)| !w.ends_with(' '));
                    words
                };
                assert_eq!(rows(&least), rows(&most), "{what}");
            }
        }
    }

    /// The labels of the pairs keep their place while the figures have as many digits. Geist's
    /// plain 1 is far narrower than its 4.
    #[test]
    fn the_pairs_keep_their_place_as_digits_change() {
        let fonts = test_fonts(&[]);
        let pairs = |us| {
            let stage = sum(us, us);
            let snap = StatsSnapshot {
                host_queue: stage,
                host_encode: stage,
                host_xfer: stage,
                host_pace: stage,
                ..second()
            };
            let shows = hud::panel(&snap, &minute(), StatsVerbosity::Detailed, true).expect("on");
            stand(&fit(&fonts, &shows, None))
        };
        assert!(pairs(1100).iter().any(|(_, w)| w.ends_with(' ')));
        assert_eq!(pairs(1100), pairs(4400));
    }

    /// The dots of the capsule keep their place while the fields have as many digits. The air from
    /// the last ink of a field to a dot is that from the dot to the start of the next field.
    #[test]
    fn the_dots_of_the_capsule_stand_even() {
        let fonts = test_fonts(&[]);
        let pen = Pen {
            fonts: &fonts,
            marks: Vec::new(),
        };
        // Measured large: the ink of a glyph is whole pixels.
        let large = fonts.font(FIELD.weight, FIELD.size * 100.0);
        // The air in a glyph's advance, before its ink and after it.
        let air = |glyph: &str| {
            let (advance, ink) = large.measure_str(glyph, None);
            (ink.left / 100.0, (advance - ink.right) / 100.0)
        };
        let dots = |digit: &str| -> Vec<f32> {
            let of = |field: &str| field.replace('0', digit);
            let shows = hud::Panel::Chip(hud::Chip {
                fields: ["000 fps", "00.0 Mb/s", "0.0 ms", "TV"].map(of).into(),
                battery: None,
                notes: Vec::new(),
            });
            let panel = fit(&fonts, &shows, None);
            let texts: Vec<(f32, &str)> = (panel.marks.iter())
                .filter_map(|m| match m {
                    Mark::Text { at, words, .. } | Mark::Figures { at, words, .. } => {
                        Some((at.0, words.as_str()))
                    }
                    _ => None,
                })
                .collect();
            let around = texts.windows(3).filter(|w| w[1].1 == "·");
            around
                .map(|w| {
                    let [(last, was), (dot, _), (first, _)] = [w[0], w[1], w[2]];
                    let end = last + pen.even(FIELD, was) - air(&was[was.len() - 1..]).1;
                    let before = dot + air("·").0 - end;
                    let after = first - (dot + pen.wide(FIELD, "·") - air("·").1);
                    assert!((before - after).abs() <= 1.0, "{before} · {after} {was:?}");
                    dot
                })
                .collect()
        };
        assert_eq!(dots("0").len(), 3);
        assert_eq!(dots("1"), dots("0"));
    }

    /// A second without a decoded frame, or without a warning's sentence, leaves their room empty:
    /// neither the plate nor what is left moves. Another tier starts anew.
    #[test]
    fn a_plate_does_not_shrink_as_its_rows_go() {
        let fonts = test_fonts(&[]);
        let full = StatsSnapshot {
            extras: vec![words("a sentence of the platform")],
            battery: Some(Battery {
                percent: 9,
                charging: false,
            }),
            ..second()
        };
        let none = StatsSnapshot {
            e2e: Summary::default(),
            host_net: Summary::default(),
            host: Summary::default(),
            net: Summary::default(),
            decode: Summary::default(),
            display: Summary::default(),
            pace: Summary::default(),
            moonlight: MoonlightStats::default(),
            skipped: None,
            rtt_us: None,
            extras: Vec::new(),
            battery: None,
            ..full.clone()
        };
        for tier in TIERS {
            let of = |snap| hud::panel(snap, &minute(), tier, false).expect("on");
            let (full, none) = (of(&full), of(&none));
            let was = fit(&fonts, &full, None);
            let is = fit(&fonts, &none, Some(&was));
            let alone = fit(&fonts, &none, None);
            assert_eq!((is.w, is.h), (was.w, was.h), "{tier:?}");
            assert_ne!((alone.w, alone.h), (was.w, was.h), "{tier:?}");
            if let hud::Panel::Grid(grid) = &none {
                assert!(grid.columns[1].is_empty() && alone.h < was.h);
                let (was, is) = (stand(&was), stand(&is));
                assert!(is.iter().all(|word| was.contains(word)), "{is:?}");
            }
            for other in TIERS.into_iter().filter(|t| *t != tier) {
                let shows = hud::panel(&second(), &minute(), other, false).expect("on");
                assert!(fit(&fonts, &shows, Some(&was)) == fit(&fonts, &shows, None));
            }
        }
    }

    /// A panel that is too wide or too tall for its part is smaller, margins and all.
    #[test]
    fn the_panel_fits_a_small_part() {
        let fonts = test_fonts(&[]);
        let shows = hud::panel(&second(), &minute(), StatsVerbosity::Detailed, true).expect("on");
        for (width, height) in [(480, 1080), (1920, 200)] {
            let room = Room {
                width,
                height,
                ..ROOM
            };
            let panel = StatsPanel::fit(&fonts, &shows, &Hud::EMPTY, &room, None);
            let margins = 2.0 * base::OSD_MARGIN * panel.size;
            assert!(panel.size < 1.0);
            assert!(panel.w + margins <= width as f32 + 0.01, "{}", panel.w);
            assert!(panel.h + margins <= height as f32 + 0.01, "{}", panel.h);
        }
    }

    /// Off draws nothing, and Compact a capsule as high as the pills are.
    #[test]
    fn off_draws_nothing_and_compact_a_capsule() {
        let fonts = test_fonts(&[]);
        let draw = |tier| {
            let shows = hud::panel(&second(), &minute(), tier, false);
            let hud = Hud {
                stats: shows.as_ref(),
                ..Hud::EMPTY
            };
            let mut surface = skia_safe::surfaces::raster_n32_premul((640, 360)).unwrap();
            let ui = Frame::default();
            draw_hud(surface.canvas(), &ui, &fonts, &hud, (640, 360), 1.0)
        };
        assert!(draw(StatsVerbosity::Off).is_empty());
        let capsule = draw(StatsVerbosity::Compact);
        let high = Pill::new(Size::Chip, Look::Video, "").height(1.0).ceil() as i32;
        assert_eq!(capsule.len(), 1);
        assert!((high..=high + 4).contains(&capsule[0].height()));
        assert!(capsule[0].width() > 4 * capsule[0].height());
    }

    /// What is inked of a surface.
    fn ink(surface: &mut Surface) -> Option<IRect> {
        let w = surface.width();
        let pixels = surface.peek_pixels().expect("a raster");
        let alphas = pixels.bytes().expect("its bytes").chunks_exact(4);
        let on = alphas.enumerate().filter(|(_, p)| p[3] > 0);
        on.map(|(i, _)| IRect::from_xywh(i as i32 % w, i as i32 / w, 1, 1))
            .reduce(|a, b| IRect::join(&a, &b))
    }

    /// Every chart of the Detailed panel over `minute`, each in the same box on a surface of its
    /// own.
    fn charts(minute: &History, at: Rect) -> Vec<(ChartKind, Option<IRect>)> {
        let shows = hud::panel(&second(), minute, StatsVerbosity::Detailed, true).expect("on");
        let hud::Panel::Grid(grid) = shows else {
            panic!("Detailed is a grid");
        };
        let sections = grid.columns.iter().flatten();
        let charts = sections.filter_map(|s| s.chart.as_ref());
        let drawn = charts.map(|chart| {
            let mut surface = skia_safe::surfaces::raster_n32_premul((240, 80)).unwrap();
            paint_chart(surface.canvas(), at, 1.5, chart);
            (chart.kind, ink(&mut surface))
        });
        drawn.collect()
    }

    /// A chart stays in its box. With no second it draws nothing, not a line along its foot, and
    /// with one it draws that at the right edge.
    #[test]
    fn a_chart_draws_inside_its_box() {
        let at = Rect::from_xywh(20.0, 14.0, 180.0, 51.0);
        let inside = IRect::from_xywh(20, 14, 180, 51);
        for (kind, on) in charts(&History::default(), at) {
            assert_eq!(on, None, "{kind:?}");
        }
        let mut one = History::default();
        one.push(*minute().samples().last().expect("a sample"));
        for minute in [one, minute()] {
            let drawn = charts(&minute, at);
            assert_eq!(drawn.len(), 4);
            for (kind, on) in drawn {
                let on = on.unwrap_or_else(|| panic!("{kind:?} draws"));
                assert_eq!(IRect::join(&on, &inside), inside, "{kind:?}");
                assert!(on.right == inside.right && on.height() > 4, "{kind:?}");
            }
        }
    }

    /// The pictures the look is judged by, on mid grey: each tier and view, and the capsule with a
    /// low battery over a warning.
    /// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_stats`.
    #[test]
    #[ignore]
    fn dump_stats() {
        let d = crate::dump::Dump::from_env((1280, 800));
        let (size, scale) = ((d.w as u32, d.h as u32), d.k() as f32);
        let fonts = test_fonts(&[TEST_FALLBACK]);
        let warned = StatsSnapshot {
            battery: Some(Battery {
                percent: 18,
                charging: false,
            }),
            extras: vec![Extra {
                tier: StatsVerbosity::Compact,
                role: Role::Warn,
                ..words("A warning of the platform, longer than the capsule over it is wide")
            }],
            ..second()
        };
        let frames = [
            ("compact", StatsVerbosity::Compact, false, second()),
            ("compact-warned", StatsVerbosity::Compact, false, warned),
            ("normal-standard", StatsVerbosity::Normal, false, second()),
            ("normal-advanced", StatsVerbosity::Normal, true, second()),
            (
                "detailed-standard",
                StatsVerbosity::Detailed,
                false,
                second(),
            ),
            (
                "detailed-advanced",
                StatsVerbosity::Detailed,
                true,
                second(),
            ),
        ];
        for (name, tier, advanced, snap) in frames {
            let mut surface = d.surface();
            let mid = Color4f::new(0.42, 0.45, 0.49, 1.0);
            surface.canvas().clear(mid);
            let shows = hud::panel(&snap, &minute(), tier, advanced);
            let hud = Hud {
                stats: shows.as_ref(),
                ..Hud::EMPTY
            };
            let ui = Frame::default();
            let on = draw_hud(surface.canvas(), &ui, &fonts, &hud, size, scale);
            println!("{name}: {on:?}");
            d.save(&mut surface, &format!("stats-{name}"));
        }
    }
}
