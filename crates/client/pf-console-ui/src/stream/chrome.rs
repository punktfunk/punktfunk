//! The stream's chrome over the video: the resize notice, the loss card, the stats panel, the
//! corner pills and the pill at the foot. It is a tree of its own ([`HudView`]) that says when it has
//! to be drawn again and which pixels it drew on, so that a presenter blends only those.
//!
//! On a side of a split window the chrome draws inside that side's part.

use crate::glyphs::pad_icon;
use crate::icons::{draw_icon, Icon};
use crate::render::{self, Painted, Painter};
use crate::theme::{
    corner, fade, fill, pitch, size, spinner, surface, wash, Fonts, Frame, Tone, Type, ERROR, W,
};
use crate::view::prelude::*;
use crate::view::Host;
use crate::widgets::sheet::WIDTH_SHARE;
use crate::widgets::{Lead, Look, Mark, Pill, Size, Tag, Trail};

use super::stats::StatsPanel;
use pf_client_core::lucide;
use punktfunk_core::config::GamepadPref;
use punktfunk_core::hud::{self, HudCorner};
use skia_safe::{Canvas, Color4f, IRect, Rect};
use std::cell::Ref;
use std::rc::Rc;

/// Chrome metrics in px at 100 % (96 dpi). Multiply by the display scale: the overlay
/// is 1:1 in physical pixels, so an unscaled 14 px OSD is half-size on a 200 % panel.
pub(crate) mod base {
    /// OSD/hint size; scale is a multiplier on this.
    pub const FONT_PX: f32 = 14.0;
    pub const OSD_MARGIN: f32 = 12.0;
    /// Between two corner pills.
    pub const PILL_GAP: f32 = 8.0;
    /// Under the pill at the foot, where the host names no other air ([`Hud::pill_air`]).
    pub const PILL_BOTTOM: f32 = 24.0;
}

/// What the chrome shows.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Hud<'a> {
    pub stats: Option<&'a hud::Panel>,
    pub stats_corner: HudCorner,
    /// The stats panel's size on top of the display scale.
    pub stats_scale: f32,
    pub mic_notice: Option<bool>,
    /// The speakers' mute sentence; empty while none shows.
    pub audio_mute: &'a str,
    pub access: Option<&'a str>,
    /// The pill at the foot, and whether it stays. One that does not fades out, and so does one that is
    /// no more while nothing takes its place.
    pub pill: Option<&'a str>,
    pub pill_stays: bool,
    /// The air under it, design units.
    pub pill_air: f32,
    /// Each held number with the seconds its place still waits.
    pub held: &'a [(u8, u32)],
    /// The side's players, as tags on a chip beside `pad`'s silhouette, and whether they stay; empty
    /// draws no chip.
    pub tags: &'a [u8],
    pub tags_stay: bool,
    pub pad: GamepadPref,
    /// The side lost its last controller: a card over the dimmed part says so.
    pub lost: bool,
    /// The stream takes another size: a scrim covers the picture until it has that.
    pub resizing: bool,
}

impl Hud<'_> {
    #[cfg(test)]
    pub(crate) const EMPTY: Hud<'static> = Hud {
        stats: None,
        stats_corner: HudCorner::TopLeft,
        stats_scale: 1.0,
        mic_notice: None,
        audio_mute: "",
        access: None,
        pill: None,
        pill_stays: true,
        pill_air: base::PILL_BOTTOM,
        held: &[],
        tags: &[],
        tags_stay: true,
        pad: GamepadPref::Auto,
        lost: false,
        resizing: false,
    };

    /// Something of it is over the picture.
    pub(crate) fn shows(&self) -> bool {
        let words = [self.access, self.pill].iter().any(Option::is_some);
        let words = words || self.mic_notice.is_some() || !self.audio_mute.is_empty();
        let players = !self.held.is_empty() || !self.tags.is_empty();
        self.stats.is_some() || words || players || self.lost || self.resizing
    }
}

/// Draws `hud` at rest, in a tree of its own. Answers what it drew on.
#[cfg(test)]
pub(crate) fn draw_hud(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    hud: &Hud,
    size: (u32, u32),
    scale: f32,
) -> Vec<IRect> {
    let mut view = HudView::new();
    let mut off = skia_safe::surfaces::raster_n32_premul((8, 8)).unwrap();
    let still = Hud {
        resizing: false,
        ..*hud
    };
    while view.show(ui, fonts, &still, size, scale) {
        view.draw(off.canvas(), ui, fonts, 1.0 / 60.0);
    }
    view.show(ui, fonts, hud, size, scale);
    view.draw(canvas, ui, fonts, 0.0);
    view.painted().to_vec()
}

/// One side's chrome. It is no screen: a plain `--connect` side has no console to give it a context,
/// and it takes no input, so it has a view and no step.
pub(crate) struct HudView {
    host: Host<ViewProps>,
    /// The part it draws in, from the canvas's corner, px.
    part: Rect,
}

impl HudView {
    pub(crate) fn new() -> HudView {
        HudView {
            host: Host::new(View),
            part: Rect::new_empty(),
        }
    }

    /// Brings the view to `hud` over a part of `width`×`height` px at display `scale`, and
    /// answers whether it draws something else there than it last did. While nothing changed
    /// this copies no text and runs no component. A stats panel that `hud` has no more is kept until
    /// it has faded out, with its last figures.
    pub(crate) fn show(
        &mut self,
        ui: &Frame,
        fonts: &Fonts,
        hud: &Hud,
        (width, height): (u32, u32),
        scale: f32,
    ) -> bool {
        let room = Room {
            width,
            height,
            scale,
            faces: fonts.faces(),
            language: pf_l10n::language(),
        };
        self.part = Rect::from_wh(width as f32, height as f32);
        let next = {
            let shown = self.host.shown();
            let was = shown.as_ref().map(|s| &*s.hud);
            let left = was.is_some_and(Shown::panel_leaves) && self.host.peek().has_left(STATS);
            let same = !left && was.is_some_and(|s| s.is(hud, &room));
            (!same).then(|| Shown::of(hud, fonts, room, was, left))
        };
        if let Some(hud) = next.map(Rc::new) {
            self.host.show(ViewProps { hud });
        }
        let k = self.k();
        self.host.tree().needs_frame(ui, fonts, self.part, k)
    }

    /// The scale of what is shown, which float noise on one display does not change.
    fn k(&self) -> f64 {
        let shown = self.host.shown();
        (shown.as_ref()).map_or(1.0, |s| f64::from(s.hud.room.scale))
    }

    /// Draws what [`Self::show`] last brought, all of it, `dt` seconds after it last drew.
    pub(crate) fn draw(&mut self, canvas: &Canvas, ui: &Frame, fonts: &Fonts, dt: f64) {
        let shown = self.host.shown().clone();
        let Some(props) = shown else {
            return;
        };
        let (k, part) = (self.k(), self.part);
        let step = |_: &mut Host<_>, (): ()| props.clone();
        let first = props.clone();
        Host::frame(
            &mut self.host,
            |h| h,
            first,
            canvas,
            ui,
            fonts,
            part,
            k,
            dt,
            step,
        );
    }

    /// What is drawn, by the name it has in the tree: where it is and its opacity.
    #[cfg(test)]
    pub(crate) fn stand(&self) -> Vec<(String, Rect, f32)> {
        let stand = self.host.peek().stand().into_iter();
        stand.map(|(_, id, at, there)| (id, at, there)).collect()
    }

    /// What it last drew on, in the pixels of its surface: a rectangle each for the scrim, the loss
    /// card, the stats panel and every pill, in that order.
    pub(crate) fn painted(&self) -> Ref<'_, [IRect]> {
        self.host.painted()
    }

    /// The edits and the layouts of the last frame.
    #[cfg(test)]
    pub(crate) fn work(&mut self) -> (usize, usize) {
        let done = self.host.tree().last();
        (done.edits, done.layouts)
    }
}

/// What a size is measured for: the part's size in px, the display scale, how many faces the
/// fonts hold and the language, which picks the shapes of Han characters.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Room {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) scale: f32,
    pub(super) faces: usize,
    pub(super) language: &'static str,
}

/// The stats panel's name in the tree.
const STATS: &str = "stats";
/// The name of the pill at the foot.
const PILL: &str = "pill";

/// A [`Hud`] that owns its texts, with what fits them to the part they stand in, and what of the one
/// before it is on its way out.
#[derive(PartialEq)]
struct Shown {
    /// Also one that fades out: then `stats` is not set.
    panel: Option<StatsPanel>,
    stats: bool,
    corner: HudCorner,
    stats_scale: f32,
    mic_notice: Option<bool>,
    audio_mute: String,
    access: Option<String>,
    pill: Option<String>,
    /// What the pill says, or said last.
    last_pill: Option<String>,
    /// It says what it said last. So it fades back in where it still fades out, and any other text
    /// stands at once.
    pill_again: bool,
    pill_stays: bool,
    pill_air: f32,
    /// The bottom pill's size over the display scale.
    pill_size: f32,
    held: Vec<(u8, u32)>,
    tags: Vec<u8>,
    tags_stay: bool,
    pad: GamepadPref,
    lost: bool,
    resizing: bool,
    room: Room,
}

/// A pill of a corner's column, and what tells it from the others there.
struct Row {
    key: String,
    chip: Chip,
    /// It fades in as it comes, and whether it stays: the players' tags alone.
    fades: Option<bool>,
}

impl Row {
    fn of(key: &str, chip: Chip) -> Row {
        Row {
            key: key.to_owned(),
            chip,
            fades: None,
        }
    }
}

impl Shown {
    /// `hud` after `was`. The panel of `was` stays on its way out, but for one that has `left`. A new
    /// one keeps the room of the one before it, while its texts and its size are measured alike.
    fn of(hud: &Hud, fonts: &Fonts, room: Room, was: Option<&Shown>, left: bool) -> Shown {
        let (width, scale) = (room.width as f32, room.scale);
        // The capture hint already fills most of a 1280 px window at 100 %; fit to the window
        // (4 % gutter) so 2× scale does not overrun both edges.
        let pill_size = hud.pill.map_or(1.0, |text| {
            let w = Pill::new(Size::Chip, Look::Video, text).measure(fonts, f64::from(scale));
            fit_scale(scale, w as f32, width * 0.96) / scale
        });
        let panel = match hud.stats {
            Some(stats) => {
                let was = was.filter(|s| {
                    let same = s.room.faces == room.faces && s.room.language == room.language;
                    same && s.stats_scale == hud.stats_scale
                });
                let was = was.and_then(|s| s.panel.as_ref());
                Some(StatsPanel::fit(fonts, stats, hud, &room, was))
            }
            None => was.filter(|_| !left).and_then(|s| s.panel.clone()),
        };
        let said = was.and_then(|s| s.last_pill.as_deref());
        Shown {
            panel,
            stats: hud.stats.is_some(),
            corner: hud.stats_corner,
            stats_scale: hud.stats_scale,
            mic_notice: hud.mic_notice,
            audio_mute: hud.audio_mute.to_owned(),
            access: hud.access.map(str::to_owned),
            pill: hud.pill.map(str::to_owned),
            last_pill: hud.pill.or(said).map(str::to_owned),
            pill_again: hud.pill == said,
            pill_stays: hud.pill_stays,
            pill_air: hud.pill_air,
            pill_size,
            held: hud.held.to_vec(),
            tags: hud.tags.to_vec(),
            tags_stay: hud.tags_stay,
            pad: hud.pad,
            lost: hud.lost,
            resizing: hud.resizing,
            room,
        }
    }

    /// What it was told to show, without what is on its way out.
    fn hud(&self) -> Hud<'_> {
        Hud {
            stats: (self.panel.as_ref().filter(|_| self.stats)).map(|p| &*p.shows),
            stats_corner: self.corner,
            stats_scale: self.stats_scale,
            mic_notice: self.mic_notice,
            audio_mute: &self.audio_mute,
            access: self.access.as_deref(),
            pill: self.pill.as_deref(),
            pill_stays: self.pill_stays,
            pill_air: self.pill_air,
            held: &self.held,
            tags: &self.tags,
            tags_stay: self.tags_stay,
            pad: self.pad,
            lost: self.lost,
            resizing: self.resizing,
        }
    }

    /// The stats are off, and their panel may still be on its way out.
    fn panel_leaves(&self) -> bool {
        self.panel.is_some() && !self.stats
    }

    /// Whether `hud` in `room` looks as this does. A scale counts in percent: fine enough for every
    /// display's, and float noise on one display is no change.
    fn is(&self, hud: &Hud, room: &Room) -> bool {
        let percent = |scale: f32| (scale * 100.0).round();
        let mut room = *room;
        if percent(room.scale) == percent(self.room.scale) {
            room.scale = self.room.scale;
        }
        self.room == room && self.hud() == *hud
    }

    /// The side's players, as tags on one chip, then each held place: the player's tag, dimmed,
    /// and the time it still waits.
    fn players(&self) -> Vec<Row> {
        let tags: Vec<Tag> = self.tags.iter().map(|&n| Tag::player(n)).collect();
        let chip = (!tags.is_empty()).then(|| Row {
            fades: Some(self.tags_stay),
            ..Row::of(
                "tags",
                Chip {
                    lead: Some(ChipLead::Pad(self.pad)),
                    tags,
                    ..Chip::of("")
                },
            )
        });
        let held = self.held.iter().map(|&(number, waits)| {
            let chip = Chip {
                lead: Some(ChipLead::Tag(Tag {
                    held: true,
                    ..Tag::player(number)
                })),
                ..Chip::of(&pf_client_core::players::held_line(waits))
            };
            Row::of(&format!("held {number}"), chip)
        });
        chip.into_iter().chain(held).collect()
    }

    /// The microphone, the speakers, and the access chip (preset and countdown). A host's mute
    /// stands; the player's own switches say so for a moment and go. A full-control permanent
    /// session has no access chip. Words, not a mute glyph Geist lacks.
    fn said(&self) -> Vec<Row> {
        let said = |key: &str, text: &str, dot: bool| {
            let chip = Chip {
                lead: dot.then_some(ChipLead::Dot),
                ..Chip::of(text)
            };
            Row::of(key, chip)
        };
        let label = punktfunk_core::audio::mic_mute_label;
        let mic = (self.mic_notice).map(|muted| said("mic", label(muted), muted));
        let mute = (!self.audio_mute.is_empty()).then(|| said("mute", &self.audio_mute, true));
        let access = self
            .access
            .as_deref()
            .map(|text| said("access", text, false));
        [mic, mute, access].into_iter().flatten().collect()
    }
}

/// A part that is not there is faded out where it stands, and comes and goes at `speed`.
fn faded(speed: Speed) -> Absent {
    Absent {
        speed,
        ..Absent::FADED
    }
}

/// How the players' tags go: they fade over the last of their time ([`fade::NOTICE_TAIL`]). While they
/// `stay`, what comes in their place takes them away at once.
fn goes(stay: bool) -> Absent {
    faded(Speed::Over(if stay { 0.0 } else { fade::NOTICE_TAIL }))
}

/// How the stats panel comes and goes, and how the pill at the foot goes once its host ends it.
const FADES: Speed = Speed::Eased(fade::FIELD);

/// The chrome over one part: the scrim and the loss card under all, the stats panel in its corner,
/// the pills in the two top corners, and one at the foot.
///
/// The players stand top left and what is said top right. A panel in a top corner has it to
/// itself until it has faded out: every pill goes to the other one, the players first, clear of the
/// panel.
#[component]
fn View(hud: Rc<Shown>) -> Element {
    let (mut left, mut right) = (hud.players(), hud.said());
    let top = hud.panel.as_ref().map(|panel| panel.corner);
    let top = top.filter(|corner| !corner.bottom());
    if let Some(corner) = top {
        left.append(&mut right);
        if !corner.right() {
            std::mem::swap(&mut left, &mut right);
        }
    }
    let corner = |x| Pin {
        x,
        y: Align::Start,
        air: base::OSD_MARGIN,
    };
    let columns = [(Align::Start, left), (Align::End, right)];
    let comes = Enter::From(faded(Speed::Eased(fade::APPEAR)));
    let at_once = Enter::From(faded(Speed::Over(0.0)));
    // The line that says how to leave does not stay: it fades over the last of its own time.
    let pill_goes = if hud.pill_stays {
        FADES
    } else {
        Speed::Over(fade::NOTICE_TAIL)
    };
    rsx! {
        if hud.resizing || hud.lost {
            // In a box of their own: what stands in a corner keeps clear of what is pinned beside it.
            column { grow: true,
                if hud.resizing {
                    paint {
                        pin: Pin { x: Align::Fill, y: Align::Fill, air: 0.0 },
                        painter: Painted::new(Scrim),
                    }
                }
                if hud.lost {
                    paint { grow: true, painter: Painted::new(Lost) }
                }
            }
        }
        if let Some(panel) = hud.panel.clone() {
            paint {
                id: STATS,
                enter: Enter::From(faded(FADES)),
                shown: hud.stats,
                pin: Pin {
                    x: if panel.corner.right() { Align::End } else { Align::Start },
                    y: if panel.corner.bottom() { Align::End } else { Align::Start },
                    air: base::OSD_MARGIN * panel.size,
                },
                width: panel.w,
                height: panel.h,
                painter: Painted::new(panel),
            }
        }
        for (x, pills) in columns.into_iter().filter(|(_, pills)| !pills.is_empty()) {
            column {
                key: "{x:?}",
                pin: corner(x),
                gap: base::PILL_GAP,
                clear: top.map(|_| base::PILL_GAP),
                for Row { key, chip, fades } in pills {
                    paint {
                        key: "{key}",
                        enter: fades.map(|_| comes),
                        exit: fades.map(goes),
                        shown: fades.unwrap_or(true),
                        painter: Painted::new(chip),
                    }
                }
            }
        }
        if let Some(text) = &hud.pill {
            paint {
                id: PILL,
                pin: Pin {
                    x: Align::Middle,
                    y: Align::End,
                    air: hud.pill_air * hud.pill_size,
                },
                enter: (!hud.pill_again).then_some(at_once),
                exit: faded(pill_goes),
                shown: hud.pill_stays,
                painter: Painted::new(Chip { size: hud.pill_size, ..Chip::of(text) }),
            }
        }
    }
}

/// A pill over the stream: what a [`Pill`] borrows, owned.
#[derive(PartialEq)]
struct Chip {
    label: String,
    lead: Option<ChipLead>,
    /// The players' tags after the label.
    tags: Vec<Tag>,
    /// Its size over the display scale.
    size: f32,
}

#[derive(PartialEq)]
enum ChipLead {
    Pad(GamepadPref),
    Tag(Tag),
    /// It is muted.
    Dot,
}

impl Chip {
    fn of(label: &str) -> Chip {
        Chip {
            label: label.to_owned(),
            lead: None,
            tags: Vec::new(),
            size: 1.0,
        }
    }

    fn pill(&self) -> Pill<'_> {
        let lead = match &self.lead {
            None => Lead::None,
            Some(ChipLead::Pad(pad)) => Lead::Mark(Mark::Pad(pad_icon(*pad))),
            Some(ChipLead::Tag(tag)) => Lead::Tag(*tag),
            Some(ChipLead::Dot) => Lead::Mark(Mark::Dot(ERROR)),
        };
        Pill::new(Size::Chip, Look::Video, &self.label)
            .lead(lead)
            .trail(Trail::Tags(&self.tags))
    }

    fn k(&self, k: f64) -> f64 {
        f64::from(k as f32 * self.size)
    }
}

impl Painter for Chip {
    fn measure(&self, fonts: &Fonts, k: f64, _: Option<f32>) -> (f32, f32) {
        let (pill, at) = (self.pill(), self.k(k));
        let (w, h) = (pill.measure(fonts, at), pill.height(at));
        ((w / k) as f32, (h / k) as f32)
    }

    fn paint(
        &self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        rect: Rect,
        k: f64,
        look: &render::Look,
    ) {
        let k = self.k(k);
        self.pill().capsule(canvas, ui, rect, k);
        self.pill().content(canvas, ui, fonts, look.room, k);
    }
}

/// The loss card's insets at its sides and at its top and foot, and between its mark, its title and its
/// line, design units.
const LOST_IN: [f64; 2] = [26.0, 22.0];
const LOST_GAPS: [f64; 2] = [14.0, 8.0];
/// How dark the picture is under it, and under [`Scrim`].
const DIM: Color4f = Color4f::new(0.0, 0.0, 0.0, 0.55);

/// A side's last controller left: the part dims under a card that says so, and how another
/// player comes.
#[derive(PartialEq)]
struct Lost;

impl Painter for Lost {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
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
        canvas.draw_rect(rect, &fill(DIM));
        let light = ui.on_dark();
        let ui = light.as_ref().unwrap_or(ui);
        let (title, line) = (
            pf_l10n::console::console_side_no_controller_title(),
            pf_l10n::console::console_side_no_controller_body(),
        );
        let (name, body) = (fonts.at(Type::NAME, k), fonts.at(Type::BODY, k));
        let body = body.pitch(pitch::BODY);
        let (full, quiet) = (ui.ink(Tone::FULL), ui.ink(Tone::SECOND));
        let ([side, end], [under_mark, under_title]) = (LOST_IN.map(|v| v * k), LOST_GAPS);
        let most = f64::from(rect.width() * WIDTH_SHARE) - 2.0 * side;
        let wide = f64::from(name.measure(title).max(body.measure(line)).ceil() + 1.0).min(most);
        let mark = size::SHEET_MARK * k;
        // Each piece's top under the card's.
        let title_at = end + mark + under_mark * k;
        let line_at = title_at + name.leading_height(title, full, wide) + under_title * k;
        let high = line_at + body.leading_height(line, quiet, wide) + end;
        let (cx, w) = (f64::from(rect.center_x()), wide + 2.0 * side);
        let top = f64::from(rect.center_y()) - high / 2.0;
        let card = Rect::from_xywh((cx - w / 2.0) as f32, top as f32, w as f32, high as f32);
        surface::neutral(canvas, ui, card, corner::CARD, k);
        let chip = Rect::from_xywh(
            (cx - mark / 2.0) as f32,
            (top + end) as f32,
            mark as f32,
            mark as f32,
        );
        let round = (corner::CONTROL * k) as f32;
        canvas.draw_round_rect(chip, round, round, &fill(ui.fg(wash::CHOSEN)));
        let (at, half) = (chip.center(), chip.width() / 2.0);
        draw_icon(
            canvas,
            Icon(lucide::GAMEPAD_2),
            at.x,
            at.y,
            half,
            k as f32,
            full,
        );
        name.centered(canvas, title, full, cx, top + title_at, wide);
        body.centered(canvas, line, quiet, cx, top + line_at, wide);
    }
}

/// The stream takes another size: a scrim over the stretched picture between the two, with a spinner
/// and what it waits for. The overlay can't read the video, so nothing blurs. Its ink is white,
/// whatever the console's palette.
#[derive(PartialEq)]
struct Scrim;

impl Painter for Scrim {
    fn measure(&self, _: &Fonts, _: f64, _: Option<f32>) -> (f32, f32) {
        (0.0, 0.0)
    }

    /// The spinner turns under Reduce Motion too: it is the only sign of life.
    fn reads_clock(&self, _: bool) -> bool {
        true
    }

    fn paint(
        &self,
        canvas: &Canvas,
        _: &Frame,
        fonts: &Fonts,
        rect: Rect,
        k: f64,
        look: &render::Look,
    ) {
        let scale = k as f32;
        canvas.draw_rect(rect, &fill(DIM));
        let (cx, cy) = (f64::from(rect.center_x()), f64::from(rect.center_y()));
        let r = (f64::from(rect.width().min(rect.height())) * 0.045).clamp(16.0, 44.0);
        spinner(canvas, &Frame::default(), cx, cy - r, r, look.age);
        let (_, metrics) = fonts.font(W::Medium, chrome_px(scale)).metrics();
        let label = pf_l10n::client::notice_resizing();
        let x = cx - f64::from(chrome_w(fonts, label, scale)) / 2.0;
        let y = cy + r * 0.9 - f64::from(metrics.ascent);
        let ink = Color4f::new(1.0, 1.0, 1.0, 0.9);
        fonts.draw(canvas, label, x, y, W::Medium, chrome_px(scale), ink);
    }
}

/// Chrome text size at `scale`, px. Chrome draws in Medium; a line is laid out on Geist's
/// metrics, and a fallback run sits on Geist's baseline.
fn chrome_px(scale: f32) -> f64 {
    f64::from(base::FONT_PX * scale)
}

/// [`Fonts::measure`] for chrome text at `scale`.
fn chrome_w(fonts: &Fonts, text: &str, scale: f32) -> f32 {
    fonts.measure(text, W::Medium, chrome_px(scale))
}

/// Shrink `scale` until `length_at_scale` (linear in scale) fits `budget`. DPI-up
/// is only an improvement while the result still fits: the capture hint is ~150
/// chars and already fills a 1280 px window at 100 %.
pub(super) fn fit_scale(scale: f32, length_at_scale: f32, budget: f32) -> f32 {
    if length_at_scale > budget && length_at_scale > 0.0 {
        (scale * budget / length_at_scale).max(0.1)
    } else {
        scale
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::stream::stats::tests::{minute, sum, words};
    use crate::theme::{test_fonts, TEST_FALLBACK};
    use punktfunk_core::hud::{Extra, Hdr, StatsSnapshot, StatsVerbosity};
    use skia_safe::{AlphaType, ColorType, ImageInfo};

    /// A wide window, and a narrow one where the panel and the hint fit by shrinking.
    const SIZES: [(u32, u32); 2] = [(1280, 720), (480, 270)];
    /// Display scale and stats size: the smallest offered, plain, and a 200 % panel.
    const SCALES: [(f32, f32); 3] = [(0.5, 0.75), (1.0, 1.0), (2.0, 1.5)];

    /// A desktop window with loss, every stage measured, and an extra line of accents,
    /// descenders and a fallback face's glyph.
    fn snapshot() -> StatsSnapshot {
        StatsSnapshot {
            window_ms: 1000,
            width: 3840,
            height: 2160,
            refresh_hz: 120,
            codec: "HEVC".into(),
            bit_depth: 10,
            hdr: Hdr::ToneMapped,
            decoder: "native-vulkan".into(),
            received: 120,
            bytes: 9_037_500,
            decoded: Some(120),
            presented: Some(119),
            e2e: sum(6400, 9100),
            e2e_decoded: sum(4000, 6000),
            host_net: sum(2100, 3000),
            host: sum(1200, 1800),
            net: sum(900, 1200),
            decode: sum(1800, 2500),
            display: sum(1100, 1500),
            pace: sum(300, 900),
            latch: sum(700, 1400),
            host_queue: sum(300, 400),
            host_encode: sum(500, 700),
            host_xfer: sum(100, 200),
            host_pace: sum(300, 400),
            moonlight: punktfunk_core::hud::MoonlightStats {
                host: sum(900, 1400),
                decode: sum(600, 900),
                queue: sum(1200, 1500),
                render: sum(300, 500),
            },
            on_glass: true,
            lost: 3,
            rtt_us: Some(2400),
            extras: vec![Extra::detail("Ǻccéntéd ŶÿĴ ǅ gjpqy \u{e58a}")],
            ..StatsSnapshot::default()
        }
    }

    /// What the overlay shows of [`snapshot`] and a minute before it.
    fn stats(tier: StatsVerbosity, advanced: bool) -> hud::Panel {
        hud::panel(&snapshot(), &minute(), tier, advanced).expect("the overlay is on")
    }

    /// Draws `hud` on an F16 canvas, as over a 10-bit swapchain. Fails on a pixel with any
    /// alpha outside every returned rect, and on a rect whose on-canvas part is more than
    /// 3 px wider than the ink in it.
    fn assert_covered(fonts: &Fonts, hud: &Hud, (w, h): (u32, u32), scale: f32, what: &str) {
        let (wi, hi) = (w as i32, h as i32);
        let f16 = ImageInfo::new((wi, hi), ColorType::RGBAF16, AlphaType::Premul, None);
        let mut surface = skia_safe::surfaces::raster(&f16, None, None).unwrap();
        surface.canvas().clear(Color4f::new(0.0, 0.0, 0.0, 0.0));
        let rects = draw_hud(
            surface.canvas(),
            &Frame::default(),
            fonts,
            hud,
            (w, h),
            scale,
        );
        let f32_info = ImageInfo::new((wi, hi), ColorType::RGBAF32, AlphaType::Premul, None);
        let row = w as usize * 16;
        let mut px = vec![0u8; row * h as usize];
        assert!(surface.read_pixels(&f32_info, &mut px, row, (0, 0)));
        let inside =
            |r: &IRect, x: i32, y: i32| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        let mut ink: Vec<Option<IRect>> = vec![None; rects.len()];
        for (i, texel) in px.chunks_exact(16).enumerate() {
            let alpha = f32::from_ne_bytes(texel[12..16].try_into().unwrap());
            if alpha <= 0.0 {
                continue;
            }
            let (x, y) = ((i % w as usize) as i32, (i / w as usize) as i32);
            let at = IRect::new(x, y, x + 1, y + 1);
            let mut hit = false;
            for (r, ink) in rects.iter().zip(&mut ink) {
                if inside(r, x, y) {
                    hit = true;
                    *ink = Some(ink.map_or(at, |b| IRect::join(&b, &at)));
                }
            }
            assert!(hit, "{what}: ink at ({x}, {y}) outside {rects:?}");
        }
        for (r, ink) in rects.iter().zip(ink) {
            // A pill wider than a narrow window runs off it; the presenter clamps the same. A
            // pill cut by the window's foot shows only its rounded top, so only the top counts, and
            // one under the foot shows nothing.
            let cut = r.bottom > hi;
            if r.top >= hi {
                continue;
            }
            let r = IRect::intersect(r, &IRect::from_wh(wi, hi)).expect("on the canvas");
            let ink = ink.unwrap_or_else(|| panic!("{what}: {r:?} holds no ink"));
            let slack = ink.with_outset((3, 3));
            assert!(
                (cut || r.left >= slack.left && r.right <= slack.right)
                    && r.top >= slack.top
                    && r.bottom <= slack.bottom,
                "{what}: {r:?} is wider than its ink {ink:?}"
            );
        }
    }

    /// Every stats tier in every corner, at every size and scale, in the pseudo-language.
    #[test]
    fn the_stats_panel_reports_every_pixel_it_draws() {
        let fonts = test_fonts(&[TEST_FALLBACK]);
        pf_l10n::with_language("en-XA", || {
            let tiers = [
                (StatsVerbosity::Compact, false),
                (StatsVerbosity::Normal, false),
                (StatsVerbosity::Detailed, true),
            ];
            for (tier, advanced) in tiers {
                let panel = stats(tier, advanced);
                for corner in HudCorner::ALL {
                    for size in SIZES {
                        for (scale, stats_scale) in SCALES {
                            let hud = Hud {
                                stats: Some(&panel),
                                stats_corner: corner,
                                stats_scale,
                                mic_notice: None,
                                audio_mute: "",
                                access: None,
                                pill: None,
                                held: &[],
                                tags: &[],
                                ..Hud::EMPTY
                            };
                            let what = format!("{tier:?} {corner:?} {size:?} ×{scale}");
                            assert_covered(&fonts, &hud, size, scale, &what);
                        }
                    }
                }
            }
        });
    }

    /// The pills alone, with a dot and without, with held places, and beside a panel that
    /// pushes them left or shares the bottom edge with the hint.
    #[test]
    fn the_pills_report_every_pixel_they_draw() {
        let fonts = test_fonts(&[TEST_FALLBACK]);
        pf_l10n::with_language("en-XA", || {
            use pf_l10n::client as c;
            let panel = stats(StatsVerbosity::Normal, false);
            let leave = c::notice_exit_keys("Ctrl+Alt+Shift+Q");
            let hint = format!("{} · {leave}", c::notice_capture_click());
            let corners = [
                None,
                Some(HudCorner::TopRight),
                Some(HudCorner::BottomRight),
            ];
            for (muted, corner) in [(true, corners[0]), (false, corners[1]), (true, corners[2])] {
                for size in SIZES {
                    for (scale, _) in SCALES {
                        let hud = Hud {
                            stats: corner.map(|_| &panel),
                            stats_corner: corner.unwrap_or(HudCorner::TopLeft),
                            stats_scale: 1.0,
                            mic_notice: Some(muted),
                            audio_mute: c::notice_audio_muted_host_and_device(),
                            access: Some(c::grant_ends_soon()),
                            pill: Some(&hint),
                            // Five rows at 200 % run past a 270 px window's foot.
                            held: if size == SIZES[0] {
                                &[(2, 272), (3, 9)]
                            } else {
                                &[]
                            },
                            tags: if size == SIZES[0] { &[1, 3] } else { &[] },
                            ..Hud::EMPTY
                        };
                        let what = format!("pills {muted} {corner:?} {size:?} ×{scale}");
                        assert_covered(&fonts, &hud, size, scale, &what);
                    }
                }
            }
        });
    }

    /// A HUD that shows what it last drew asks for no frame, so nothing is laid out or painted,
    /// and what it drew on stands. A change asks for one, and only one that can move or resize a
    /// node lays out: other figures in the panel don't.
    #[test]
    fn an_unchanged_hud_asks_for_nothing() {
        let (ui, fonts) = (Frame::default(), test_fonts(&[]));
        let normal = |lost: u32, says: &str| {
            let snap = StatsSnapshot {
                lost,
                extras: vec![words(says)],
                ..snapshot()
            };
            hud::panel(&snap, &minute(), StatsVerbosity::Normal, false).expect("a panel")
        };
        let (a, b) = (normal(3, "one line"), normal(0, "a line"));
        let c = normal(
            3,
            &"a sentence that needs another line of the foot ".repeat(3),
        );
        let first = Hud {
            stats: Some(&a),
            stats_corner: HudCorner::TopRight,
            stats_scale: 1.0,
            mic_notice: None,
            audio_mute: "Muted",
            access: Some("Guest"),
            pill: Some("Click to capture"),
            held: &[(2, 272)],
            tags: &[1],
            ..Hud::EMPTY
        };
        let (size, mut view) = ((1280, 720), HudView::new());
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 720)).unwrap();
        let mut frame = |hud: &Hud, scale: f32| {
            let asks = view.show(&ui, &fonts, hud, size, scale);
            if asks {
                view.draw(surface.canvas(), &ui, &fonts, 1.0 / 60.0);
            }
            let done = view.host.tree().last();
            (asks, done.edits, done.layouts, view.painted().to_vec())
        };
        let (asks, _, layouts, drew) = frame(&first, 1.0);
        assert_eq!((asks, layouts, drew.len()), (true, 1, 6));
        // The players' chip comes in by itself.
        while frame(&first, 1.0).0 {}
        // A change, and the layouts of its frame.
        type Step<'a> = (&'a str, &'a dyn Fn(&mut Hud<'a>), usize);
        let steps: [Step; 5] = [
            ("other figures", &|h| h.stats = Some(&b), 0),
            ("a taller foot", &|h| h.stats = Some(&c), 1),
            ("a pill comes", &|h| h.mic_notice = Some(true), 1),
            ("a corner", &|h| h.stats_corner = HudCorner::BottomLeft, 1),
            ("a held second", &|h| h.held = &[(2, 271)], 1),
        ];
        for (what, change, layouts) in steps {
            let mut hud = first;
            change(&mut hud);
            let (asks, edits, laid, drew) = frame(&hud, 1.0);
            println!("{what}: {edits} edits, {laid} layouts");
            assert!(asks, "{what}");
            assert_eq!(laid, layouts, "{what}");
            let again = frame(&hud, 1.0);
            assert!(!again.0, "{what}, again");
            assert_eq!(again.3, drew, "{what}, again");
            // Float noise in the scale is no change.
            assert!(!frame(&hud, 1.001).0, "{what}, nearly");
            assert!(frame(&first, 1.0).0, "{what}, back");
        }
        assert!(frame(&first, 1.25).0, "another display");
    }

    /// No pill lies over the stats panel: in every top corner, at every stats tier, size and
    /// scale, a corner whose column doesn't fit beside the panel starts it under the panel's
    /// foot, with one gap through the column.
    #[test]
    fn no_pill_lies_over_the_stats_panel() {
        let fonts = test_fonts(&[TEST_FALLBACK]);
        pf_l10n::with_language("en-XA", || {
            use pf_l10n::client as c;
            let tiers = [
                (StatsVerbosity::Compact, false),
                (StatsVerbosity::Normal, false),
                (StatsVerbosity::Detailed, true),
            ];
            let sizes = [SIZES[0], SIZES[1], (534, 450), (640, 400)];
            for (tier, advanced) in tiers {
                let panel = stats(tier, advanced);
                for corner in [HudCorner::TopLeft, HudCorner::TopRight] {
                    for size in sizes {
                        for (scale, stats_scale) in SCALES {
                            let hud = Hud {
                                stats: Some(&panel),
                                stats_corner: corner,
                                stats_scale,
                                mic_notice: Some(true),
                                audio_mute: c::notice_audio_muted_host_and_device(),
                                access: Some(c::grant_ends_soon()),
                                pill: None,
                                held: &[(2, 272)],
                                tags: &[1, 3],
                                ..Hud::EMPTY
                            };
                            let mut surface = skia_safe::surfaces::raster_n32_premul((
                                size.0 as i32,
                                size.1 as i32,
                            ))
                            .unwrap();
                            let rects = draw_hud(
                                surface.canvas(),
                                &Frame::default(),
                                &fonts,
                                &hud,
                                size,
                                scale,
                            );
                            // A reach is its shape plus up to 3 px.
                            let panel = rects[0].with_inset((3, 3));
                            let what = format!("{tier:?} {corner:?} {size:?} ×{scale}");
                            for pill in &rects[1..] {
                                assert!(
                                    !IRect::intersects(&panel, pill),
                                    "{what}: {pill:?} over {panel:?}"
                                );
                            }
                            // One gap through each corner's column, give or take a pixel. A
                            // top-left pill starts at the margin; a top-right one may overrun.
                            let at_margin = (base::OSD_MARGIN * scale).floor() as i32 - 2;
                            for left in [true, false] {
                                let col: Vec<&IRect> = (rects[1..].iter())
                                    .filter(|r| (r.left == at_margin) == left)
                                    .collect();
                                let gaps: Vec<i32> =
                                    col.windows(2).map(|w| w[1].top - w[0].bottom).collect();
                                let (lo, hi) = (gaps.iter().min(), gaps.iter().max());
                                assert!(
                                    lo.zip(hi).is_none_or(|(lo, hi)| hi - lo <= 1),
                                    "{what}: gaps {gaps:?} in {col:?}"
                                );
                            }
                        }
                    }
                }
            }
        });
    }

    /// The pills keep their corner and stay clear of a stats panel that fades out, and go to their own
    /// corners in the frame after it is gone. Nothing holds the panel from there on.
    #[test]
    fn the_pills_wait_for_the_panel_to_be_gone() {
        let (ui, fonts) = (Frame::default(), test_fonts(&[]));
        let panel = stats(StatsVerbosity::Normal, false);
        for corner in [HudCorner::TopLeft, HudCorner::TopRight] {
            let quiet = Hud {
                access: Some("Guest"),
                held: &[(2, 272)],
                ..Hud::EMPTY
            };
            let on = Hud {
                stats: Some(&panel),
                stats_corner: corner,
                ..quiet
            };
            let mut view = HudView::new();
            let mut surface = skia_safe::surfaces::raster_n32_premul((640, 400)).unwrap();
            let mut frames = |view: &mut HudView, hud: &Hud| -> Vec<Vec<IRect>> {
                let mut frame = || {
                    let asks = view.show(&ui, &fonts, hud, (640, 400), 1.0);
                    asks.then(|| view.draw(surface.canvas(), &ui, &fonts, 1.0 / 60.0))?;
                    Some(view.painted().to_vec())
                };
                (0..240).map_while(|_| frame()).collect()
            };
            let alone = frames(&mut view, &quiet).pop().expect("the pills");
            let beside = frames(&mut view, &on).pop().expect("the panel");
            assert_eq!((alone.len(), beside.len()), (2, 3));
            assert_ne!(alone, beside[1..]);

            let out = frames(&mut view, &quiet);
            let (after, fading) = out.split_last().expect("a fade");
            let (last, fading) = fading.split_last().expect("a fade");
            assert!(fading.len() > 20 && fading.iter().all(|on| *on == beside));
            assert_eq!((&last[..], after), (&beside[1..], &alone), "{corner:?}");
            assert!((view.host.shown().as_ref()).is_some_and(|s| s.hud.panel.is_none()));
        }
    }

    /// A held place stacks under the players' chip in the chip's corner, one row each, with the
    /// place's tag and its time left; the mute stays in its own corner. With the stats panel
    /// top right, the mute stacks under the held places. Nothing held draws nothing.
    #[test]
    fn a_held_place_stacks_under_the_chip() {
        let fonts = test_fonts(&[TEST_FALLBACK]);
        let panel = stats(StatsVerbosity::Compact, false);
        let draw = |held: &[(u8, u32)], stats: Option<&hud::Panel>| {
            let hud = Hud {
                stats,
                stats_corner: HudCorner::TopRight,
                stats_scale: 1.0,
                mic_notice: Some(true),
                audio_mute: "",
                access: None,
                pill: None,
                held,
                tags: &[1],
                ..Hud::EMPTY
            };
            let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 720)).unwrap();
            draw_hud(
                surface.canvas(),
                &Frame::default(),
                &fonts,
                &hud,
                (1280, 720),
                1.0,
            )
        };
        assert_eq!(draw(&[], None).len(), 2);
        // The chip, two held places, the mute.
        let rects = draw(&[(2, 272), (3, 9)], None);
        assert_eq!(rects.len(), 4);
        let (chip, held, mute) = (rects[0], &rects[1..3], rects[3]);
        let pitch = held[0].top - chip.top;
        assert!(pitch > 0 && held[1].top - held[0].top == pitch, "{rects:?}");
        assert!(
            held.iter().all(|r| r.left == chip.left),
            "in the chip's corner"
        );
        assert!(
            mute.top == chip.top && mute.left > held[0].right,
            "the mute keeps its corner: {rects:?}"
        );
        // The panel holds the top right: the mute comes after the held places, top left.
        let rects = draw(&[(2, 272)], Some(&panel));
        let (chip, held, mute) = (rects[1], rects[2], rects[3]);
        assert!(
            chip.left == held.left && held.left == mute.left,
            "{rects:?}"
        );
        assert!(chip.top < held.top && held.top < mute.top, "{rects:?}");
    }

    /// A side's sizes, px, and the chrome's scale there: a half, a stacked half, and a quarter of
    /// a 1080p window at the side floor.
    const SIDES: [(u32, u32, f32); 3] = [(710, 800, 1.0), (1066, 600, 1.0), (960, 540, 0.9)];

    /// Everything a side's stream draws, drawn without the part's clip, stays inside the part:
    /// the resize scrim, the loss card, the stats panel, every pill, the players' chip, and the
    /// ring opened at the part's centre with its sheet up.
    #[test]
    fn a_sides_chrome_stays_inside_its_part() {
        use crate::ring::Ring;
        use pf_client_core::menu_nav::MenuEvent;
        use pf_client_core::ring::{RingFacts, RingInput};
        let fonts = test_fonts(&[TEST_FALLBACK]);
        pf_l10n::with_language("en-XA", || {
            use pf_l10n::client as c;
            let panel = stats(StatsVerbosity::Normal, false);
            let hint = format!(
                "{} · {}",
                c::notice_capture_click(),
                c::notice_exit_keys("F12")
            );
            let facts = RingFacts {
                mode: (1920, 1080, 60),
                native_mode: (1920, 1080, 60),
                mic_available: true,
                ..RingFacts::default()
            };
            for (w, h, scale) in SIDES {
                // The ring settles off the canvas first: each of its frames draws over the last.
                let mut ring = Ring::new();
                ring.set_facts(&facts);
                let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
                ring.input(RingInput::Toggle { x: cx, y: cy });
                ring.menu(MenuEvent::Confirm);
                let mut scratch = skia_safe::surfaces::raster_n32_premul((8, 8)).unwrap();
                for _ in 0..90 {
                    let ui = Frame::default();
                    ring.render(scratch.canvas(), &ui, w, h, scale, &fonts, 1.0 / 60.0);
                }
                let m = 64;
                let (sw, sh) = (w as i32 + 2 * m, h as i32 + 2 * m);
                let info = ImageInfo::new((sw, sh), ColorType::RGBAF32, AlphaType::Premul, None);
                let mut surface = skia_safe::surfaces::raster(&info, None, None).unwrap();
                let canvas = surface.canvas();
                canvas.clear(Color4f::new(0.0, 0.0, 0.0, 0.0));
                canvas.translate((m as f32, m as f32));
                let hud = Hud {
                    stats: Some(&panel),
                    stats_corner: HudCorner::TopRight,
                    stats_scale: 1.0,
                    mic_notice: Some(true),
                    audio_mute: c::notice_audio_muted_host_and_device(),
                    access: Some(c::grant_ends_soon()),
                    pill: Some(&hint),
                    held: &[(2, 272)],
                    tags: &[1, 3, 4],
                    lost: true,
                    resizing: true,
                    ..Hud::EMPTY
                };
                draw_hud(canvas, &Frame::default(), &fonts, &hud, (w, h), scale);
                // The part's clip cuts the sheet's shadow, which the reduced interface goes without.
                let ui = Frame::new(Frame::default().ink, false, true, 0.0);
                ring.render(canvas, &ui, w, h, scale, &fonts, 1.0 / 60.0);
                let row = sw as usize * 16;
                let mut px = vec![0u8; row * sh as usize];
                assert!(surface.read_pixels(&info, &mut px, row, (0, 0)));
                let part = IRect::from_xywh(m, m, w as i32, h as i32);
                for (i, texel) in px.chunks_exact(16).enumerate() {
                    let alpha = f32::from_ne_bytes(texel[12..16].try_into().unwrap());
                    let (x, y) = ((i % sw as usize) as i32, (i / sw as usize) as i32);
                    let inside = x >= m && x < m + w as i32 && y >= m && y < m + h as i32;
                    assert!(
                        alpha < 0.1 || inside,
                        "{w}×{h} ×{scale}: ink at ({x}, {y}) outside the part {part:?}"
                    );
                }
            }
        });
    }

    /// Over a side that its last controller left the picture is dark, and the card says what happened
    /// and what to do in whole words, in every language and in the smallest part of a window.
    #[test]
    fn the_loss_card_says_all_of_it() {
        let fonts = test_fonts(&[TEST_FALLBACK]);
        let hud = Hud {
            lost: true,
            ..Hud::EMPTY
        };
        for lang in ["en", "de", "es", "fr", "it", "pt-BR"] {
            pf_l10n::with_language(lang, || {
                for (w, h, scale) in SIDES.into_iter().chain([(422, 195, 0.9)]) {
                    let size = (w as i32, h as i32);
                    let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
                    surface.canvas().clear(skia_safe::Color::WHITE);
                    crate::textprobe::begin();
                    draw_hud(
                        surface.canvas(),
                        &look("paper"),
                        &fonts,
                        &hud,
                        (w, h),
                        scale,
                    );
                    let runs = crate::textprobe::end();
                    let at = format!("{lang} at {w}×{h}");
                    assert!(
                        !runs.is_empty() && runs.iter().all(|r| !r.cut),
                        "{at}: {runs:?}"
                    );
                    let within = |r: &crate::textprobe::Run| r.y0 >= 0.0 && r.y1 <= h as f32;
                    assert!(runs.iter().all(within), "{at}: {runs:?}");
                    let corner = surface.peek_pixels().unwrap().get_color((2, 2));
                    assert!(
                        corner.r() < 128,
                        "{at}: the picture is not dark: {corner:?}"
                    );
                }
            });
        }
    }

    /// The resize spinner reads light over the scrim: it takes no palette, a pale one
    /// included.
    #[test]
    fn the_resize_spinner_reads_light() {
        let fonts = test_fonts(&[]);
        let (w, h) = (1280, 800);
        let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
        surface.canvas().clear(Color4f::new(0.0, 0.0, 0.0, 1.0));
        let hud = Hud {
            resizing: true,
            ..Hud::EMPTY
        };
        let (ui, size) = (look("paper"), (1280, 800));
        draw_hud(surface.canvas(), &ui, &fonts, &hud, size, 1.0);
        // The spinner's box: radius 36 at this size, centred one radius above the middle.
        let info = ImageInfo::new_n32_premul((w, h), None);
        let mut px = vec![0u8; (w * h * 4) as usize];
        assert!(surface.read_pixels(&info, &mut px, (w * 4) as usize, (0, 0)));
        let row = |y: i32| &px[((y * w + 604) * 4) as usize..((y * w + 676) * 4) as usize];
        let colour = |y| row(y).chunks_exact(4).flat_map(|p| p[..3].iter().copied());
        let ink = (328..400).flat_map(colour).max().unwrap_or(0);
        assert!(ink > 160, "the spinner's brightest channel is {ink}");
    }

    /// A stand-in for the picture: pale on the left, dark on the right, so chrome reads over
    /// both.
    fn video(canvas: &Canvas, (w, h): (u32, u32)) {
        let half = w as f32 / 2.0;
        let pale = Color4f::new(0.78, 0.8, 0.82, 1.0);
        let dark = Color4f::new(0.16, 0.18, 0.22, 1.0);
        canvas.draw_rect(Rect::from_xywh(0.0, 0.0, half, h as f32), &fill(pale));
        canvas.draw_rect(Rect::from_xywh(half, 0.0, half, h as f32), &fill(dark));
    }

    /// The console's frame in a palette: the chrome over the stream draws in the look the
    /// console last drew.
    fn look(id: &str) -> Frame {
        Frame::new(
            crate::theme::Ink::of(crate::palette::palette(id)),
            false,
            false,
            0.0,
        )
    }

    /// What the stream draws over the picture, one frame each, at the dump's size and scale:
    /// the HUD, the exit hint, the resize notice, the ring with its label (opened at the centre
    /// and at the foot) and its sheet, at half the scale too, as on a large display at 100 %.
    /// `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_stream`.
    #[test]
    #[ignore]
    fn dump_stream() {
        scenes(&crate::dump::Dump::from_env((1280, 800)));
    }

    /// Every frame of [`dump_stream`], drawn by `d`.
    pub(crate) fn scenes(d: &crate::dump::Dump) {
        use crate::ring::Ring;
        use crate::stream::{tests::play, StreamFacts, StreamUi};
        use pf_client_core::menu_nav::MenuEvent;
        use pf_client_core::ring::{RingFacts, RingInput};
        use pf_l10n::client as c;
        use std::time::Instant;
        let fonts = test_fonts(&[TEST_FALLBACK]);
        let size = (d.w as u32, d.h as u32);
        let (w, h) = (size.0 as f32, size.1 as f32);
        let scale = d.k() as f32;
        let mut surface = d.surface();

        let panel = stats(StatsVerbosity::Normal, false);
        let leave = c::notice_exit_keys("Ctrl+Alt+Shift+Q");
        let hint = format!("{} · {leave}", c::notice_capture_click());
        let hud = Hud {
            stats: Some(&panel),
            stats_corner: HudCorner::TopRight,
            stats_scale: 1.0,
            mic_notice: Some(true),
            audio_mute: c::notice_audio_muted_host_and_device(),
            access: Some(c::grant_ends_soon()),
            pill: Some(&hint),
            held: &[(2, 272)],
            tags: &[],
            ..Hud::EMPTY
        };
        video(surface.canvas(), size);
        draw_hud(
            surface.canvas(),
            &Frame::default(),
            &fonts,
            &hud,
            size,
            scale,
        );
        d.save(&mut surface, "stream-pills");
        // One held place alone: Player 2's tag and the 4:32 its number still waits.
        let held = Hud {
            stats: None,
            stats_corner: HudCorner::TopRight,
            stats_scale: 1.0,
            mic_notice: None,
            audio_mute: "",
            access: None,
            pill: None,
            held: &[(2, 272)],
            tags: &[],
            ..Hud::EMPTY
        };
        video(surface.canvas(), size);
        draw_hud(
            surface.canvas(),
            &Frame::default(),
            &fonts,
            &held,
            size,
            scale,
        );
        d.save(&mut surface, "pn-stream-held");
        let lost = Hud {
            lost: true,
            ..Hud::EMPTY
        };
        video(surface.canvas(), size);
        let ui = Frame::default();
        draw_hud(surface.canvas(), &ui, &fonts, &lost, size, scale);
        d.save(&mut surface, "stream-lost");
        let exit = |now| StreamFacts {
            exit: Some(&leave),
            ..StreamFacts::new(size, scale, now)
        };
        let resize = |now| StreamFacts {
            resizing: true,
            ..StreamFacts::new(size, scale, now)
        };
        type Facts<'a> = &'a dyn Fn(Instant) -> StreamFacts<'a>;
        let over: [(&str, Facts, f64); 3] = [
            ("stream-exit-hint", &exit, 1.0),
            ("stream-exit-hint-fading", &exit, 5.7),
            ("stream-resize", &resize, 0.4),
        ];
        for (name, facts, secs) in over {
            video(surface.canvas(), size);
            let (mut stream, now, ui) = (StreamUi::default(), Instant::now(), Frame::default());
            stream.begin(now);
            play(
                &mut stream,
                &facts(now),
                secs,
                surface.canvas(),
                &ui,
                &fonts,
            );
            d.save(&mut surface, name);
        }

        let facts = RingFacts {
            mode: (1920, 1080, 60),
            native_mode: (1920, 1080, 60),
            mic_available: true,
            ..RingFacts::default()
        };
        let rings = [
            ("ring-label", (0.5, 0.5), false, "violet", scale),
            ("ring-bottom", (0.5, 1.0), false, "violet", scale),
            ("ring-sheet-violet", (0.5, 0.4), true, "violet", scale),
            ("ring-sheet-paper", (0.5, 0.4), true, "paper", scale),
            (
                "ring-sheet-half-scale",
                (0.5, 0.4),
                true,
                "violet",
                scale / 2.0,
            ),
        ];
        for (name, (x, y), sheet, palette, s) in rings {
            let ui = look(palette);
            let mut ring = Ring::new();
            ring.set_facts(&facts);
            ring.input(RingInput::Toggle { x: x * w, y: y * h });
            if sheet {
                ring.menu(MenuEvent::Confirm); // the lit centre opens the sheet
            }
            for _ in 0..90 {
                video(surface.canvas(), size);
                ring.render(surface.canvas(), &ui, size.0, size.1, s, &fonts, 1.0 / 60.0);
            }
            d.save(&mut surface, name);
        }
    }
}
