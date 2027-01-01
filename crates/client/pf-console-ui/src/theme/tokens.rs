//! The look's names: a number two things must agree on has one here, and nothing else types it.
//! A number one primitive alone needs is a constant at the top of that primitive's file.
//!
//! - [`Type`]: a text style, a size and a weight named for what the text is.
//! - [`Tone`]: a rank of text ink, for [`Frame::ink`]; [`ACCENT`] and its strengths.
//! - [`PanelStroke::QUIET`] and [`PanelStroke::FLOAT`], [`FLOAT_REST`] and [`FLOAT_RAISED`]: the
//!   outlines and fills of what sits in the flow and what floats over it.
//! - [`wash`]: what fills a thing that stands on a surface, as shares of the ink.
//! - [`corner`], [`space`], [`size`] and [`fade`]: bare numbers, in design units and seconds.
//! - [`Width`]: which of the three widths a screen has.
//! - The glyph stroke, the hairline, the screen-edge inset and the two modal plates.
//!
//! The kit gallery (`gallery.rs`, test-only) draws each under its name.

use super::surface::PanelStroke;
use super::text::W;

#[cfg(doc)]
use super::{
    frame::Frame,
    text::{Fonts, Styled},
};

/// A text style: a size in design units and a weight. The weight says what kind of text it is:
/// Regular a sentence, Medium a value the device reports, SemiBold a control or a label, Bold a
/// name or a title. Text is drawn at one through [`Fonts::at`]. A size only one primitive uses
/// is a `Type` constant in that primitive.
#[derive(Clone, Copy, PartialEq)]
pub struct Type {
    pub size: f64,
    pub weight: W,
}

impl Type {
    /// The headline of a one-statement page, as the first start; a title's name without a logo.
    pub const DISPLAY: Type = Type::of(44.0, W::Bold);
    /// The figure that a page is about.
    pub const FIGURE: Type = Type::of(60.0, W::Bold);
    /// The digits of a PIN.
    pub const PIN: Type = Type::of(40.0, W::SemiBold);
    /// The one thing a takeover is about.
    pub const HERO: Type = Type::of(34.0, W::SemiBold);
    /// A screen's title.
    pub const TITLE: Type = Type::of(30.0, W::Bold);
    /// A title inside a screen.
    pub const SECTION: Type = Type::of(25.0, W::Bold);
    /// What stands in a text field.
    pub const FIELD: Type = Type::of(24.0, W::SemiBold);
    /// A name on a card; a sheet's title.
    pub const NAME: Type = Type::of(21.0, W::Bold);
    /// A root tab's label.
    pub const TAB: Type = Type::of(20.0, W::Bold);
    /// A letter on a key.
    pub const KEY: Type = Type::of(18.0, W::SemiBold);
    /// The sentence under a page's statement.
    pub const LEAD: Type = Type::of(17.0, W::Regular);
    /// A name on a tile.
    pub const TILE: Type = Type::of(17.0, W::Bold);
    /// A row's label.
    pub const ROW: Type = Type::of(16.0, W::SemiBold);
    /// A button, a pill, a key.
    pub const CONTROL: Type = Type::of(15.0, W::SemiBold);
    /// What a row is set to; a state the device reports.
    pub const VALUE: Type = Type::of(15.0, W::Medium);
    /// What the row in focus does, beside its list.
    pub const GUIDE: Type = Type::of(15.0, W::Regular);
    /// A sentence.
    pub const BODY: Type = Type::of(14.0, W::Regular);
    /// A line that carries state: a status, a band's heading, a hint.
    pub const STRONG: Type = Type::of(14.0, W::SemiBold);
    /// A short message on a float; a cover's title.
    pub const NOTE: Type = Type::of(13.0, W::Medium);
    /// The heading over a card, or over a group of rows.
    pub const HEAD: Type = Type::of(13.0, W::SemiBold);
    /// A line that explains.
    pub const CAPTION: Type = Type::of(13.0, W::Regular);
    /// A group's caption.
    pub const LEGEND: Type = Type::of(12.0, W::SemiBold);
    /// The smallest sentence: a cover's second line, a row's note.
    pub const FINE: Type = Type::of(12.0, W::Regular);
    /// A badge, a tag, a keycap's word.
    pub const BADGE: Type = Type::of(11.0, W::SemiBold);
    /// The initials in a face of [`size::FACE`].
    pub const INITIALS: Type = Type::of(14.0, W::Bold);
    /// The initials in a face of [`size::FACE_SHEET`].
    pub const INITIALS_SHEET: Type = Type::of(17.0, W::Bold);
    /// The initials in a face of [`size::FACE_PAGE`].
    pub const INITIALS_PAGE: Type = Type::of(50.0, W::Bold);
    /// The letter that shows while a grid jumps from letter to letter.
    pub const LETTER: Type = Type::of(76.0, W::Bold);
    /// The letters down the edge of a grid.
    pub const LETTERS: Type = Type::of(10.0, W::SemiBold);

    const fn of(size: f64, weight: W) -> Type {
        Type { size, weight }
    }
}

/// Half Geist's cap height, em: a baseline this far below a line's centre centres capitals on
/// it. [`Styled::mid`] applies it.
pub const HALF_CAP: f64 = 0.36;

/// A rank of text ink: the share of the foreground's opacity text of that rank keeps
/// ([`Frame::ink`]). A strength that is a fill or an outline is named with its surface.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Tone(pub(super) f32);

impl Tone {
    /// A name, a title, the focused thing.
    pub const FULL: Tone = Tone(1.0);
    /// First-rank text on a control or a float.
    pub const TEXT: Tone = Tone(0.92);
    /// Second rank: a status, a heading, an idle tab.
    pub const SECOND: Tone = Tone(0.70);
    /// Third rank: a caption, a placeholder.
    pub const THIRD: Tone = Tone(0.55);
    /// What cannot be used now.
    pub const OFF: Tone = Tone(0.30);
    /// The letters down the edge of a grid, all but the current one.
    pub const LETTERS: Tone = Tone(0.34);

    /// The share itself, for a picture that stands at this rank.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn share(self) -> f32 {
        self.0
    }
}

/// The accent as ink and as a mark: `ui.accent(ACCENT)`.
pub const ACCENT: f32 = 1.0;
/// The accent filling a chosen capsule.
pub const ACCENT_FILL: f32 = 0.85;
/// The accent washed behind a chosen thing.
pub const ACCENT_WASH: f32 = 0.15;

impl PanelStroke {
    /// The outline of a thing you press that sits in the flow: a button, a row, a host card.
    pub const QUIET: PanelStroke = PanelStroke::Plain(0.08);
    /// The outline of a thing that floats over the flow: a chip, the hint bar, a toast.
    pub const FLOAT: PanelStroke = PanelStroke::Plain(0.12);
}

/// The strength of the edge every card shares ([`PanelStroke::Edge`]). Over the stream's
/// picture a plate's edge is white at this strength, so the plate reads whole on black.
pub const EDGE: f32 = 0.22;

/// The wash under a float that stays put, the hint bar: `ui.shade(FLOAT_REST)`.
pub const FLOAT_REST: f32 = 0.30;
/// The wash under a float that arrives and leaves, a toast: `ui.shade(FLOAT_RAISED)`.
pub const FLOAT_RAISED: f32 = 0.60;

/// Corners, design units. A capsule is `h / 2` and is its own shape: a capsule inside a
/// rectangle follows no rule. A rounded rectangle inside a rounded rectangle takes
/// [`corner::nest`], and its inset is equal on every side.
pub mod corner {
    /// A key.
    pub const KEY: f64 = 9.0;
    /// The chip a tile's icon sits in.
    pub const ICON_CHIP: f64 = 11.0;
    /// A small thing a finger presses inside a card or a sheet: a key of the keyboard, a tab, a
    /// section. A tag over the stream.
    pub const CONTROL: f64 = 12.0;
    /// A tile.
    pub const TILE: f64 = 16.0;
    /// A cover.
    pub const COVER: f64 = 11.0;
    /// A cover on the shelf.
    pub const COVER_LARGE: f64 = 16.0;
    /// A row, a tile, a cover inside a card, a host's badge.
    pub const BLOCK: f64 = 14.0;
    /// A card, and a modal card: its rows of [`BLOCK`] sit `LIST_INSET` in,
    /// `nest(BLOCK, LIST_INSET)`.
    pub const CARD: f64 = 22.0;
    /// A sheet: `nest(SHEET_ROW, LIST_INSET)`.
    pub const SHEET: f64 = 28.0;
    /// A row in a sheet.
    pub const SHEET_ROW: f64 = 20.0;

    /// The corner of a rounded rectangle that holds one of corner `inner` at `pad` from each of
    /// its sides, so the two curves share a centre.
    pub const fn nest(inner: f64, pad: f64) -> f64 {
        inner + pad
    }
}

/// From one line of a paragraph to the next, as a share of its size ([`Styled::pitch`]).
pub mod pitch {
    /// A sentence or two that explain.
    pub const BODY: f64 = 1.45;
    /// A sentence that is a page's headline.
    pub const HEADLINE: f64 = 1.1;
}

/// Space two things must agree on, design units. The screen's margin is [`super::EDGE_INSET`].
/// A pill's padding is the pill's own.
pub mod space {
    /// A card's content from its edge, on every side.
    pub const CARD_INSET: f64 = 20.0;
    /// Cards in a row; sections down a screen.
    pub const CARD_GAP: f64 = 24.0;
    /// Rows in a list.
    pub const ROW_GAP: f64 = 10.0;
    /// Controls in a row.
    pub const CONTROL_GAP: f64 = 12.0;
    /// A mark and its text.
    pub const MARK_GAP: f64 = 8.0;
    /// A list card's rows from its edge.
    pub const LIST_INSET: f64 = 8.0;
    /// Tiles inside their sheet: `corner::nest(TILE, SHEET_INSET)` is the sheet's corner.
    pub const SHEET_INSET: f64 = 12.0;
    /// A row's sides to its words, and between its parts.
    pub const ROW_PAD: f64 = 14.0;
    /// Two rows inside one list card. Rows that are cards of their own take [`ROW_GAP`].
    pub const LIST_ROW_GAP: f64 = 2.0;
    /// Two tiles.
    pub const TILE_GAP: f64 = 8.0;
    /// Two covers on a shelf.
    pub const SHELF_GAP: f64 = 20.0;
    /// Two covers of a grid, side by side.
    pub const GRID_GAP: f64 = 18.0;
    /// Two covers of a grid on a narrow screen.
    pub const GRID_GAP_NARROW: f64 = 13.0;
    /// A cover and the words under it.
    pub const COVER_WORDS: f64 = 16.0;
    /// A name and the line under it.
    pub const LINE_GAP: f64 = 3.0;
    /// Two parts of a line of facts, each from the dot between them.
    pub const FACT_GAP: f64 = 9.0;
    /// A name set as a cover, from the cover's sides.
    pub const COVER_NAME: f64 = 14.0;
    /// A badge from the corner of its cover.
    pub const COVER_BADGE: f64 = 8.0;
    /// The focus plate from the sides of a chip in the bar, and of a person's circle.
    pub const CHIP_OUTSET: f64 = 5.0;
    /// The focus plate from the sides of the search field.
    pub const SEARCH_OUTSET: f64 = 4.0;
}

/// What fills a thing that stands on a surface, as a share of the foreground: `ui.fg(wash::TILE)`.
/// Chosen is a fill; focus is the plate and never one of these.
pub mod wash {
    /// A tile at rest.
    pub const TILE: f32 = 0.06;
    /// A key.
    pub const KEY: f32 = 0.07;
    /// The chosen row, the current section, the chip a tile's icon sits in.
    pub const CHOSEN: f32 = 0.09;
    /// A line between two groups in a sheet.
    pub const DIVIDER: f32 = 0.10;
    /// A tile whose choices are open beside it.
    pub const OPENED: f32 = 0.13;
    /// The current tab of a sheet.
    pub const TAB: f32 = 0.14;
    /// The chip of a tile that ends or removes something, a share of its red.
    pub const DANGER: f32 = 0.16;
    /// A switch that is off; Shift while it is armed.
    pub const SWITCH_OFF: f32 = 0.22;
}

/// Sizes two things must agree on, design units.
pub mod size {
    /// What a page leaves free over it for the bar, and under it for the legend on a screen that is
    /// not narrow.
    pub const BAR_BAND: f64 = 104.0;
    pub const LEGEND_BAND: f64 = 92.0;
    /// A button.
    pub const BUTTON_H: f64 = 38.0;
    /// A page's first action and the button beside it.
    pub const BUTTON_LARGE_H: f64 = 46.0;
    /// A pill that filters; the search field.
    pub const PILL_H: f64 = 34.0;
    /// The search field's width.
    pub const SEARCH_W: f64 = 250.0;
    /// A switch.
    pub const SWITCH_W: f64 = 38.0;
    pub const SWITCH_H: f64 = 22.0;
    /// A tab in a sheet.
    pub const TAB_H: f64 = 36.0;
    /// A section at the left of its page.
    pub const SECTION_H: f64 = 44.0;
    /// A menu's width.
    pub const MENU_W: f64 = 300.0;
    /// The width of a sheet that opens from a chip in the bar, and how far under the top of the screen
    /// it hangs: right under the chips.
    pub const SHEET_W: f64 = 460.0;
    pub const SHEET_HANG: f64 = 72.0;
    /// A row of a menu, or of a page about one thing.
    pub const ROW_LOW_H: f64 = 46.0;
    /// The mark at the start of a row in a sheet: a host's picture, a person's circle.
    pub const SHEET_MARK: f64 = 44.0;
    /// The label column of facts that stand as pairs.
    pub const PAIR_LABEL_W: f64 = 104.0;
    /// The widest a statement's lines run.
    pub const STATEMENT_W: f64 = 780.0;
    /// A key of the keyboard, and of the number pad.
    pub const KEY_H: f64 = 46.0;
    pub const PIN_KEY_H: f64 = 56.0;
    /// A text field, and the field of a PIN.
    pub const FIELD_H: f64 = 64.0;
    pub const PIN_FIELD_H: f64 = 84.0;
    /// A toast.
    pub const TOAST_H: f64 = 44.0;
    /// A tag over the stream.
    pub const TAG_H: f64 = 32.0;
    /// A spinner that stands with words.
    pub const SPINNER: f64 = 18.0;
    /// A tile's height.
    pub const TILE_H: f64 = 120.0;
    /// A tile lying flat.
    pub const TILE_FLAT_H: f64 = 72.0;
    /// The chip a tile's icon sits in.
    pub const ICON_CHIP: f64 = 36.0;
    /// A person's circle.
    pub const FACE: f64 = 34.0;
    /// A controller's column at its least.
    pub const COLUMN: f64 = 300.0;
    /// A controller's column at its widest.
    pub const COLUMN_MAX: f64 = 440.0;
    /// A row in a list card.
    pub const ROW_H: f64 = 50.0;
    /// A row in a sheet.
    pub const SHEET_ROW_H: f64 = 68.0;
    /// A chip in the bar.
    pub const CHIP_H: f64 = 34.0;
    /// A cover on the shelf whose covers open: 426 wide once it has.
    pub const SHELF_OPEN_H: f64 = 240.0;
    /// A cover on any other shelf: 150 wide.
    pub const SHELF_H: f64 = 225.0;
    /// A cover on the shelf under a title's picture: 136 wide.
    pub const SHELF_LOW_H: f64 = 204.0;
    /// The tile of a collection: 285 wide.
    pub const COLLECTION_H: f64 = 190.0;
    /// A cover of a grid is at least this wide.
    pub const GRID_COVER: f64 = 152.0;
    /// A cover of a grid on a narrow screen is at least this wide.
    pub const GRID_COVER_NARROW: f64 = 108.0;
    /// The room under a row of covers: for the words of one, with their air.
    pub const COVER_FOOT: f64 = 66.0;
    /// The room under a row of covers on a narrow screen.
    pub const COVER_FOOT_NARROW: f64 = 54.0;
    /// A badge on a cover.
    pub const BADGE_H: f64 = 20.0;
    /// The dot between two facts, across.
    pub const FACT_DOT: f64 = 3.0;
    /// The square of the letter that shows while a grid jumps.
    pub const LETTER: f64 = 132.0;
    /// A person's circle in a sheet.
    pub const FACE_SHEET: f64 = 44.0;
    /// A person's circle on the page that asks who plays.
    pub const FACE_PAGE: f64 = 124.0;
    /// A background in small: its height, its least width, and from one to the next.
    pub const SWATCH_H: f64 = 84.0;
    pub const SWATCH_W: f64 = 160.0;
    pub const SWATCH_GAP: f64 = 14.0;
    /// The fewest and the most of them side by side.
    pub const SWATCHES: [usize; 2] = [2, 6];
}

/// Fade times, seconds. The first three are time constants for `anim::approach`.
pub mod fade {
    /// A thing changes state.
    pub const STATE: f64 = 0.06;
    /// A thing arrives.
    pub const APPEAR: f64 = 0.08;
    /// The background follows.
    pub const FIELD: f64 = 0.12;
    /// How long a notice that comes and goes stays up, seconds: a toast, a side's player tags.
    pub const NOTICE_LIFE: f64 = 4.0;
    /// A notice fades out over the last this many seconds of its life.
    pub const NOTICE_TAIL: f64 = 0.6;
}

/// The scale `k`, device px per design unit, for a surface `height` px tall: the console is
/// laid out for 800 high. The one rule for `k`; a host that sizes the kit itself calls it.
pub fn scale_for(height: f64) -> f64 {
    (height / 800.0).clamp(0.75, 3.0)
}

/// The least height, design units, the console's screens are laid out for. A side shorter than
/// it (a Steam Deck's stacked or quartered side) is a short side, where chrome gives way.
pub const LAYOUT_LEAST_H: f64 = 600.0;

/// A screen at least this wide, design units, is wide.
pub const WIDE_FROM: f64 = 1000.0;
/// A screen under this width, design units, is narrow.
pub const NARROW_UNDER: f64 = 600.0;

/// Which of the three widths a screen has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Width {
    Wide,
    Medium,
    Narrow,
}

impl Width {
    /// The width of a screen `width` design units across.
    pub fn of(width: f64) -> Width {
        if width >= WIDE_FROM {
            Width::Wide
        } else if width < NARROW_UNDER {
            Width::Narrow
        } else {
            Width::Medium
        }
    }
}

/// Whether a screen `height` design units high is short: under [`LAYOUT_LEAST_H`].
pub fn is_short(height: f64) -> bool {
    height < LAYOUT_LEAST_H
}

/// `k` from a host's `base` with an interface size `ui` on top. The layout stays 600 to 844 units
/// tall, the heights the console is judged at; a `base` already outside them stays.
pub fn sized(base: f64, height: f64, ui: f64) -> f64 {
    let ui = if ui.is_finite() && ui > 0.0 { ui } else { 1.0 };
    (base * ui).clamp(base.min(height / 844.0), base.max(height / LAYOUT_LEAST_H))
}

/// The least `k` of a side shorter than its window. A quarter of a 1080p window, 540 px high,
/// draws at 0.9 and so lays out at 1066 × 600 dp, where the console's screens still fit.
pub const SIDE_FLOOR: f64 = 0.9;

/// Glyph stroke, dp: every Lucide mark and device silhouette, whatever its box, so a 44 dp
/// mark and a 20 dp chevron on one screen share a weight. `icons::draw_icon` and
/// `glyphs::pad_mark` apply it; nothing else picks a stroke for a glyph.
pub const GLYPH_STROKE: f64 = 1.5;
/// Hairline, dp: the edge of a badge, a keycap or a battery cell — a container, not a glyph.
/// Unscaled it reads thinner than every other edge on HiDPI.
pub const HAIRLINE: f64 = 1.2;

/// Content inset from the screen edge, design units: a ten-foot column, read from a sofa.
pub const EDGE_INSET: f64 = 40.0;
/// The screen's margin on a narrow screen, design units.
pub const EDGE_INSET_NARROW: f64 = 20.0;
/// Least air between the safe area and content, design units. A notch or a rounded
/// corner is not a margin.
pub(super) const EDGE_AIR: f64 = 20.0;

#[cfg(test)]
mod tests {
    use super::corner::{nest, BLOCK, CARD, SHEET, SHEET_ROW};
    use super::space::{LIST_INSET, SHEET_INSET};

    /// A modal card holds rows of the block corner 8 in; the card corner is what that nests to.
    #[test]
    fn a_modal_card_nests_its_rows() {
        assert_eq!(nest(BLOCK, LIST_INSET), CARD);
    }

    #[test]
    fn a_sheet_nests_its_rows() {
        assert_eq!(nest(SHEET_ROW, LIST_INSET), SHEET);
        assert_eq!(nest(super::corner::TILE, SHEET_INSET), SHEET);
    }

    #[test]
    fn the_widths_and_the_short_height_at_their_edges() {
        use super::{is_short, Width};
        assert_eq!(Width::of(599.0), Width::Narrow);
        assert_eq!(Width::of(600.0), Width::Medium);
        assert_eq!(Width::of(999.0), Width::Medium);
        assert_eq!(Width::of(1000.0), Width::Wide);
        assert!(is_short(599.0));
        assert!(!is_short(600.0));
    }

    /// The interface size grows and shrinks `k` until the layout leaves 600 to 844 units of
    /// height, and never moves a `base` that a host already set outside them.
    #[test]
    fn sized_keeps_the_layout_between_the_judged_heights() {
        use super::{scale_for, sized};
        let k = scale_for(2160.0);
        assert_eq!(sized(k, 2160.0, 1.0), k);
        assert_eq!(sized(k, 2160.0, 1.25), k * 1.25);
        assert_eq!(sized(k, 2160.0, 2.0), 2160.0 / 600.0);
        assert_eq!(sized(k, 2160.0, 0.75), 2160.0 / 844.0);
        assert_eq!(sized(k, 2160.0, f64::NAN), k);
        // An iPhone's console lays out 587 units tall: its own scale stands.
        assert_eq!(sized(2.25, 1320.0, 1.0), 2.25);
    }
}
