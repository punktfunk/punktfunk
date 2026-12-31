//! The rows of a card, a menu and a sheet.
//!
//! [`Row`] is one line: a mark, a label, and what it is set to. [`SheetRow`] is a thing one picks
//! from a sheet, as a host or a person: its picture, its name over its state. [`Divider`] and
//! [`Heading`](super::Heading) part groups of them.
//!
//! Both fill the width of what holds them. Focus is the plate on the row's own edge, and a chosen
//! row is filled. A row that is `off` stands in the weakest ink and takes no focus, but for a [`Row`]
//! whose `note` says why: focus finds that one, so that the reason is read out too.

use crate::anim::{springs, EntranceAt};
use crate::icons::{self, Icon};
use crate::render::{plate_on, Look, Painted, Painter, Swap};
use crate::theme::{
    corner, fill, save_layer_alpha, size, space, spinner, surface, wash, Fonts, Frame, Styled,
    Tone, Type, HALF_CAP,
};
use crate::view::prelude::*;
use crate::widgets::{self, ROW_RISE};
use pf_client_core::menu_nav::MenuDir;
use skia_safe::{Canvas, Color4f, RRect, Rect};

pub(super) use crate::theme::space::ROW_PAD;
/// The mark's box at the start of a row.
const ICON: f64 = 20.0;
/// An arrow of a stepper, and between it and the value.
const ARROW: f64 = 14.0;
const ARROW_AIR: f64 = 10.0;
/// A mark at the end of a row, and between it and the words before it.
const END: f64 = 16.0;
const END_AIR: f64 = 8.0;
/// The most of a row that text being typed takes, unless its label leaves more.
const TYPED_SHARE: f64 = 0.55;
/// The most of what a label and its value share that the value takes beside a label of two lines.
const VALUE_SHARE: f64 = 0.5;
/// How far a stepped value travels to its place.
const SLIP: f64 = 14.0;
/// The track of a value that has a range, and how far past its ends a press still takes hold of it.
const TRACK_W: f64 = 120.0;
const TRACK_H: f64 = 6.0;
const TRACK_REACH: f64 = 8.0;
/// A row that is narrower has its track under the label and the value, as wide as the two.
const TRACK_BESIDE: f64 = 480.0;
/// The radius of the dot that marks a value.
const DOT: f64 = 4.0;
/// The caret after what is typed, and the line under text that an input method still composes: under
/// the words, and its height.
const CARET_W: f64 = 2.0;
const CARET_H: f64 = 18.0;
const CARET_AIR: f64 = 3.0;
const COMPOSED: [f64; 2] = [2.0, 1.5];
/// A sheet row's sides to its mark.
pub(super) const SHEET_PAD: f64 = 12.0;
/// Between the name and the state under it: the middles of the two lines, from the row's own.
const NAME_UP: f64 = 11.0;
const STATE_DOWN: f64 = 11.0;
/// From one line of a row to the next: of its label, and of what stands under that. Two lines share the
/// height of a row with one. A row of more is as high as they are, with this air over and under them.
const LABEL_LINE: f64 = 20.0;
const UNDER_LINE: f64 = 18.0;
const LINES_AIR: f64 = 9.0;
/// The most lines that a label and a value go on over, and a note.
const LINES: usize = 2;
const NOTE_LINES: usize = 3;

/// What stands at the end of a row.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum End {
    #[default]
    None,
    /// Left and right change the value. Its two arrows show in focus.
    Steps,
    /// A switch in place of the value, which only a screen reader then says.
    Switch(bool),
    /// OK opens something: a chevron.
    Opens,
    /// The one of a choice that holds: a tick.
    Check,
    /// It is there and not open to this person: a lock.
    Locked,
}

impl End {
    fn icon(self) -> Option<(Icon, Tone)> {
        use pf_client_core::lucide;
        match self {
            End::Opens => Some((icons::CHEVRON_RIGHT, Tone::THIRD)),
            End::Check => Some((Icon(lucide::CHECK), Tone::FULL)),
            End::Locked => Some((Icon(lucide::LOCK), Tone::THIRD)),
            End::None | End::Steps | End::Switch(_) => None,
        }
    }
}

/// A row of a list card or of a menu, 50 high, or 46 where it is `low`: in a menu, and on a page
/// about one thing.
///
/// A value that has no room beside its label leaves that a second line, and one that is long itself goes
/// under it. A row whose words need more lines than two is higher.
#[component]
pub(crate) fn Row(
    label: String,
    icon: Option<Icon>,
    /// What it is set to, at the right.
    value: Option<String>,
    /// What stands there while it is set to nothing, as in an empty text field.
    hint: Option<String>,
    /// Under the label, smaller: why the row is `off`.
    note: Option<String>,
    #[props(default)] end: End,
    #[props(default)] low: bool,
    /// It stands in a sheet ([`Shape::Rows`](crate::widgets::sheet::Shape)), whose corner is wider than a
    /// card's or a menu's: so is the row's own.
    #[props(default)]
    in_sheet: bool,
    /// It removes or ends something: its words are red.
    #[props(default)]
    danger: bool,
    #[props(default)] chosen: bool,
    #[props(default)] off: bool,
    /// Its value is yet to come: a spinner stands in its place.
    #[props(default)]
    loading: bool,
    id: Option<String>,
    #[props(default)] autofocus: bool,
    enter: Option<Enter>,
    /// OK, a click or a tap.
    onpick: Option<EventHandler<()>>,
    /// A click or a tap, where that is something else than OK.
    onpress: Option<EventHandler<()>>,
    /// Left (−1) or right (1) on a row that [`End::Steps`]. Any other row leaves such a step to
    /// what is around it.
    onstep: Option<EventHandler<i32>>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    // A value beside the check says it in words of its own.
    let said = end == End::Check && value.is_none();
    let spoken = [
        Some(&*label),
        value.as_deref().or(hint.as_deref()),
        note.as_deref(),
        said.then(pf_l10n::console::console_palette_selected),
    ];
    let spoken: Vec<&str> = spoken.into_iter().flatten().collect();
    let knob = match end {
        End::Switch(on) => Some(To(f64::from(u8::from(on)), springs::FOCUS.kc())),
        _ => None,
    };
    let steps = onstep.filter(|_| end == End::Steps);
    rsx! {
        paint {
            id,
            fill: true,
            focusable: (!off || note.is_some()).then_some(row_corner(in_sheet)),
            flush: true,
            autofocus,
            enter,
            label: spoken.join(", "),
            value: value.clone().filter(|_| end == End::Steps),
            number: knob,
            crossfades: true,
            painter: Painted::new(Line { label, icon, value, hint, note, end, low, in_sheet, danger, chosen, off, loading, ..Line::default() }),
            onactivate: move |_| onpick.iter().for_each(|f| f.call(())),
            onpress: move |_| onpress.iter().for_each(|f| f.call(())),
            onfocus: move |_| onfocus.iter().for_each(|f| f.call(())),
            onmove: move |e: Event<MenuDir>| {
                let by = match *e.data() {
                    MenuDir::Left => -1,
                    MenuDir::Right => 1,
                    _ => return,
                };
                if let Some(f) = steps {
                    e.prevent_default();
                    f.call(by);
                }
            },
        }
    }
}

/// The corner of a row, which nests in that of the card or the sheet around it.
fn row_corner(in_sheet: bool) -> f64 {
    match in_sheet {
        true => corner::SHEET_ROW,
        false => corner::BLOCK,
    }
}

/// [`Row`]'s painter, and that of a [`RowCards`](super::RowCards) row, which has the last three.
#[derive(Default, PartialEq)]
pub(super) struct Line {
    pub(super) label: String,
    pub(super) icon: Option<Icon>,
    pub(super) value: Option<String>,
    pub(super) hint: Option<String>,
    pub(super) note: Option<String>,
    pub(super) end: End,
    pub(super) low: bool,
    pub(super) in_sheet: bool,
    pub(super) danger: bool,
    pub(super) chosen: bool,
    pub(super) off: bool,
    pub(super) loading: bool,
    /// How far along its range the value is, 0–1, as a track after it.
    pub(super) track: Option<f32>,
    /// Whether the value is this page's own, as a dot at the end. A list with one such row leaves the
    /// room for it on every row.
    pub(super) dot: Option<bool>,
    /// It is typed into: the caret stands after the value, and the row keeps its plate as focus goes to
    /// the keys.
    pub(super) caret: bool,
}

/// Where the parts of a [`Line`] go, by how much room its words have. Widths are px.
struct Laid {
    /// From the row's left side to its words, and to where they end at the most.
    left: f64,
    right: f64,
    label: Vec<String>,
    /// The most room the value has beside the label. Without it the value stands `under` that.
    beside: Option<f64>,
    under: Vec<String>,
    note: Vec<String>,
    /// The track has a line of its own.
    track: bool,
}

impl Laid {
    /// How high its lines are, design units.
    fn high(&self) -> f64 {
        let under = self.under.len() + self.note.len() + usize::from(self.track);
        self.label.len() as f64 * LABEL_LINE + under as f64 * UNDER_LINE
    }

    fn lines(&self) -> usize {
        self.label.len() + self.under.len() + self.note.len() + usize::from(self.track)
    }
}

impl Painter for Line {
    fn measure(&self, fonts: &Fonts, k: f64, width: Option<f32>) -> (f32, f32) {
        let one = if self.low {
            size::ROW_LOW_H
        } else {
            size::ROW_H
        };
        let Some(w) = width else {
            return (0.0, one as f32);
        };
        let laid = self.laid(fonts, f64::from(w) * k, k);
        let high = match laid.lines() <= LINES {
            true => one,
            false => laid.high() + 2.0 * LINES_AIR,
        };
        (w, high as f32)
    }

    fn reads_clock(&self, _: bool) -> bool {
        self.loading
    }

    fn ground(&self, canvas: &Canvas, ui: &Frame, rect: Rect, k: f64, look: &Look) {
        if self.caret {
            let corner = row_corner(self.in_sheet);
            plate_on(canvas, ui, rect, corner, 1.0 - look.focus, k);
        }
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        coming(canvas, rect, k, look, || {
            if self.chosen {
                chosen(canvas, ui, rect, row_corner(self.in_sheet), k);
            }
            let ink = |tone| ui.ink(if self.off { Tone::OFF } else { tone });
            let named = match self.danger && !self.off {
                true => surface::danger(ui),
                false => ink(Tone::FULL),
            };
            let cy = f64::from(rect.center_y());
            if let Some(icon) = self.icon {
                let tint = match self.danger {
                    true => named,
                    false => between(ink(Tone::SECOND), named, look.focus),
                };
                let x = f64::from(rect.left) + ROW_PAD * k;
                mark(canvas, icon, x, cy, ICON, k, tint);
            }
            let laid = self.laid(fonts, rect.width().into(), k);
            let x = f64::from(rect.left) + laid.left;
            let room = laid.right - laid.left;
            let mut top = cy - laid.high() / 2.0 * k;
            let labels = laid.label.len() as f64 * LABEL_LINE * k;
            // A track of its own is under the value too.
            let beside = if laid.track { top + labels / 2.0 } else { cy };
            self.end(canvas, ui, fonts, rect, &laid, beside, k, look);
            let words = fonts.at(Type::ROW, k);
            for line in &laid.label {
                fitted(
                    canvas,
                    &words,
                    line,
                    x,
                    top + LABEL_LINE / 2.0 * k,
                    named,
                    room,
                );
                top += LABEL_LINE * k;
            }
            top += laid.under.len() as f64 * UNDER_LINE * k;
            let small = fonts.at(Type::NOTE, k);
            for line in &laid.note {
                let (mid, ink) = (top + UNDER_LINE / 2.0 * k, ui.ink(Tone::SECOND));
                fitted(canvas, &small, line, x, mid, ink, room);
                top += UNDER_LINE * k;
            }
        });
    }
}

impl Line {
    /// What stands at the end as the value, and in which ink. A row that waits has none yet, and a switch
    /// takes its place.
    fn said(&self) -> Option<(&str, Tone)> {
        let shows = !self.loading && !matches!(self.end, End::Switch(_));
        let value = self.value.as_deref().map(|v| (v, Tone::SECOND));
        let hint = || self.hint.as_deref().map(|h| (h, Tone::THIRD));
        value.or_else(hint).filter(|_| shows)
    }

    /// From a row's left side to its words, design units.
    fn words_from(marked: bool) -> f64 {
        ROW_PAD + if marked { ICON + ROW_PAD } else { 0.0 }
    }

    /// Its parts in a row `width` px wide. They stand as they do in focus, where a value has its arrows,
    /// so that no line breaks anew as focus comes.
    fn laid(&self, fonts: &Fonts, width: f64, k: f64) -> Laid {
        let left = Line::words_from(self.icon.is_some()) * k;
        let dot = self.dot.map_or(0.0, |_| 2.0 * DOT + ARROW_AIR);
        let track = self.track.is_some() && width < TRACK_BESIDE * k;
        let said = self.said();
        let steps = self.end == End::Steps && !self.off && self.track.is_none();
        let end = match self.end {
            _ if self.caret => 0.0,
            _ if self.loading => size::SPINNER,
            End::Switch(_) => size::SWITCH_W,
            end if end.icon().is_some() => END + said.map_or(0.0, |_| END_AIR),
            _ if steps && said.is_some() => 2.0 * (ARROW + ARROW_AIR),
            _ if self.track.is_some() && !track => TRACK_W + 2.0 * (ARROW + ARROW_AIR),
            _ => 0.0,
        };
        let right = width - (ROW_PAD + dot + end) * k;
        let (words, gap) = (fonts.at(Type::ROW, k), ROW_PAD * k);
        let wide = |s: &str| f64::from(words.measure(s));
        // In focus a value is semibold, which is the wider of its two weights.
        let value = said.map(|(v, _)| f64::from(fonts.at(Type::CONTROL, k).measure(v)));
        let free = right - left;
        let own = wide(&self.label);
        let broken_in = |room: f64| broken(&words, &self.label, room, LINES);
        let mut under = Vec::new();
        let (label, beside, right) = match value {
            _ if self.caret => {
                let most = (width * TYPED_SHARE).max(free - own - gap);
                (broken_in(free - most - gap), Some(most), right - most - gap)
            }
            None if end > 0.0 => (broken_in(free - gap), None, right - gap),
            None => (broken_in(free), None, right),
            Some(v) => {
                let room = free - v - gap;
                let beside = broken_in(room);
                let widest = beside.iter().map(|l| wide(l)).fold(0.0, f64::max);
                let two = v <= free * VALUE_SHARE && widest <= room + 0.5;
                if beside.len() == 1 && widest <= room || two || track {
                    (beside, Some((free - gap - widest).max(v)), right - v - gap)
                } else {
                    let (value, _) = said.expect("a value that was measured");
                    under = broken(&fonts.at(Type::CONTROL, k), value, free, LINES);
                    (broken_in(free), None, right)
                }
            }
        };
        let small = fonts.at(Type::NOTE, k);
        let note = self.note.as_ref();
        let note = note.map(|note| broken(&small, note, right - left, NOTE_LINES));
        Laid {
            left,
            right,
            label,
            beside,
            under,
            note: note.unwrap_or_default(),
            track,
        }
    }

    /// Draws what stands at the end, and the value: about the line `beside`, or under the label.
    #[allow(clippy::too_many_arguments)]
    fn end(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        laid: &Laid,
        beside: f64,
        k: f64,
        look: &Look,
    ) {
        let ink = |tone| ui.ink(if self.off { Tone::OFF } else { tone });
        let cy = f64::from(rect.center_y());
        let mut right = f64::from(rect.right) - ROW_PAD * k;
        if let Some(on) = self.dot {
            if on {
                let at = ((right - DOT * k) as f32, cy as f32);
                canvas.draw_circle(at, (DOT * k) as f32, &fill(surface::accent_ink(ui)));
            }
            right -= (2.0 * DOT + ARROW_AIR) * k;
        }
        if self.caret {
            let most = laid.beside.unwrap_or_default();
            return self.typed(canvas, ui, fonts, rect, (right, most), k);
        }
        if self.loading {
            let r = size::SPINNER / 2.0 * k;
            return spinner(canvas, ui, right - r, cy, r, look.t);
        }
        if let End::Switch(on) = self.end {
            let knob = look.number.unwrap_or(f64::from(u8::from(on)));
            return widgets::switch(canvas, ui, (right, cy), knob, !self.off, k);
        }
        let at = end_mark(canvas, self.end, right, cy, k, &ink);
        let Some((value, rest)) = self.said() else {
            return;
        };
        let steps = self.end == End::Steps && !self.off;
        let lit = if steps { look.focus } else { 0.0 };
        let arrow = faded(ui.ink(Tone::SECOND), lit);
        let arrows = |left: f64, right: f64, cy: f64| {
            mark(canvas, icons::CHEVRON_LEFT, left, cy, ARROW, k, arrow);
            mark(canvas, icons::CHEVRON_RIGHT, right, cy, ARROW, k, arrow);
        };
        if let Some(share) = self.track {
            // The track keeps its place whatever the value is, so that a press finds it.
            let mut track = track_in(rect, self.dot.is_some(), self.icon.is_some(), k);
            if laid.track {
                let foot = cy + (laid.high() / 2.0 - UNDER_LINE / 2.0) * k;
                track.offset((0.0, foot as f32 - track.center_y()));
            }
            let (round, mid) = (track.height() / 2.0, track.center_y().into());
            let full =
                Rect::from_xywh(track.left, track.top, track.width() * share, track.height());
            canvas.draw_round_rect(track, round, round, &fill(ui.fg(wash::SWITCH_OFF)));
            canvas.draw_round_rect(full, round, round, &fill(ink(Tone::FULL)));
            let left = f64::from(track.left) - (ARROW_AIR + ARROW) * k;
            arrows(left, f64::from(track.right) + ARROW_AIR * k, mid);
            if !laid.track {
                right = left - ARROW_AIR * k;
            }
        }
        let tint = between(ink(rest), ink(Tone::FULL), lit);
        let steps = if self.track.is_some() { 0.0 } else { lit };
        let Some(most) = laid.beside else {
            let x = f64::from(rect.left) + laid.left;
            let labels = laid.label.len() as f64 * LABEL_LINE;
            let mut mid = cy + (labels - laid.high() / 2.0 + UNDER_LINE / 2.0) * k;
            for line in &laid.under {
                let swap = look.swap.filter(|_| laid.under.len() == 1);
                let (at, most) = ((x, mid), laid.right - laid.left);
                stepped(canvas, fonts, line, at, true, most, (tint, lit), k, swap);
                mid += UNDER_LINE * k;
            }
            if steps > 0.01 {
                let by = (ARROW + ARROW_AIR) * k;
                arrows(right - ARROW * k - by, right - ARROW * k, cy);
            }
            return;
        };
        let right = at.map_or(right, |at| at - END_AIR * k) - steps * (ARROW + ARROW_AIR) * k;
        let at = (right, beside);
        let left = stepped(
            canvas,
            fonts,
            value,
            at,
            false,
            most,
            (tint, lit),
            k,
            look.swap,
        );
        if steps > 0.01 {
            arrows(left - (ARROW_AIR + ARROW) * k, right + ARROW_AIR * k, cy);
        }
    }

    /// The text that is being typed, up to `right` and at `most` so wide, px, with what an input method
    /// still composes and the caret after it. A text that is longer than its room loses its start.
    fn typed(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        (right, most): (f64, f64),
        k: f64,
    ) {
        let (cy, composed) = (f64::from(rect.center_y()), ui.preedit.as_str());
        let right = right - (CARET_AIR + CARET_W) * k;
        let words = fonts.at(Type::CONTROL, k);
        let (text, ink) = match (&self.value, composed) {
            (None, "") => {
                // One that has no room would lose its start, which says what it is.
                let fits = |hint: &&String| f64::from(words.measure(hint)) <= most;
                let hint = self.hint.as_ref().filter(fits);
                (hint.cloned().unwrap_or_default(), ui.ink(Tone::THIRD))
            }
            (value, _) => {
                let text = format!("{}{composed}", value.as_deref().unwrap_or_default());
                (text, ui.ink(Tone::FULL))
            }
        };
        let left = right - most;
        let x = right - f64::from(words.measure(&text));
        canvas.save();
        let room = Rect::from_ltrb(left as f32, rect.top, right as f32, rect.bottom);
        canvas.clip_rect(room, None, true);
        words.mid(canvas, &text, x, cy, ink);
        if !composed.is_empty() {
            let own = words.measure(composed);
            let under = (cy + words.size() / 2.0 + COMPOSED[0] * k) as f32;
            let line = Rect::from_xywh(right as f32 - own, under, own, (COMPOSED[1] * k) as f32);
            canvas.draw_rect(line, &fill(ui.ink(Tone::SECOND)));
        }
        canvas.restore();
        let (w, h) = ((CARET_W * k) as f32, (CARET_H * k) as f32);
        let bar = Rect::from_xywh((right + CARET_AIR * k) as f32, cy as f32 - h / 2.0, w, h);
        canvas.draw_rect(bar, &fill(ui.ink(Tone::FULL)));
        let device = canvas.local_to_device_as_3x3();
        let (field, _) = device.map_rect(rect);
        let at = device.map_point((bar.left, rect.top)).x;
        ui.caret.set(Some((field, at - field.left)));
    }
}

/// Where the track of a row in `rect` lies across, px, in the middle of its height. `dots` says whether
/// the row leaves the room of a dot, and `marked` whether it has an icon.
fn track_in(rect: Rect, dots: bool, marked: bool, k: f64) -> Rect {
    let dot = if dots { 2.0 * DOT + ARROW_AIR } else { 0.0 };
    let right = f64::from(rect.right) - (ROW_PAD + dot + ARROW + ARROW_AIR) * k;
    let left = f64::from(rect.left) + (Line::words_from(marked) + ARROW + ARROW_AIR) * k;
    let under = f64::from(rect.width()) < TRACK_BESIDE * k;
    let (w, h) = (if under { right - left } else { TRACK_W * k }, TRACK_H * k);
    let top = f64::from(rect.center_y()) - h / 2.0;
    Rect::from_xywh((right - w) as f32, top as f32, w as f32, h as f32)
}

/// How far along the track of a row `width` wide `x` is, 0–1. A press as far as [`TRACK_REACH`] past
/// an end is on that end. `None` beside it. Design units.
pub(super) fn along_track(x: f64, width: f64, dots: bool, marked: bool) -> Option<f32> {
    let row = Rect::from_wh(width as f32, size::ROW_H as f32);
    let track = track_in(row, dots, marked, 1.0);
    let (x, reach) = (x as f32, TRACK_REACH as f32);
    let on = x >= track.left - reach && x < track.right + reach;
    on.then(|| ((x - track.left) / track.width()).clamp(0.0, 1.0))
}

/// `value` up to `end`, or from there where it `leads`, semibold as far as `lit` says. After a step the
/// former one makes way for it, against the way of the step. Answers with where it starts, px.
#[allow(clippy::too_many_arguments)]
fn stepped(
    canvas: &Canvas,
    fonts: &Fonts,
    value: &str,
    (end, cy): (f64, f64),
    leads: bool,
    most: f64,
    (ink, lit): (Color4f, f64),
    k: f64,
    swap: Option<Swap>,
) -> f64 {
    let mut start = end;
    let mut draw = |text: &str, dx: f64, strength: f64| {
        for (style, share) in [(Type::VALUE, 1.0 - lit), (Type::CONTROL, lit)] {
            if share * strength < 0.01 {
                continue;
            }
            let words = fonts.at(style, k);
            let w = f64::from(words.measure(text)).min(most);
            let from = if leads { end } else { end - w };
            let ink = faded(ink, share * strength);
            fitted(canvas, &words, text, from + dx, cy, ink, w);
            start = start.min(from);
        }
    };
    let Some(swap) = swap else {
        draw(value, 0.0, 1.0);
        return start;
    };
    // Past its place the new value runs back, and the former one stays gone.
    let gone = (swap.left / swap.from).clamp(0.0, 1.0);
    let dx = SLIP * swap.left * k;
    canvas.save();
    let from = if leads { end } else { end - most };
    let field = Rect::from_ltrb(from as f32, -f32::MAX, (from + most) as f32, f32::MAX);
    canvas.clip_rect(field, None, true);
    draw(swap.was, dx - SLIP * swap.way * k, gone);
    draw(value, dx, 1.0 - gone);
    canvas.restore();
    start
}

/// A row of a sheet, 68 high: a mark of 44, a name over a state, and what stands at the end.
///
/// `mark` paints a square of [`size::SHEET_MARK`]: a host's picture, a person's circle. It is the
/// row's own, so it dips and arrives with it.
#[component]
pub(crate) fn SheetRow<Pic: Painter + Clone + PartialEq + 'static>(
    mark: Pic,
    name: String,
    state: Option<String>,
    /// Short words at the end, after the mark there, in the accent: that this one is in use.
    word: Option<String>,
    #[props(default)] end: End,
    /// It is there and not in use, as a host that sleeps: its name is second rank.
    #[props(default)]
    resting: bool,
    #[props(default)] chosen: bool,
    #[props(default)] off: bool,
    id: Option<String>,
    #[props(default)] autofocus: bool,
    enter: Option<Enter>,
    onpick: Option<EventHandler<()>>,
    /// The options button, or a press that is held: the row's own menu.
    onmenu: Option<EventHandler<()>>,
    onfocus: Option<EventHandler<()>>,
) -> Element {
    let spoken = [Some(&name), state.as_ref(), word.as_ref()];
    let spoken = spoken.into_iter().flatten().map(String::as_str);
    let spoken: Vec<&str> = spoken.filter(|s| !s.is_empty()).collect();
    rsx! {
        paint {
            id,
            fill: true,
            focusable: (!off).then_some(corner::SHEET_ROW),
            flush: true,
            autofocus,
            enter,
            label: spoken.join(", "),
            crossfades: true,
            painter: Painted::new(Entry { mark, name, state, word, end, resting, chosen, off }),
            onactivate: move |_| onpick.iter().for_each(|f| f.call(())),
            onsecondary: move |_| onmenu.iter().for_each(|f| f.call(())),
            onfocus: move |_| onfocus.iter().for_each(|f| f.call(())),
        }
    }
}

#[derive(PartialEq)]
struct Entry<Pic> {
    mark: Pic,
    name: String,
    state: Option<String>,
    word: Option<String>,
    end: End,
    resting: bool,
    chosen: bool,
    off: bool,
}

impl<Pic: Painter + PartialEq> Painter for Entry<Pic> {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), size::SHEET_ROW_H as f32)
    }

    fn reads_clock(&self, reduced: bool) -> bool {
        self.mark.reads_clock(reduced)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, rect: Rect, k: f64, look: &Look) {
        coming(canvas, rect, k, look, || {
            if self.chosen {
                chosen(canvas, ui, rect, corner::SHEET_ROW, k);
            }
            let ink = |tone| ui.ink(if self.off { Tone::OFF } else { tone });
            let cy = f64::from(rect.center_y());
            let side = size::SHEET_MARK * k;
            let x = f64::from(rect.left) + SHEET_PAD * k;
            let square =
                Rect::from_xywh(x as f32, (cy - side / 2.0) as f32, side as f32, side as f32);
            let own = Look {
                room: square,
                ..*look
            };
            self.mark.paint(canvas, ui, fonts, square, k, &own);
            let mut end = f64::from(rect.right) - SHEET_PAD * k;
            if let Some(word) = &self.word {
                let note = fonts.at(Type::NOTE, k);
                end -= f64::from(note.measure(word));
                note.mid(canvas, word, end, cy, lit(ui, self.off));
                end -= END_AIR * k;
            }
            let tint = |tone| {
                if self.word.is_some() {
                    lit(ui, self.off)
                } else {
                    ink(tone)
                }
            };
            if let Some(at) = end_mark(canvas, self.end, end, cy, k, &tint) {
                end = at - END_AIR * k;
            }
            let x = x + side + ROW_PAD * k;
            let named = ink(if self.resting {
                Tone::SECOND
            } else {
                Tone::FULL
            });
            let (up, down) = match self.state {
                Some(_) => (NAME_UP * k, STATE_DOWN * k),
                None => (0.0, 0.0),
            };
            let room = end - x;
            fitted(
                canvas,
                &fonts.at(Type::TILE, k),
                &self.name,
                x,
                cy - up,
                named,
                room,
            );
            if let Some(state) = &self.state {
                let note = fonts.at(Type::NOTE, k);
                fitted(canvas, &note, state, x, cy + down, ink(Tone::SECOND), room);
            }
        });
    }
}

/// A line between two groups in a sheet, from the rows' marks to their ends.
#[component]
pub(crate) fn Divider() -> Element {
    rsx! {
        paint { fill: true, painter: Painted::new(Rule) }
    }
}

#[derive(PartialEq)]
struct Rule;

/// The line, and the air over and under it.
const RULE: f64 = 1.0;

impl Painter for Rule {
    fn measure(&self, _: &Fonts, _: f64, width: Option<f32>) -> (f32, f32) {
        (width.unwrap_or(0.0), (RULE + 2.0 * SHEET_PAD) as f32)
    }

    fn paint(&self, canvas: &Canvas, ui: &Frame, _: &Fonts, rect: Rect, k: f64, _: &Look) {
        let (pad, h) = ((SHEET_PAD * k) as f32, ((RULE * k) as f32).max(1.0));
        let line = Rect::from_xywh(
            rect.left + pad,
            rect.center_y() - h / 2.0,
            rect.width() - 2.0 * pad,
            h,
        );
        canvas.draw_rect(line, &fill(ui.fg(wash::DIVIDER)));
    }
}

/// Draws through `paint` what stands in `rect`, risen and faded in as far as its node has arrived,
/// and pushed by the recoil of a refused step.
pub(super) fn coming(canvas: &Canvas, rect: Rect, k: f64, look: &Look, paint: impl FnOnce()) {
    let EntranceAt { travel, fade } = look.arrived;
    let by = look.recoil + (1.0 - travel) * ROW_RISE * k;
    canvas.save();
    canvas.translate((0.0, by as f32));
    let layered = fade < 1.0;
    if layered {
        save_layer_alpha(canvas, rect, fade as f32);
    }
    paint();
    if layered {
        canvas.restore();
    }
    canvas.restore();
}

/// The ink of a word that marks one row out from the others.
fn lit(ui: &Frame, off: bool) -> Color4f {
    if off {
        ui.ink(Tone::OFF)
    } else {
        surface::accent_ink(ui)
    }
}

/// The fill of the chosen one.
fn chosen(canvas: &Canvas, ui: &Frame, rect: Rect, corner: f64, k: f64) {
    let c = (corner * k) as f32;
    canvas.draw_rrect(RRect::new_rect_xy(rect, c, c), &fill(ui.fg(wash::CHOSEN)));
}

/// `end`'s mark up to `right`, and where it starts, px.
fn end_mark(
    canvas: &Canvas,
    end: End,
    right: f64,
    cy: f64,
    k: f64,
    ink: &dyn Fn(Tone) -> Color4f,
) -> Option<f64> {
    let (icon, tone) = end.icon()?;
    let at = right - END * k;
    mark(canvas, icon, at, cy, END, k, ink(tone));
    Some(at)
}

/// `icon` in a box of `side` design units whose left edge is `x`, centred on `cy`.
pub(super) fn mark(canvas: &Canvas, icon: Icon, x: f64, cy: f64, side: f64, k: f64, ink: Color4f) {
    let cx = (x + side * k / 2.0) as f32;
    icons::draw_icon(
        canvas,
        icon,
        cx,
        cy as f32,
        (side * k) as f32,
        k as f32,
        ink,
    );
}

/// `text` from `x`, centred on `cy`, cut with an ellipsis where it is wider than `room` px.
pub(super) fn fitted(
    canvas: &Canvas,
    words: &Styled,
    text: &str,
    x: f64,
    cy: f64,
    ink: Color4f,
    room: f64,
) {
    let baseline = cy + words.size() * HALF_CAP;
    words.draw_clipped(canvas, text, x, baseline, ink, room.max(0.0) + 0.5);
}

/// `text` in lines no wider than `room` px, broken between words and after a hyphen, `most` at the
/// most: the last one has all that is left. [`fitted`] cuts a line that is wider all the same.
pub(crate) fn broken(words: &Styled, text: &str, room: f64, most: usize) -> Vec<String> {
    let fits = |line: &str| f64::from(words.measure(line.trim_end())) <= room + 0.5;
    if fits(text) {
        return vec![text.to_owned()];
    }
    let (mut lines, mut line) = (Vec::new(), String::new());
    for piece in text.split_inclusive([' ', '-']) {
        let longer = format!("{line}{piece}");
        if line.is_empty() || lines.len() + 1 >= most || fits(&longer) {
            line = longer;
        } else {
            lines.push(std::mem::replace(&mut line, piece.to_owned()));
        }
    }
    lines.push(line);
    let trimmed = lines.iter().map(|line| line.trim_end().to_owned());
    trimmed.collect()
}

/// `ink` at this share of its strength.
pub(super) fn faded(ink: Color4f, by: f64) -> Color4f {
    Color4f {
        a: ink.a * by as f32,
        ..ink
    }
}

/// The ink `by` of the way from `rest` to `lit`.
pub(super) fn between(rest: Color4f, lit: Color4f, by: f64) -> Color4f {
    Color4f {
        a: rest.a + (lit.a - rest.a) * by as f32,
        ..lit
    }
}

/// Where a row's words start, from the edge of the card it stands in.
pub(super) const TEXT_EDGE: f64 = space::LIST_INSET + ROW_PAD;
