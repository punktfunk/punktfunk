//! Face-button glyphs, device marks, the bottom-leading hint-bar pill and the key text on a
//! shortcut's disc.
//!
//! Style is the last driver (`glyph_style` in `shell/render.rs`): PlayStation shapes, Nintendo
//! engravings, ABXY letters, desktop keycaps, or Android TV-remote marks. A
//! remote has no Y/X/shoulders; those hints resolve to `None` and take no layout.
//! Apple draws SF Symbols via `sfSymbolsName`; this crate draws the shapes. The style rides on
//! the frame (`Frame::glyphs`), and [`button_name`] is what a sentence calls a button in it.
//!
//! Pin pads with [`GlyphStyle::from_pref`]. Keyboard vs Remote is the shell
//! (platform). Tests in this file cover the Nintendo swap and the remote hide-set.

use crate::icons::{self, Icon};
use crate::platform::Platform;
use crate::theme::{
    fill, space, stroke, Fonts, Frame, Tone, Type, FLOAT_REST, GLYPH_STROKE, HAIRLINE, W,
};
use crate::widgets::{Look, Pill, Size};
use pf_client_core::ring::SLOT_DIAMETER as SLOT_D;
use pf_client_core::shortcuts::Press;
use punktfunk_core::config::GamepadPref;
use skia_safe::{Canvas, Color4f, PathBuilder, Point, RRect, Rect};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GlyphStyle {
    /// Xbox / Steam Deck / generic.
    Letters,
    /// DualSense / DualShock 4.
    Shapes,
    /// Switch: south is B, east is A. Without this the legend says "A Select"
    /// over the engraved B.
    Nintendo,
    /// Desktop keys: keycaps, not a remote.
    Keyboard,
    /// Android keys: TV remote. No Y/X/shoulders — those hints resolve to `None`.
    Remote,
}

impl GlyphStyle {
    /// Pad family from [`PadInfo::pref`](pf_client_core::menu_nav::PadInfo), every family
    /// named so a new one picks its letters. `None` is Keyboard. Keyboard vs Remote is the
    /// shell (platform).
    pub fn from_pref(pref: Option<GamepadPref>) -> GlyphStyle {
        let Some(pref) = pref else {
            return GlyphStyle::Keyboard;
        };
        match pref {
            GamepadPref::DualSense | GamepadPref::DualSenseEdge | GamepadPref::DualShock4 => {
                GlyphStyle::Shapes
            }
            GamepadPref::SwitchPro
            | GamepadPref::EightBitDoPro2
            | GamepadPref::EightBitDoPro3
            | GamepadPref::JoyConPair
            | GamepadPref::Switch2Pro
            | GamepadPref::Switch2GameCube => GlyphStyle::Nintendo,
            GamepadPref::Auto
            | GamepadPref::Xbox360
            | GamepadPref::XboxOne
            | GamepadPref::XboxElite
            | GamepadPref::SteamController
            | GamepadPref::SteamController2
            | GamepadPref::SteamController2Puck
            | GamepadPref::SteamDeck
            | GamepadPref::EightBitDoUltimate2
            | GamepadPref::HoripadSteam
            | GamepadPref::RazerKishiV2
            | GamepadPref::RazerKishiV3
            | GamepadPref::RazerKishiV3Pro
            | GamepadPref::RazerKishiUltra => GlyphStyle::Letters,
        }
    }

    /// The platform's key device: a remote, or a keyboard where one drives the shell.
    pub fn keys(platform: Platform) -> GlyphStyle {
        platform.facts().keys
    }
}

/// A pad's family silhouette. `None` is the platform's key device. `PadInfo.pref`
/// is already resolved; a stray `Auto` draws the Xbox 360 fallback.
pub fn device_icon(pref: Option<GamepadPref>, platform: Platform) -> Icon {
    let Some(pref) = pref else {
        return match GlyphStyle::keys(platform) {
            GlyphStyle::Remote => icons::REMOTE,
            _ => icons::KEYBOARD,
        };
    };
    pad_icon(pref)
}

/// A pad kind's family silhouette; `Auto` draws the Xbox 360 fallback.
pub fn pad_icon(pref: GamepadPref) -> Icon {
    match pref {
        GamepadPref::Auto | GamepadPref::Xbox360 => icons::PAD_XBOX_360,
        // No mark of their own: the nearest silhouette.
        GamepadPref::XboxOne
        | GamepadPref::EightBitDoUltimate2
        | GamepadPref::HoripadSteam
        | GamepadPref::RazerKishiV2
        | GamepadPref::RazerKishiV3
        | GamepadPref::RazerKishiV3Pro
        | GamepadPref::RazerKishiUltra => icons::PAD_XBOX_ONE,
        GamepadPref::XboxElite => icons::PAD_XBOX_ELITE,
        GamepadPref::DualShock4 => icons::PAD_DUALSHOCK_4,
        GamepadPref::DualSense => icons::PAD_DUALSENSE,
        GamepadPref::DualSenseEdge => icons::PAD_DUALSENSE_EDGE,
        GamepadPref::SwitchPro
        | GamepadPref::EightBitDoPro2
        | GamepadPref::EightBitDoPro3
        | GamepadPref::JoyConPair
        | GamepadPref::Switch2Pro
        | GamepadPref::Switch2GameCube => icons::PAD_SWITCH_PRO,
        GamepadPref::SteamController => icons::PAD_STEAM_CONTROLLER,
        GamepadPref::SteamController2 => icons::PAD_STEAM_CONTROLLER_2,
        GamepadPref::SteamController2Puck => icons::PAD_STEAM_PUCK,
        GamepadPref::SteamDeck => icons::PAD_STEAM_DECK,
    }
}

/// One device mark: left edge `x`, centred on `cy`, in a `w`-wide 24-unit box. The pen is
/// [`GLYPH_STROKE`] from 24 dp up; under that it thins with the box, or the 15 dp chip's
/// silhouette clogs round its buttons.
pub fn pad_mark(canvas: &Canvas, icon: Icon, x: f64, cy: f64, w: f64, k: f64, ink: Color4f) {
    let weight = GLYPH_STROKE * k * (w / (24.0 * k)).min(1.0);
    icons::draw_icon_weight(
        canvas,
        icon,
        (x + w / 2.0) as f32,
        cy as f32,
        w as f32,
        weight as f32,
        ink,
    );
}

/// Outline is always the full cell so the chip never reflows as bars drop.
///
/// Charging uses accent and outranks the low warning (4 % on the cable is
/// not 4 % off it). Under 20 % is a fixed red, not accent: on `jade`/`emerald`
/// the accent means "fine".
pub fn battery_pip(
    canvas: &Canvas,
    ui: &Frame,
    x: f64,
    cy: f64,
    w: f64,
    k: f64,
    b: pf_client_core::menu_nav::PadBattery,
) {
    let h = w * 0.5;
    let cell = Rect::from_xywh(x as f32, (cy - h / 2.0) as f32, (w * 0.86) as f32, h as f32);
    let ink = if b.charging {
        ui.accent(1.0)
    } else if b.percent < 20 {
        crate::theme::FAILURE_RED
    } else {
        ui.fg(0.7)
    };
    let outline = stroke(ink, (HAIRLINE * k) as f32);
    let r = (2.0 * k) as f32;
    canvas.draw_rrect(RRect::new_rect_xy(cell, r, r), &outline);
    // Terminal nub — without it the cell reads as a text field.
    canvas.draw_rrect(
        RRect::new_rect_xy(
            Rect::from_xywh(
                cell.right + (1.5 * k) as f32,
                (cy - h * 0.22) as f32,
                (1.8 * k) as f32,
                (h * 0.44) as f32,
            ),
            r,
            r,
        ),
        &fill(ink),
    );
    // Ceil so any remaining charge shows at least one bar; empty-looking-but-alive reads as broken.
    let filled = ((f32::from(b.percent) / 100.0) * 4.0)
        .ceil()
        .clamp(0.0, 4.0) as i32;
    let pad = (1.6 * k) as f32;
    let seg_w = (cell.width() - 2.0 * pad) / 4.0;
    for i in 0..filled {
        let sx = cell.left + pad + i as f32 * seg_w;
        canvas.draw_rect(
            Rect::from_xywh(
                sx + 0.4 * k as f32,
                cell.top + pad,
                seg_w - 0.8 * k as f32,
                cell.height() - 2.0 * pad,
            ),
            &fill(ink),
        );
    }
}

/// `Key` is a literal keycap in any style (Deck "Steam + X").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HintKey {
    Confirm,
    Back,
    Secondary,
    Tertiary,
    Shoulders,
    Adjust,
    /// Context menu when up is spare. The library grid spends up on rows, so
    /// Options hangs off [`HintKey::Tertiary`] there.
    Up,
    /// Settings on the home carousel. Shown instead of [`HintKey::Tertiary`]
    /// when no pad — a remote has no X.
    Down,
    /// A pad's Menu button (☰): the map of the screen's sides. A keyboard and a remote have
    /// none, so they show no glyph for it.
    Menu,
    Key(&'static str),
}

#[derive(Clone, PartialEq)]
pub struct Hint {
    pub key: HintKey,
    pub label: String,
}

impl Hint {
    pub fn new(key: HintKey, label: impl Into<String>) -> Hint {
        Hint {
            key,
            label: label.into(),
        }
    }
}

const BADGE_D: f64 = 22.0; // dp
/// The legend pill's inner pad, dp: a bar placed this far left of a column starts its
/// first glyph on it.
pub const HINT_PAD: f64 = 13.0;
/// Between one hint and the next, and between a hint's glyph and its label, dp.
const HINT_GAP: f64 = 18.0;
const GLYPH_GAP: f64 = 7.0;

pub struct HintBar {
    pub size: (f64, f64),
    /// Pointers have no face buttons, so this is the button bar.
    pub rects: Vec<(HintKey, Rect)>,
}

/// The width and height [`hint_row`] takes for `hints` in `style`, px, without drawing it.
/// A hint the style has no glyph for takes no room; with none left the row is empty.
pub fn hint_row_size(fonts: &Fonts, hints: &[Hint], style: GlyphStyle, k: f64) -> (f64, f64) {
    let label = fonts.at(Type::STRONG, k);
    let (mut shown, mut w) = (0, 0.0);
    for h in hints {
        if let Some(gw) = glyph_width(fonts, h.key, style, k) {
            w += gw + GLYPH_GAP * k + f64::from(label.measure(&h.label));
            shown += 1;
        }
    }
    if shown == 0 {
        return (0.0, 0.0);
    }
    (w + HINT_GAP * k * (shown - 1) as f64, BADGE_D * k)
}

/// The hints in rows no wider than `room` px: a row breaks before a hint that would run past
/// it, so no hint is cut and none is dropped.
fn hint_lines<'h>(
    fonts: &Fonts,
    hints: &'h [Hint],
    style: GlyphStyle,
    room: f64,
    k: f64,
) -> Vec<&'h [Hint]> {
    let mut rows = Vec::new();
    let mut start = 0;
    for end in 1..=hints.len() {
        let wide = hint_row_size(fonts, &hints[start..end], style, k).0 > room;
        if wide && end - start > 1 {
            rows.push(&hints[start..end - 1]);
            start = end - 1;
        }
    }
    if start < hints.len() {
        rows.push(&hints[start..]);
    }
    rows
}

/// A row's height in a bar of several, and the air between two rows, px.
fn line_pitch(k: f64) -> f64 {
    (BADGE_D + space::MARK_GAP) * k
}

/// The width and height [`hint_bar`] takes with its words in `room` px: its rows of
/// [`hint_row_size`] and the pill's pad round them.
pub fn hint_bar_size(
    fonts: &Fonts,
    hints: &[Hint],
    style: GlyphStyle,
    room: f64,
    k: f64,
) -> (f64, f64) {
    let rows = hint_lines(fonts, hints, style, room, k);
    let w = (rows.iter().map(|r| hint_row_size(fonts, r, style, k).0)).fold(0.0, f64::max);
    if w == 0.0 {
        return (0.0, 0.0);
    }
    let pad = HINT_PAD * k;
    let h = BADGE_D * k + (rows.len() - 1) as f64 * line_pitch(k);
    (w + 2.0 * pad, h + 2.0 * pad)
}

/// The middle of a bar whose bottom is at `bottom`, px: what stands in the bar's band centres
/// on it.
pub fn hint_bar_mid(bottom: f64, k: f64) -> f64 {
    bottom - (BADGE_D / 2.0 + HINT_PAD) * k
}

/// Draws the bar with its bottom-left at `(x, bottom)`, px, its words in `room` px, and returns
/// its size and each hint's box. Its body is a pill on the resting wash, with a [`hint_row`]
/// for each row the hints wrap onto.
#[allow(clippy::too_many_arguments)]
pub fn hint_bar(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    hints: &[Hint],
    style: GlyphStyle,
    x: f64,
    bottom: f64,
    room: f64,
    k: f64,
) -> HintBar {
    let (w, h) = hint_bar_size(fonts, hints, style, room, k);
    if w == 0.0 {
        return HintBar {
            size: (0.0, 0.0),
            rects: Vec::new(),
        };
    }
    let rect = Rect::from_xywh((x) as f32, (bottom - h) as f32, w as f32, h as f32);
    // The wash separates the bar from the aurora under it; the outline alone does not.
    let size = Size::Own(BADGE_D + 2.0 * HINT_PAD);
    let body = Pill::new(size, Look::Fill(ui.shade(FLOAT_REST)), "");
    body.capsule(canvas, ui, rect, k);
    let pad = HINT_PAD * k;
    let rows = hint_lines(fonts, hints, style, room, k);
    let n = rows.len();
    let rects = (rows.into_iter().enumerate())
        .flat_map(|(i, row)| {
            let foot = bottom - pad - (n - 1 - i) as f64 * line_pitch(k);
            hint_row(canvas, ui, fonts, row, style, x + pad, foot, k)
        })
        .collect();
    HintBar {
        size: (w, h),
        rects,
    }
}

/// Draws the hints bare, each a glyph and its word, with the row's bottom-left at `(x, bottom)`,
/// px. Returns each hint's box, as tall as a hint bar's.
#[allow(clippy::too_many_arguments)]
pub fn hint_row(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    hints: &[Hint],
    style: GlyphStyle,
    x: f64,
    bottom: f64,
    k: f64,
) -> Vec<(HintKey, Rect)> {
    let label = fonts.at(Type::STRONG, k);
    let cy = bottom - BADGE_D * k / 2.0;
    let mut rects = Vec::with_capacity(hints.len());
    for (hint, glyph, word, rect) in hint_places(fonts, hints, style, x, bottom, k) {
        draw_glyph(canvas, ui, fonts, hint.key, style, glyph, cy, k);
        label.mid(canvas, &hint.label, word, cy, ui.ink(Tone::TEXT));
        rects.push((hint.key, rect));
    }
    rects
}

/// The box of each hint of a [`hint_bar`], px from the bar's corner: empty for one that the style has
/// no glyph for.
pub(crate) fn hint_boxes(
    fonts: &Fonts,
    hints: &[Hint],
    style: GlyphStyle,
    room: f64,
    k: f64,
) -> Vec<Rect> {
    let pad = HINT_PAD * k;
    let rows = hint_lines(fonts, hints, style, room, k);
    let boxes = rows.into_iter().enumerate().flat_map(|(i, row)| {
        let foot = pad + BADGE_D * k + i as f64 * line_pitch(k);
        let mut places = hint_places(fonts, row, style, pad, foot, k).peekable();
        let of = move |hint: &Hint| {
            let here = places.next_if(|(on, ..)| std::ptr::eq(*on, hint));
            here.map_or_else(Rect::new_empty, |(_, _, _, at)| at)
        };
        row.iter().map(of).collect::<Vec<_>>()
    });
    boxes.collect()
}

/// Each hint of a [`hint_row`] that the style has a glyph for: where its glyph and its word start,
/// and its box, px. A box reaches half the gap to its neighbour, so none lies over another.
pub(crate) fn hint_places<'h>(
    fonts: &Fonts,
    hints: &'h [Hint],
    style: GlyphStyle,
    x: f64,
    bottom: f64,
    k: f64,
) -> impl Iterator<Item = (&'h Hint, f64, f64, Rect)> {
    let (gap_hint, gap_glyph) = (HINT_GAP * k, GLYPH_GAP * k);
    let cy = bottom - BADGE_D * k / 2.0;
    let reach = (BADGE_D / 2.0 + HINT_PAD) * k;
    let mut pen = x;
    hints.iter().filter_map(move |hint| {
        let gw = glyph_width(fonts, hint.key, style, k)?;
        let lw = f64::from(fonts.at(Type::STRONG, k).measure(&hint.label));
        let (glyph, word) = (pen, pen + gw + gap_glyph);
        pen = word + lw + gap_hint;
        let rect = Rect::from_xywh(
            (glyph - gap_glyph / 2.0) as f32,
            (cy - reach) as f32,
            (gw + gap_glyph + lw + gap_hint / 2.0) as f32,
            (2.0 * reach) as f32,
        );
        Some((hint, glyph, word, rect))
    })
}

/// `None` when the style has no glyph; the hint takes no space.
fn glyph_width(fonts: &Fonts, key: HintKey, style: GlyphStyle, k: f64) -> Option<f64> {
    Some(match resolved(key, style)? {
        Resolved::Badge(_) | Resolved::Adjust => BADGE_D * k,
        Resolved::Shoulders => 2.0 * shoulder_w(fonts, k) + 3.0 * k,
        Resolved::Up | Resolved::Down | Resolved::Ok | Resolved::BackArrow | Resolved::Menu => {
            BADGE_D * k
        }
        Resolved::Key(text) => keycap_w(fonts, text, k),
    })
}

fn shoulder_w(fonts: &Fonts, k: f64) -> f64 {
    fonts.measure("L1", W::SemiBold, 10.0 * k) as f64 + 10.0 * k
}

fn keycap_w(fonts: &Fonts, text: &str, k: f64) -> f64 {
    fonts.measure(text, W::SemiBold, 11.0 * k) as f64 + 14.0 * k
}

enum Resolved {
    Badge(Face),
    Shoulders,
    Adjust,
    /// Style-free: a direction, not a pad-labelled button.
    Up,
    /// Style-free, same reason as [`Resolved::Up`].
    Down,
    Ok,
    BackArrow,
    Menu,
    Key(&'static str),
}

#[derive(Clone, Copy)]
enum Face {
    A,
    B,
    X,
    Y,
}

/// `None` when the style has no glyph (a remote has no Y/X). Advertising a
/// missing button is worse than silence. Touch loses those two bar buttons
/// in Remote too; Remote only rules while keys drove last, and each action
/// still has an on-screen path.
fn resolved(key: HintKey, style: GlyphStyle) -> Option<Resolved> {
    if style == GlyphStyle::Keyboard {
        return Some(match key {
            HintKey::Confirm => Resolved::Key("Enter"),
            HintKey::Back => Resolved::Key("Esc"),
            HintKey::Secondary => Resolved::Key("Y"),
            HintKey::Tertiary => Resolved::Key("X"),
            // Tab, not PgUp/PgDn: naming both makes the legend wider than the hint is worth.
            HintKey::Shoulders => Resolved::Key("Tab"),
            HintKey::Adjust => Resolved::Adjust,
            HintKey::Up => Resolved::Up,
            HintKey::Down => Resolved::Down,
            // No key is ☰: the badge is there for the mouse to click.
            HintKey::Menu => Resolved::Menu,
            HintKey::Key(t) => Resolved::Key(t),
        });
    }
    if style == GlyphStyle::Remote {
        return match key {
            HintKey::Confirm => Some(Resolved::Ok),
            HintKey::Back => Some(Resolved::BackArrow),
            HintKey::Secondary | HintKey::Tertiary => None,
            // No shoulders: Up from the top row is the remote's section switcher.
            HintKey::Shoulders => Some(Resolved::Up),
            HintKey::Adjust => Some(Resolved::Adjust),
            HintKey::Up => Some(Resolved::Up),
            HintKey::Down => Some(Resolved::Down),
            HintKey::Menu => None,
            HintKey::Key(t) => Some(Resolved::Key(t)),
        };
    }
    Some(match key {
        HintKey::Confirm => Resolved::Badge(Face::A),
        HintKey::Back => Resolved::Badge(Face::B),
        HintKey::Tertiary => Resolved::Badge(Face::X),
        HintKey::Secondary => Resolved::Badge(Face::Y),
        HintKey::Shoulders => Resolved::Shoulders,
        HintKey::Adjust => Resolved::Adjust,
        HintKey::Down => Resolved::Down,
        HintKey::Up => Resolved::Up,
        HintKey::Menu => Resolved::Menu,
        HintKey::Key(t) => Resolved::Key(t),
    })
}

/// Nintendo swaps both pairs (south is B, east is A).
fn face_letter(face: Face, style: GlyphStyle) -> &'static str {
    match (style, face) {
        (GlyphStyle::Nintendo, Face::A) => "B",
        (GlyphStyle::Nintendo, Face::B) => "A",
        (GlyphStyle::Nintendo, Face::X) => "Y",
        (GlyphStyle::Nintendo, Face::Y) => "X",
        (_, Face::A) => "A",
        (_, Face::B) => "B",
        (_, Face::X) => "X",
        (_, Face::Y) => "Y",
    }
}

/// What a sentence calls `key` in `style`: the letter or shape on a pad, the keycap or the
/// remote key the hint bar draws. A remote has no X or Y, so those keep the pad's letter.
/// A direction or the shoulder pair is no one button and names none. A shape's name is a
/// word, so it is a message.
pub fn button_name(key: HintKey, style: GlyphStyle) -> &'static str {
    match resolved(key, style).or_else(|| resolved(key, GlyphStyle::Letters)) {
        Some(Resolved::Badge(face)) if style == GlyphStyle::Shapes => match face {
            Face::A => pf_l10n::client::pad_button_cross(),
            Face::B => pf_l10n::client::pad_button_circle(),
            Face::X => pf_l10n::client::pad_button_square(),
            Face::Y => pf_l10n::client::pad_button_triangle(),
        },
        Some(Resolved::Badge(face)) => face_letter(face, style),
        Some(Resolved::Ok) => "OK",
        Some(Resolved::BackArrow) => "Back",
        Some(Resolved::Key(text)) => text,
        Some(
            Resolved::Shoulders | Resolved::Adjust | Resolved::Up | Resolved::Down | Resolved::Menu,
        )
        | None => "",
    }
}

/// A badge holding a mark, left edge at `x`, centred on `cy`: the remote's Back, the pad's Menu.
fn badge_icon(canvas: &Canvas, ui: &Frame, icon: crate::icons::Icon, x: f64, cy: f64, k: f64) {
    let r = BADGE_D * k / 2.0;
    let center = Point::new((x + r) as f32, cy as f32);
    canvas.draw_circle(center, r as f32, &fill(ui.fg(0.10)));
    canvas.draw_circle(
        center,
        r as f32,
        &stroke(ui.fg(0.32), (HAIRLINE * k) as f32),
    );
    // 12.5 dp sits inside the 22 dp badge.
    let (mark, ink) = ((12.5 * k) as f32, ui.fg(0.92));
    crate::icons::draw_icon(canvas, icon, center.x, center.y, mark, k as f32, ink);
}

/// One glyph, left edge at `x`, vertically centered on `cy`.
#[allow(clippy::too_many_arguments)]
fn draw_glyph(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    key: HintKey,
    style: GlyphStyle,
    x: f64,
    cy: f64,
    k: f64,
) {
    let Some(resolved) = resolved(key, style) else {
        return;
    };
    match resolved {
        Resolved::Badge(face) => {
            let r = BADGE_D * k / 2.0;
            let center = Point::new((x + r) as f32, cy as f32);
            canvas.draw_circle(center, r as f32, &fill(ui.fg(0.10)));
            canvas.draw_circle(
                center,
                r as f32,
                &stroke(ui.fg(0.32), (HAIRLINE * k) as f32),
            );
            if style == GlyphStyle::Shapes {
                let (r, w) = ((5.2 * k) as f32, (1.8 * k) as f32);
                draw_ps_shape(canvas, face, center, r, w, ui.fg(0.92));
            } else {
                let letter = face_letter(face, style);
                let size = 12.0 * k;
                let w = fonts.measure(letter, W::SemiBold, size) as f64;
                fonts.draw(
                    canvas,
                    letter,
                    x + r - w / 2.0,
                    cy + size * 0.36,
                    W::SemiBold,
                    size,
                    ui.fg(0.92),
                );
            }
        }
        Resolved::Ok => {
            let r = BADGE_D * k / 2.0;
            let center = Point::new((x + r) as f32, cy as f32);
            canvas.draw_circle(center, r as f32, &fill(ui.fg(0.10)));
            canvas.draw_circle(
                center,
                r as f32,
                &stroke(ui.fg(0.32), (HAIRLINE * k) as f32),
            );
            let size = 9.5 * k;
            let w = fonts.measure("OK", W::SemiBold, size) as f64;
            fonts.draw(
                canvas,
                "OK",
                x + r - w / 2.0,
                cy + size * 0.36,
                W::SemiBold,
                size,
                ui.fg(0.92),
            );
        }
        Resolved::BackArrow => badge_icon(canvas, ui, crate::icons::CORNER_DOWN_LEFT, x, cy, k),
        Resolved::Menu => badge_icon(canvas, ui, crate::icons::MENU, x, cy, k),
        Resolved::Shoulders => {
            let mut pen = x;
            for label in ["L1", "R1"] {
                let w = shoulder_w(fonts, k);
                let h = 15.0 * k;
                let rect = Rect::from_xywh(pen as f32, (cy - h / 2.0) as f32, w as f32, h as f32);
                canvas.draw_rrect(
                    RRect::new_rect_xy(rect, (4.0 * k) as f32, (4.0 * k) as f32),
                    &fill(ui.fg(0.10)),
                );
                // Same hairline as the keycaps so every container shares one edge.
                canvas.draw_rrect(
                    RRect::new_rect_xy(rect, (4.0 * k) as f32, (4.0 * k) as f32),
                    &stroke(ui.fg(0.28), (HAIRLINE * k) as f32),
                );
                let size = 10.0 * k;
                let tw = fonts.measure(label, W::SemiBold, size) as f64;
                fonts.draw(
                    canvas,
                    label,
                    pen + (w - tw) / 2.0,
                    cy + size * 0.36,
                    W::SemiBold,
                    size,
                    ui.fg(0.92),
                );
                pen += w + 3.0 * k;
            }
        }
        g @ (Resolved::Up | Resolved::Down) => {
            // Direction, not a button: chevron, no badge.
            let r = BADGE_D * k / 2.0;
            let icon = if matches!(g, Resolved::Down) {
                crate::icons::CHEVRON_DOWN
            } else {
                crate::icons::CHEVRON_UP
            };
            crate::icons::draw_icon(
                canvas,
                icon,
                (x + r) as f32,
                cy as f32,
                (BADGE_D * k) as f32,
                k as f32,
                ui.fg(0.92),
            );
        }
        Resolved::Adjust => {
            let r = BADGE_D * k / 2.0;
            let (cx, cyf) = ((x + r) as f32, cy as f32);
            let b = (20.0 * k) as f32;
            crate::icons::draw_icon(
                canvas,
                crate::icons::CHEVRON_LEFT,
                cx - (4.6 * k) as f32,
                cyf,
                b,
                k as f32,
                ui.fg(0.92),
            );
            crate::icons::draw_icon(
                canvas,
                crate::icons::CHEVRON_RIGHT,
                cx + (4.6 * k) as f32,
                cyf,
                b,
                k as f32,
                ui.fg(0.92),
            );
        }
        Resolved::Key(text) => {
            let w = keycap_w(fonts, text, k);
            let h = 18.0 * k;
            let rect = Rect::from_xywh(x as f32, (cy - h / 2.0) as f32, w as f32, h as f32);
            canvas.draw_rrect(
                RRect::new_rect_xy(rect, (5.0 * k) as f32, (5.0 * k) as f32),
                &fill(ui.fg(0.10)),
            );
            canvas.draw_rrect(
                RRect::new_rect_xy(rect, (5.0 * k) as f32, (5.0 * k) as f32),
                &stroke(ui.fg(0.28), (HAIRLINE * k) as f32),
            );
            let size = 11.0 * k;
            let tw = fonts.measure(text, W::SemiBold, size) as f64;
            fonts.draw(
                canvas,
                text,
                x + (w - tw) / 2.0,
                cy + size * 0.36,
                W::SemiBold,
                size,
                ui.fg(0.92),
            );
        }
    }
}

/// DualSense layout: Confirm=✕, Back=○, X-position=□, Y-position=△.
fn draw_ps_shape(canvas: &Canvas, face: Face, center: Point, r: f32, width: f32, ink: Color4f) {
    let mut p = stroke(ink, width);
    p.set_stroke_cap(skia_safe::PaintCap::Round);
    p.set_stroke_join(skia_safe::PaintJoin::Round);
    let (cx, cy) = (center.x, center.y);
    match face {
        Face::A => {
            canvas.draw_line((cx - r, cy - r), (cx + r, cy + r), &p);
            canvas.draw_line((cx - r, cy + r), (cx + r, cy - r), &p);
        }
        Face::B => {
            canvas.draw_circle(center, r * 1.1, &p);
        }
        Face::X => {
            canvas.draw_rect(Rect::from_xywh(cx - r, cy - r, 2.0 * r, 2.0 * r), &p);
        }
        Face::Y => {
            let mut tri = PathBuilder::new();
            tri.move_to((cx, cy - r * 1.2));
            tri.line_to((cx + r * 1.15, cy + r * 0.85));
            tri.line_to((cx - r * 1.15, cy + r * 0.85));
            tri.close();
            canvas.draw_path(&tri.detach(), &p);
        }
    }
}

/// A reference page's badges are this much bigger than the hint bar's: read, not glanced at.
const CHORD_K: f64 = 1.25;
/// Air either side of a word between badges, dp, and the word's size.
const WORD_GAP: f64 = 6.0;
const WORD_SIZE: f64 = 13.0;

/// One part of a [`Press`] as the reference page draws it.
#[derive(Debug, PartialEq)]
enum Piece {
    Glyph(HintKey),
    /// A TV remote's colour key.
    Colour(Color4f),
    /// `+`, or a word of the message around the badges ("Hold", "or").
    Word(String),
}

/// Stand-ins the hold and either messages are filled with, so the badges go where each
/// language puts its placeholders. Control characters: no message contains one.
const FIRST: char = '\u{1}';
const SECOND: char = '\u{2}';

/// "Select + A", "Ctrl+Alt+Shift+Q", "Hold Back", "F11 or Alt+Enter", a gesture's keycap.
fn pieces(press: Press, style: GlyphStyle) -> Vec<Piece> {
    let mut out = Vec::new();
    let (text, first, second) = match press {
        Press::Keys(keys) => {
            push_keys(&mut out, keys, style);
            return out;
        }
        Press::Gesture(gesture) => {
            out.push(Piece::Glyph(HintKey::Key(gesture.label())));
            return out;
        }
        Press::Hold(keys) => (pf_l10n::client::controls_hold(FIRST), keys, ""),
        Press::Either(a, b) => (pf_l10n::client::controls_either(FIRST, SECOND), a, b),
    };
    let mut word = String::new();
    for ch in text.chars() {
        let keys = match ch {
            FIRST => first,
            SECOND => second,
            _ => {
                word.push(ch);
                continue;
            }
        };
        push_word(&mut out, &mut word);
        push_keys(&mut out, keys, style);
    }
    push_word(&mut out, &mut word);
    out
}

/// The message text gathered so far, as one word between badges.
fn push_word(out: &mut Vec<Piece>, word: &mut String) {
    let w = word.trim();
    if !w.is_empty() {
        out.push(Piece::Word(w.to_string()));
    }
    word.clear();
}

/// Keys joined by `+`. A letter is a face button only in a pad style; the keyboard's own
/// letters stay keycaps. Back and OK are the remote's badges in [`GlyphStyle::Remote`],
/// keycaps elsewhere.
fn push_keys(out: &mut Vec<Piece>, keys: &'static str, style: GlyphStyle) {
    let pad = !matches!(style, GlyphStyle::Keyboard | GlyphStyle::Remote);
    let remote = style == GlyphStyle::Remote;
    for (j, key) in keys.split('+').map(str::trim).enumerate() {
        if j > 0 {
            out.push(Piece::Word("+".into()));
        }
        out.push(match key {
            "A" if pad => Piece::Glyph(HintKey::Confirm),
            "B" if pad => Piece::Glyph(HintKey::Back),
            "X" if pad => Piece::Glyph(HintKey::Tertiary),
            "Y" if pad => Piece::Glyph(HintKey::Secondary),
            "Back" if remote => Piece::Glyph(HintKey::Back),
            "OK" if remote => Piece::Glyph(HintKey::Confirm),
            "Red" => Piece::Colour(Color4f::new(0.90, 0.27, 0.22, 1.0)),
            "Green" => Piece::Colour(Color4f::new(0.24, 0.72, 0.33, 1.0)),
            "Yellow" => Piece::Colour(Color4f::new(0.95, 0.78, 0.20, 1.0)),
            "Blue" => Piece::Colour(Color4f::new(0.25, 0.50, 0.95, 1.0)),
            _ => Piece::Glyph(HintKey::Key(key)),
        });
    }
}

fn piece_width(fonts: &Fonts, piece: &Piece, style: GlyphStyle, k: f64) -> f64 {
    match piece {
        Piece::Glyph(key) => glyph_width(fonts, *key, style, k).unwrap_or(0.0),
        Piece::Colour(_) => BADGE_D * k,
        Piece::Word(w) => {
            f64::from(fonts.measure(w, W::Regular, WORD_SIZE * k)) + 2.0 * WORD_GAP * k
        }
    }
}

/// A chord's badges run this tall, px.
pub fn chord_height(k: f64) -> f64 {
    BADGE_D * k * CHORD_K
}

/// The width [`draw_chord`] takes, px.
pub fn chord_width(fonts: &Fonts, press: Press, style: GlyphStyle, k: f64) -> f64 {
    let k = k * CHORD_K;
    pieces(press, style)
        .iter()
        .map(|p| piece_width(fonts, p, style, k))
        .sum()
}

/// A chord's badges in a row, left edge at `x`, centred on `cy`.
#[allow(clippy::too_many_arguments)]
pub fn draw_chord(
    canvas: &Canvas,
    ui: &Frame,
    fonts: &Fonts,
    press: Press,
    style: GlyphStyle,
    x: f64,
    cy: f64,
    k: f64,
) {
    let k = k * CHORD_K;
    let mut pen = x;
    for piece in pieces(press, style) {
        let w = piece_width(fonts, &piece, style, k);
        match piece {
            Piece::Glyph(key) => draw_glyph(canvas, ui, fonts, key, style, pen, cy, k),
            Piece::Colour(colour) => {
                let r = BADGE_D * k / 2.0;
                let center = Point::new((pen + r) as f32, cy as f32);
                canvas.draw_circle(center, r as f32, &fill(colour));
                canvas.draw_circle(
                    center,
                    r as f32,
                    &stroke(ui.fg(0.25), (HAIRLINE * k) as f32),
                );
            }
            Piece::Word(word) => {
                let size = WORD_SIZE * k;
                fonts.draw(
                    canvas,
                    &word,
                    pen + WORD_GAP * k,
                    cy + size * 0.36,
                    W::Regular,
                    size,
                    ui.fg(0.55),
                );
            }
        }
        pen += w;
    }
}

/// Chord on a disc: modifiers small on top, key large under them. `size` is the
/// disc's base text size.
#[allow(clippy::too_many_arguments)]
pub(crate) fn keycap_text(
    canvas: &Canvas,
    fonts: &Fonts,
    x: f32,
    y: f32,
    r: f32,
    size: f64,
    chip: &str,
    color: Color4f,
) {
    let Some((mods, key)) = chip.rsplit_once('+') else {
        let tw = fonts.measure(chip, W::SemiBold, size * 1.25);
        fonts.draw(
            canvas,
            chip,
            f64::from(x - tw / 2.0),
            f64::from(y + size as f32 * 0.45),
            W::SemiBold,
            size * 1.25,
            color,
        );
        return;
    };
    let mods = mods.replace('+', " ");
    let small = size * 0.62;
    let big = size * 1.25;
    let mw = fonts.measure(&mods, W::Medium, small);
    fonts.draw(
        canvas,
        &mods,
        f64::from(x - mw / 2.0),
        f64::from(y - r * 0.22),
        W::Medium,
        small,
        color,
    );
    let kw = fonts.measure(key, W::SemiBold, big);
    fonts.draw(
        canvas,
        key,
        f64::from(x - kw / 2.0),
        f64::from(y + r * 0.42),
        W::SemiBold,
        big,
        color,
    );
}

/// Editor preview of a shortcut disc. Empty `chip` draws an empty disc.
pub(crate) fn draw_keycap_disc(
    canvas: &Canvas,
    fonts: &Fonts,
    x: f32,
    y: f32,
    r: f32,
    scale: f32,
    chip: &str,
) {
    canvas.draw_circle(
        Point::new(x, y),
        r,
        &fill(Color4f::new(0.0, 0.0, 0.0, 0.55)),
    );
    canvas.draw_circle(
        Point::new(x, y),
        r,
        &stroke(Color4f::new(1.0, 1.0, 1.0, 0.18), scale),
    );
    if chip.is_empty() {
        return;
    }
    let size = f64::from(12.0 * scale * (r / (SLOT_D * scale / 2.0)).clamp(0.6, 1.6));
    keycap_text(
        canvas,
        fonts,
        x,
        y,
        r,
        size,
        chip,
        Color4f::new(1.0, 1.0, 1.0, 0.95),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Five German hints in the least quartered side (593 dp wide at 0.9): the bar wraps onto a
    /// second row, no word runs past the bar's right edge, and the bar stays inside the side
    /// by the page margin, as far in as it starts.
    #[test]
    fn a_bar_too_wide_wraps_inside_the_side() {
        let fonts = crate::theme::build_fonts().unwrap();
        let ui = Frame::default();
        let (w, k) = (534.0, 0.9);
        let hint = |key, label: &str| Hint::new(key, label);
        let hints = [
            hint(HintKey::Shoulders, "Tabs"),
            hint(HintKey::Up, "Optionen"),
            hint(HintKey::Tertiary, "Einstellungen"),
            hint(HintKey::Back, "Beenden"),
            hint(HintKey::Menu, "Geteilter Bildschirm"),
        ];
        let mut surface = skia_safe::surfaces::raster_n32_premul((534, 450)).unwrap();
        let (x, room) = (ui.edge(k) - HINT_PAD * k, w - 2.0 * ui.edge(k));
        crate::textprobe::begin();
        let style = GlyphStyle::Letters;
        let bar = hint_bar(
            surface.canvas(),
            &ui,
            &fonts,
            &hints,
            style,
            x,
            440.0,
            room,
            k,
        );
        let runs = crate::textprobe::end();
        let right = x + bar.size.0;
        assert!(
            right <= w - x + 0.01,
            "the bar ends at {right}, past {}",
            w - x
        );
        assert_eq!(bar.rects.len(), hints.len(), "every hint shows");
        for h in &hints {
            let run = runs.iter().find(|r| r.text == h.label).expect("drawn");
            assert!(f64::from(run.x1) <= right, "{} runs past {right}", h.label);
        }
        assert!(
            bar.size.1 > (BADGE_D + 2.0 * HINT_PAD) * k,
            "it wraps onto a second row"
        );
    }

    /// A chord splits into badges and the words between them; a letter is a face button
    /// only on a pad, and Back is the remote's arrow only on a remote.
    #[test]
    fn a_chord_splits_into_badges_and_words() {
        use Press::{Either, Hold, Keys};
        let word = |w: &str| Piece::Word(w.into());
        let p = pieces(Keys("L1 + R1 + Start + Select"), GlyphStyle::Letters);
        assert_eq!(p.len(), 7);
        assert_eq!(p[0], Piece::Glyph(HintKey::Key("L1")));
        assert_eq!(p[1], word("+"));
        let p = pieces(Hold("Back"), GlyphStyle::Remote);
        assert_eq!(p, [word("Hold"), Piece::Glyph(HintKey::Back)]);
        let p = pieces(Either("F11", "Alt+Enter"), GlyphStyle::Keyboard);
        assert!(p.len() == 5 && p[1] == word("or"));
        assert_eq!(
            pieces(Keys("Select + A"), GlyphStyle::Shapes)[2],
            Piece::Glyph(HintKey::Confirm)
        );
        assert_eq!(
            pieces(Keys("Ctrl+Alt+Shift+A"), GlyphStyle::Keyboard)[6],
            Piece::Glyph(HintKey::Key("A"))
        );
        assert!(matches!(
            pieces(Keys("Green"), GlyphStyle::Remote)[0],
            Piece::Colour(_)
        ));
        let tap = pf_client_core::shortcuts::Gesture::ThreeFingerTap;
        assert_eq!(
            pieces(Press::Gesture(tap), GlyphStyle::Remote),
            [Piece::Glyph(HintKey::Key("Three-finger tap"))]
        );
    }

    /// A PlayStation shape button is named by a message; a lettered button is its letter.
    #[test]
    fn a_shape_button_reads_the_pseudo_language() {
        let name = |style| pf_l10n::with_language("en-XA", || button_name(HintKey::Confirm, style));
        assert!(name(GlyphStyle::Shapes).starts_with('['));
        assert_eq!(name(GlyphStyle::Letters), "A");
    }

    /// The words around the badges are the message's, wherever it puts its placeholders.
    #[test]
    fn a_held_chord_reads_the_pseudo_language() {
        let p = pf_l10n::with_language("en-XA", || pieces(Press::Hold("Back"), GlyphStyle::Remote));
        assert!(p.contains(&Piece::Glyph(HintKey::Back)), "{p:?}");
        assert!(
            matches!(&p[0], Piece::Word(w) if w.starts_with('[') && w != "Hold"),
            "{p:?}"
        );
    }

    /// A longer chord is wider, and the page's badges outsize the hint bar's.
    #[test]
    fn a_chord_measures_its_badges() {
        let fonts = crate::theme::build_fonts().unwrap();
        let one = chord_width(&fonts, Press::Keys("A"), GlyphStyle::Letters, 1.0);
        let two = chord_width(&fonts, Press::Keys("Select + A"), GlyphStyle::Letters, 1.0);
        assert!(one > BADGE_D && two > one + BADGE_D, "{one} {two}");
    }

    #[test]
    fn style_follows_pad_kind() {
        assert_eq!(
            GlyphStyle::from_pref(Some(GamepadPref::DualSense)),
            GlyphStyle::Shapes
        );
        assert_eq!(
            GlyphStyle::from_pref(Some(GamepadPref::SteamDeck)),
            GlyphStyle::Letters
        );
        assert_eq!(
            GlyphStyle::from_pref(Some(GamepadPref::SteamController2)),
            GlyphStyle::Letters
        );
        assert_eq!(
            GlyphStyle::from_pref(Some(GamepadPref::SteamController2Puck)),
            GlyphStyle::Letters
        );
        assert_eq!(
            GlyphStyle::from_pref(Some(GamepadPref::SwitchPro)),
            GlyphStyle::Nintendo
        );
        assert_eq!(GlyphStyle::from_pref(None), GlyphStyle::Keyboard);
    }

    /// Every family draws its own mark; `Auto` and no pad fall back as documented.
    #[test]
    fn each_pad_family_draws_its_own_mark() {
        let mark = |p| device_icon(Some(p), Platform::Desktop).0;
        let families: Vec<_> = (1..12).map(GamepadPref::from_u8).collect();
        for (i, a) in families.iter().enumerate() {
            for b in &families[i + 1..] {
                assert_ne!(mark(*a), mark(*b), "{a:?} and {b:?} share a mark");
            }
        }
        assert_eq!(mark(GamepadPref::Auto), mark(GamepadPref::Xbox360));
        assert_eq!(device_icon(None, Platform::Desktop).0, icons::KEYBOARD.0);
        assert_eq!(device_icon(None, Platform::Android).0, icons::REMOTE.0);
    }

    /// Every pad family's confirm and back buttons carry the name a sentence gives them on its
    /// drawing, at the same wire id; a PlayStation drawing marks them with shapes, no letter.
    #[test]
    fn every_pads_letters_match_its_drawing() {
        use crate::pad_art::Part;
        // Its legend swaps the letters and its drawing does not: which is right needs the pad.
        const UNDECIDED: [GamepadPref; 1] = [GamepadPref::Switch2GameCube];
        let families = std::iter::once(GamepadPref::Auto).chain(
            (1..=u8::MAX)
                .map(GamepadPref::from_u8)
                .take_while(|p| *p != GamepadPref::Auto),
        );
        let mut differ = Vec::new();
        for pref in families {
            let art = crate::widgets::pad::art_for(Some(pref));
            let style = GlyphStyle::from_pref(Some(pref));
            for (key, wire) in [(HintKey::Confirm, "A"), (HintKey::Back, "B")] {
                let drawn = art.parts.iter().find_map(|part| match part {
                    Part::Label { on, text, .. } if *on == wire => Some(*text),
                    _ => None,
                });
                let named = (style != GlyphStyle::Shapes).then(|| button_name(key, style));
                if drawn != named && !differ.contains(&pref) {
                    differ.push(pref);
                }
            }
        }
        assert_eq!(differ, UNDECIDED);
    }

    #[test]
    fn nintendo_badges_read_the_pads_own_letters() {
        assert_eq!(face_letter(Face::A, GlyphStyle::Nintendo), "B");
        assert_eq!(face_letter(Face::B, GlyphStyle::Nintendo), "A");
        assert_eq!(face_letter(Face::X, GlyphStyle::Nintendo), "Y");
        assert_eq!(face_letter(Face::Y, GlyphStyle::Nintendo), "X");
        assert_eq!(face_letter(Face::A, GlyphStyle::Letters), "A");
    }

    #[test]
    fn remote_hides_the_buttons_a_remote_does_not_have() {
        assert!(resolved(HintKey::Secondary, GlyphStyle::Remote).is_none());
        assert!(resolved(HintKey::Tertiary, GlyphStyle::Remote).is_none());
        assert!(matches!(
            resolved(HintKey::Confirm, GlyphStyle::Remote),
            Some(Resolved::Ok)
        ));
        assert!(matches!(
            resolved(HintKey::Back, GlyphStyle::Remote),
            Some(Resolved::BackArrow)
        ));
        assert!(matches!(
            resolved(HintKey::Shoulders, GlyphStyle::Remote),
            Some(Resolved::Up)
        ));
        // Every other style still resolves every hint.
        for style in [
            GlyphStyle::Letters,
            GlyphStyle::Shapes,
            GlyphStyle::Nintendo,
            GlyphStyle::Keyboard,
        ] {
            for key in [
                HintKey::Confirm,
                HintKey::Back,
                HintKey::Secondary,
                HintKey::Tertiary,
                HintKey::Shoulders,
                HintKey::Adjust,
                HintKey::Up,
                HintKey::Down,
            ] {
                assert!(resolved(key, style).is_some(), "{style:?} lost a hint");
            }
        }
    }
}
