//! A controller's menu, raised by OK or a hold on its Controllers card, its title led by the
//! player's tag. Player steps its number and Identify flashes it, where the platform keeps
//! player numbers. Test runs the live input test where the host can, Rumble pulses its motor
//! where the host holds the device, and Speaker volume sets what this client plays through it.
//! Change order lets every controller press in turn. Turn off disconnects a Bluetooth
//! controller where the console pairs. Forget takes it out of the remembered order, and drops a
//! Bluetooth pairing there too. One row each; Back leaves. Design: `controllers-and-players.md`
//! §3.3.
//!
//! The title band carries the tag, the name and a line of facts. The rows stand in one card on
//! the left, the focused row's note under it; on the right, where the side is wide enough, the
//! controller drawn large over every player's tag.

use crate::glyphs::{button_name, GlyphStyle, Hint, HintKey};
use crate::model::{ConsoleCmd, PadTestState};
use crate::pointer::Pointer;
use crate::screens::players::{
    can_rumble, can_test, card_line, face, steam_in_front, streams_as, told, Face, PadAction,
};
use crate::screens::{Ctx, Outbox, Pairs, Screen, ScreenView};
use crate::theme::{corner, panel, space, CardState, Fonts, Frame, PanelStroke, Tone, Type};
use crate::widgets::pad::{art_for, draw_pad, Drawing};
use crate::widgets::{tag, ListMsg, MenuList, RowSpec, Tag, ROW_H, TAG_ON_CARD};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse, PadInfo, PadLink};
use punktfunk_core::config::GamepadPref;
use skia_safe::{Canvas, Rect};

/// One Left or Right on the volume row, percent; a pointer seek lands on a multiple of it.
const VOLUME_STEP: i32 = 10;
/// The card's width, design units. The rows stand `space::CONTROL_GAP` in, so the focus plate
/// keeps air to the card's line.
const CARD_W: f64 = 520.0;
/// Between the card and the right column, and the least width that column needs to show.
const COLUMN_GAP: f64 = 48.0;
const COLUMN_MIN: f64 = 240.0;
/// The drawing's widest, the least height worth drawing it at, and its air over the tags.
const ART_W: f64 = 500.0;
const ART_MIN: f64 = 90.0;
const ART_AIR: f64 = 36.0;
/// This controller's tag, another player's, and the most between two tags' centres.
const TAG_THIS: f64 = 2.0 * TAG_ON_CARD;
const TAG_OTHER: f64 = 34.0;
const TAG_PITCH: f64 = 150.0;

fn percent(v: u8) -> String {
    pf_l10n::common::common_percent(v)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Row {
    Player,
    Identify,
    Test,
    Rumble,
    SpeakerVolume,
    ChangeOrder,
    TurnOff,
    Forget,
}

impl Row {
    /// Every row: the shell's screen tests open a menu that offers them all, and the card keeps
    /// room for the tallest note of any.
    pub(crate) const ALL: [Row; 8] = [
        Row::Player,
        Row::Identify,
        Row::Test,
        Row::Rumble,
        Row::SpeakerVolume,
        Row::ChangeOrder,
        Row::TurnOff,
        Row::Forget,
    ];

    fn label(self) -> &'static str {
        use pf_l10n::console as c;
        match self {
            Row::Player => c::console_pad_row_player(),
            Row::Identify => c::console_pad_row_identify(),
            Row::Test => c::console_pad_test_controller(),
            Row::Rumble => c::console_pad_rumble(),
            Row::SpeakerVolume => pf_l10n::client::player_pad_speaker_volume(),
            Row::ChangeOrder => c::console_pad_row_change_order(),
            Row::TurnOff => c::console_pad_row_turn_off(),
            Row::Forget => c::console_pad_row_forget(),
        }
    }

    /// What OK does on the row, as the hint bar names it.
    fn verb(self) -> &'static str {
        match self {
            Row::Test | Row::ChangeOrder => pf_l10n::common::common_open(),
            Row::Rumble => pf_l10n::console::console_pad_test(),
            Row::Player | Row::SpeakerVolume => pf_l10n::common::common_change(),
            Row::Identify | Row::TurnOff | Row::Forget => pf_l10n::common::common_choose(),
        }
    }

    /// What the row does. The test ends on a held back button, named in the pad's `style`.
    /// Forget also unpairs when `unpairs`.
    fn detail(self, style: GlyphStyle, unpairs: bool) -> String {
        use pf_l10n::console as c;
        match self {
            Row::Player => c::console_pad_player_detail().into(),
            Row::Identify => c::console_pad_identify_detail().into(),
            Row::Test => format!(
                "{} {}",
                c::console_pad_test_controller_detail(),
                c::console_pad_test_finish_hold(button_name(HintKey::Back, style))
            ),
            Row::Rumble => c::console_pad_rumble_detail().into(),
            Row::SpeakerVolume => pf_l10n::client::player_pad_speaker_volume_hint().into(),
            Row::ChangeOrder => c::console_pad_change_order_detail().into(),
            Row::TurnOff => c::console_pad_turn_off_detail().into(),
            Row::Forget if unpairs => c::console_pad_forget_paired_detail().into(),
            Row::Forget => c::console_pad_forget_detail().into(),
        }
    }
}

/// The rows a controller's menu offers here, in order. None: the card has no menu.
///
/// Player needs a number to step: not while any side of the window streams (numbers hold
/// still), not on a resting or held controller, and not while Steam sets the order. Change order
/// needs two controllers in use, no stream on any side and no Steam order. Identify and Forget are the player rules'
/// own. Test, Rumble and Speaker volume are the host's and this client's. Turn off is for a
/// Bluetooth controller where the console pairs.
pub(crate) fn rows_for(pad: &PadInfo, ctx: &Ctx) -> Vec<Row> {
    let platform = ctx.device.platform;
    let rules = platform.facts().player_rules;
    let steam = steam_in_front(ctx.pads);
    let live = face(pad, steam) == Face::Live;
    let in_use = (ctx.pads.iter())
        .filter(|p| p.number.is_some() && p.held.is_none())
        .count();
    // The volume matters only while the setting plays the pad's speaker (`"pad"`).
    let speaker = pad.audio && ctx.settings.pad_speaker == "pad";
    let streaming =
        ctx.streaming || (ctx.split).is_some_and(|s| s.sides.iter().any(|f| f.plays.is_some()));
    [
        (
            Row::Player,
            rules && !streaming && live && pad.number.is_some(),
        ),
        (Row::Identify, rules),
        (Row::Test, can_test(platform)),
        (Row::Rumble, can_rumble(pad, platform)),
        (Row::SpeakerVolume, speaker),
        (
            Row::ChangeOrder,
            rules && !streaming && !steam && in_use >= 2,
        ),
        (Row::TurnOff, rules && unpairs(pad.link, ctx)),
        (Row::Forget, rules),
    ]
    .into_iter()
    .filter_map(|(row, offered)| offered.then_some(row))
    .collect()
}

/// A controller on Bluetooth that this console can disconnect and unpair.
fn unpairs(link: PadLink, ctx: &Ctx) -> bool {
    link == PadLink::Bluetooth && ctx.device.pairs == Pairs::Here
}

/// `text` wraps at `max_w` into no more than `most` high, with no word broken.
fn whole(
    font: crate::theme::Styled,
    text: &str,
    ink: skia_safe::Color4f,
    max_w: f64,
    most: f64,
) -> bool {
    let words = text
        .split_whitespace()
        .all(|w| f64::from(font.measure(w)) <= max_w);
    words && font.leading_height(text, ink, max_w) <= most + 0.5
}

pub(crate) struct PadMenuScreen {
    name: String,
    key: String,
    /// The controller's `PadInfo::id`: commands and the Player row name it by this, never by
    /// `key`, which two controllers of one model share.
    id: String,
    /// The pad's own letters, whatever drives the menu.
    style: GlyphStyle,
    link: PadLink,
    /// The family it is drawn as.
    pref: GamepadPref,
    /// Its drawing, parsed on the first frame.
    drawing: Option<Drawing>,
    rows: Vec<Row>,
    list: MenuList,
    /// Forget was pressed once on its row and fires on the next press.
    armed: bool,
}

impl PadMenuScreen {
    pub(crate) fn new(pad: &PadInfo, rows: Vec<Row>) -> PadMenuScreen {
        let mut list = MenuList::new();
        list.in_card = true;
        PadMenuScreen {
            name: pad.name.clone(),
            key: pad.key.clone(),
            id: pad.id.clone(),
            style: GlyphStyle::from_pref(Some(pad.pref)),
            link: pad.link,
            pref: pad.pref,
            drawing: None,
            rows,
            list,
            armed: false,
        }
    }

    /// What the focused row does, under the card.
    pub(crate) fn note(&self, ctx: &Ctx) -> String {
        self.row().detail(self.style, unpairs(self.link, ctx))
    }

    /// The rows as the list draws them this frame.
    fn specs(&self, ctx: &Ctx) -> Vec<RowSpec> {
        (self.rows.iter())
            .map(|&r| match r {
                Row::Player => RowSpec {
                    label: r.label().into(),
                    value: Some(self.number(ctx).map(|n| n.to_string()).unwrap_or_default()),
                    adjustable: true,
                    ..RowSpec::default()
                },
                Row::SpeakerVolume => {
                    let v = ctx.settings.pad_speaker_volume(&self.key);
                    RowSpec::slider(r.label(), percent(v), f32::from(v) / 100.0)
                }
                Row::Identify | Row::ChangeOrder | Row::TurnOff => RowSpec {
                    label: r.label().into(),
                    ..RowSpec::default()
                },
                Row::Forget => RowSpec {
                    label: self.label(r).into(),
                    danger: true,
                    ..RowSpec::default()
                },
                Row::Test | Row::Rumble => RowSpec {
                    label: r.label().into(),
                    value: Some(r.verb().into()),
                    ..RowSpec::default()
                },
            })
            .collect()
    }

    /// The controller drawn as large as `room` allows over every player's tag, the block
    /// centred in it. A room too short for the drawing keeps the tags; one too short for the
    /// tags draws nothing. "This controller" stands whole under its tag. The other players'
    /// names wrap to two lines under theirs, and stand only when every one of them is whole.
    fn draw_players(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        ctx: &Ctx,
        room: Rect,
        k: f64,
    ) {
        let mut players: Vec<&PadInfo> = (ctx.pads.iter()).filter(|p| p.number.is_some()).collect();
        players.sort_by_key(|p| p.number);
        let (strong, caption) = (fonts.at(Type::STRONG, k), fonts.at(Type::CAPTION, k));
        let (w, h) = (f64::from(room.width()), f64::from(room.height()));
        let gap = space::MARK_GAP * k;
        let this_name = pf_l10n::console::console_pad_this_controller();
        let this_w = f64::from(strong.measure(this_name));
        let other = ui.dim(CardState::Resting.share(false));
        let other_ink = other.ink(Tone::TEXT);
        let others: Vec<&str> = (players.iter())
            .filter(|p| p.id != self.id)
            .map(|p| p.name.as_str())
            .collect();
        // One line each where the room allows, else two.
        let widest = (others.iter())
            .map(|n| caption.measure(n))
            .fold(0.0, f32::max);
        let pitch = (TAG_PITCH * k)
            .max(f64::from(widest).max(this_w) + gap)
            .min(w / players.len().max(1) as f64);
        let name_w = pitch - gap;
        let line = caption.leading_height("0", other_ink, name_w);
        let names = this_w <= name_w
            && others
                .iter()
                .all(|n| whole(caption, n, other_ink, name_w, 2.0 * line));
        let names_h = (others.iter())
            .filter(|_| names)
            .map(|n| caption.leading_height(n, other_ink, name_w))
            .fold(
                strong.leading_height(this_name, ui.ink(Tone::FULL), this_w + 1.0),
                f64::max,
            );
        let tags_h = TAG_THIS * k + gap + names_h;
        if h < tags_h {
            return;
        }
        let art = art_for(Some(self.pref));
        let fit = ((ART_W * k).min(w) / f64::from(art.w))
            .min((h - tags_h - ART_AIR * k) / f64::from(art.h));
        let art_h = f64::from(art.h) * fit;
        let drawn = art_h >= ART_MIN * k;
        let block = if drawn { art_h + ART_AIR * k } else { 0.0 } + tags_h;
        let top = f64::from(room.top) + (h - block).max(0.0) / 2.0;
        let cx = f64::from(room.center_x());
        if drawn {
            let d = self.drawing.get_or_insert_with(|| Drawing::new(art));
            let x = cx - f64::from(art.w) * fit / 2.0;
            let rest = PadTestState::default();
            draw_pad(canvas, ui, fonts, d, &rest, None, x, top, fit, k);
        }
        // Every player's tag on one line, this one large; the others keep a resting card's share.
        let cy = top + block - tags_h + TAG_THIS * k / 2.0;
        let words_top = cy + TAG_THIS * k / 2.0 + gap;
        for (i, p) in players.iter().enumerate() {
            let Some(number) = p.number else { continue };
            let mid = cx + pitch * (i as f64 + 0.5 - players.len() as f64 / 2.0);
            let this = p.id == self.id;
            let side = if this { TAG_THIS } else { TAG_OTHER } * k;
            let square = Rect::from_xywh(
                (mid - side / 2.0) as f32,
                (cy - side / 2.0) as f32,
                side as f32,
                side as f32,
            );
            let tag_ui = if this { ui } else { &other };
            let held = p.held.is_some();
            tag(
                canvas,
                tag_ui,
                fonts,
                Tag {
                    held,
                    ..Tag::player(number)
                },
                square,
            );
            if this {
                // Whole and inside the room, though it reaches past its pitch.
                let half = this_w / 2.0;
                let at = mid.clamp(f64::from(room.left) + half, f64::from(room.right) - half);
                let ink = ui.ink(Tone::FULL);
                strong.centered(canvas, this_name, ink, at, words_top, this_w + 1.0);
            } else if names {
                caption.centered(canvas, &p.name, other_ink, mid, words_top, name_w);
            }
        }
    }

    fn row(&self) -> Row {
        self.rows[self.list.cursor.min(self.rows.len() - 1)]
    }

    fn label(&self, row: Row) -> &'static str {
        match row {
            Row::Forget if self.armed => pf_l10n::console::console_pad_forget_armed(),
            _ => row.label(),
        }
    }

    fn command(&self, action: PadAction, to: Option<u8>) -> ConsoleCmd {
        ConsoleCmd::PadAction {
            action: action.id().to_string(),
            pad_key: self.key.clone(),
            pad: self.id.clone(),
            to,
        }
    }

    /// This controller's number in the pad list the frame was built from.
    fn number(&self, ctx: &Ctx) -> Option<u8> {
        ctx.pads.iter().find(|p| p.id == self.id)?.number
    }

    /// One Left or Right on the Player row: ask for the number beside this one. The rules swap
    /// it with whoever holds it, and the row shows the new number from the next pad list.
    fn step(&self, dir: i32, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let top = ctx.pads.iter().filter(|p| p.number.is_some()).count() as i32;
        let to = (self.number(ctx))
            .map(|n| i32::from(n) + dir)
            .filter(|n| (1..=top).contains(n));
        let Some(to) = to else {
            return Some(MenuPulse::Boundary);
        };
        fx.cmds.push(self.command(PadAction::Step, Some(to as u8)));
        let at = 100 * (to - 1) / (top - 1).max(1);
        Some(MenuPulse::Adjust(at as u8))
    }

    /// Saves this pad's speaker volume as `f` maps the stored one, rebased on the store like
    /// every write. Its cue is the volume it moved to, or a boundary where it stood.
    fn set_volume(&self, ctx: &mut Ctx, f: impl FnOnce(i32) -> i32) -> MenuPulse {
        let mut moved = false;
        ctx.write(|c| {
            let now = c.settings.pad_speaker_volume(&self.key);
            let next = f(i32::from(now)).clamp(0, 100) as u8;
            moved = next != now;
            if moved {
                c.settings.set_pad_speaker_volume(&self.key, next);
            }
            moved
        });
        match moved {
            true => MenuPulse::Adjust(ctx.settings.pad_speaker_volume(&self.key)),
            false => MenuPulse::Boundary,
        }
    }

    /// Shared by pad and pointer. Adjust moves the volume and Player rows and is a boundary
    /// elsewhere: a row runs or it does not.
    fn run(
        &mut self,
        msg: ListMsg,
        pulse: Option<MenuPulse>,
        ctx: &mut Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        // Armed for the row it was pressed on only.
        if self.row() != Row::Forget {
            self.armed = false;
        }
        match msg {
            ListMsg::Activate => match self.row() {
                // In place of this menu, so Back from the test returns to the cards.
                Row::Test => {
                    let test = super::input_test::InputTestScreen::new(Some((&self.id, self.pref)));
                    fx.replace(Screen::InputTest(test));
                    Some(MenuPulse::Confirm)
                }
                // In place of this menu too: the numbers it showed move.
                Row::ChangeOrder => {
                    let order = super::change_order::ChangeOrderScreen::new();
                    fx.replace(Screen::ChangeOrder(order));
                    Some(MenuPulse::Confirm)
                }
                Row::Rumble | Row::Identify | Row::TurnOff => {
                    let action = match self.row() {
                        Row::Rumble => PadAction::Rumble,
                        Row::TurnOff => PadAction::TurnOff,
                        _ => PadAction::Identify,
                    };
                    fx.cmds.push(self.command(action, None));
                    Some(MenuPulse::Confirm)
                }
                // A loss: the first press arms, the second forgets and leaves.
                Row::Forget if !self.armed => {
                    self.armed = true;
                    Some(MenuPulse::Confirm)
                }
                Row::Forget => {
                    fx.cmds.push(self.command(PadAction::Forget, None));
                    fx.pop();
                    Some(MenuPulse::Confirm)
                }
                Row::Player | Row::SpeakerVolume => Some(MenuPulse::Boundary),
            },
            ListMsg::Adjust(dir) => match self.row() {
                Row::Player => self.step(dir, ctx, fx),
                Row::SpeakerVolume => Some(self.set_volume(ctx, |v| v + dir * VOLUME_STEP)),
                _ => Some(MenuPulse::Boundary),
            },
            ListMsg::None => pulse,
        }
    }
}

impl ScreenView for PadMenuScreen {
    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if ev == MenuEvent::Back {
            fx.pop();
            return None;
        }
        let (msg, pulse) = self.list.menu(ev, self.rows.len());
        self.run(msg, pulse, ctx, fx)
    }

    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        // A press on the volume track seeks to where it lands, to the nearest step.
        let track = self.rows.iter().position(|r| *r == Row::SpeakerVolume);
        if let Some(i) = track.filter(|i| p.press() && self.list.on_track(*i, p)) {
            if let Some(frac) = self.list.track_frac(i, p.x) {
                self.list.cursor = i;
                let steps = (f64::from(frac) * 100.0 / f64::from(VOLUME_STEP)).round() as i32;
                fx.cue = Some(self.set_volume(ctx, |_| steps * VOLUME_STEP));
                return true;
            }
        }
        let Some((msg, pulse)) = self.list.taken(p, self.rows.len()) else {
            return false;
        };
        fx.cue = self.run(msg, pulse, ctx, fx);
        true
    }

    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let row = self.row();
        let what = match row {
            Row::SpeakerVolume => Some(percent(ctx.settings.pad_speaker_volume(&self.key))),
            Row::Player => self.number(ctx).map(|n| n.to_string()),
            Row::Identify | Row::TurnOff | Row::Forget => None,
            Row::Test | Row::Rumble | Row::ChangeOrder => Some(row.verb().into()),
        };
        let label = self.label(row);
        Some(match what {
            Some(what) => format!("{label}, {what}"),
            None => label.into(),
        })
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        let key = match self.row() {
            Row::SpeakerVolume | Row::Player => HintKey::Adjust,
            _ => HintKey::Confirm,
        };
        vec![
            Hint::new(key, self.row().verb()),
            Hint::new(HintKey::Back, pf_l10n::common::common_back()),
        ]
    }

    /// The card at the column's top, as tall as its rows or as the room under it leaves after
    /// the tallest note any row has, so the card holds still as focus moves and every menu at
    /// one size gets the same room; its rows scroll inside it.
    fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        let ui = ctx.ui;
        let rows = self.specs(ctx);
        let edge = ui.edge(k);
        let left = f64::from(rect.left) + edge;
        let card_w = (CARD_W * k).min(f64::from(rect.width()) - 2.0 * edge);
        let inset = space::CONTROL_GAP * k;
        let top = f64::from(rect.top) + space::CARD_GAP * k;
        let n = rows.len() as f64;
        let full = n * ROW_H * k + (n - 1.0).max(0.0) * space::ROW_GAP * k + 2.0 * inset;
        let (note, ink) = (fonts.at(Type::CAPTION, k), ui.ink(Tone::SECOND));
        let tallest = (Row::ALL.iter())
            .flat_map(|r| [r.detail(self.style, false), r.detail(self.style, true)])
            .map(|d| note.leading_height(&d, ink, card_w))
            .fold(0.0, f64::max);
        let note_gap = space::CONTROL_GAP * k;
        let room = f64::from(rect.bottom) - top - note_gap - tallest;
        let card_h = full.min(room).max(ROW_H * k + 2.0 * inset);
        let card = Rect::from_xywh(left as f32, top as f32, card_w as f32, card_h as f32);
        let inner = card.with_inset((inset as f32, inset as f32));
        self.list
            .render(canvas, ui, inner, &rows, fonts, k, dt, true);
        // After the rows, so a row's soft edge never blurs the card's line.
        let round = corner::nest(corner::BLOCK, space::CONTROL_GAP) as f32;
        panel(canvas, ui, card, round, None, PanelStroke::Edge, k as f32);
        note.leading(
            canvas,
            &self.note(ctx),
            ink,
            left,
            f64::from(card.bottom) + note_gap,
            card_w,
        );

        // Beside the card where it has room, else under the tallest note; a room too short for
        // the tags there leaves them out. The drawing and the tags give way, the rows never do.
        let right = rect.right - edge as f32;
        let beside = Rect::from_ltrb(
            card.right + (COLUMN_GAP * k) as f32,
            card.top,
            right,
            rect.bottom,
        );
        let under_top = f64::from(card.bottom) + note_gap + tallest + space::CARD_GAP * k;
        let under = Rect::from_ltrb(left as f32, under_top as f32, right, rect.bottom);
        if f64::from(beside.width()) >= COLUMN_MIN * k {
            self.draw_players(canvas, ui, fonts, ctx, beside, k);
        } else {
            self.draw_players(canvas, ui, fonts, ctx, under, k);
        }
    }

    fn title(&self) -> String {
        self.name.clone()
    }

    /// How it is connected and what it streams as, or what its face says in their place.
    fn title_line(&self, ctx: &Ctx) -> Option<String> {
        let pad = ctx.pads.iter().find(|p| p.id == self.id)?;
        let face = face(pad, steam_in_front(ctx.pads));
        let told = told(pad, ctx);
        let mut parts: Vec<String> = card_line(pad, face, told)
            .into_iter()
            .map(|p| p.0)
            .collect();
        let streams = pf_l10n::console::console_pad_streams_as(streams_as(told));
        if face == Face::Live && pad.forwarded && !parts.contains(&streams) {
            parts.insert(1.min(parts.len()), streams);
        }
        Some(parts.join(" \u{b7} "))
    }

    fn names_every_key(&self) -> bool {
        true
    }

    /// The player's tag, dimmed while held. A resting controller has none.
    fn title_tag(&self, ctx: &Ctx) -> Option<Tag> {
        let pad = ctx.pads.iter().find(|p| p.id == self.id)?;
        let tag = Tag::player(pad.number?);
        Some(Tag {
            held: pad.held.is_some(),
            ..tag
        })
    }

    fn list(&self) -> Option<&MenuList> {
        Some(&self.list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::menu_nav::MenuDir;
    use pf_client_core::trust::Settings;
    use punktfunk_core::config::GamepadPref;

    fn pad() -> PadInfo {
        PadInfo {
            name: "DualSense".into(),
            key: "054c:0ce6:DualSense".into(),
            pref: GamepadPref::DualSense,
            forwarded: true,
            rumble: true,
            ..Default::default()
        }
    }

    /// One state of the rows test: its name, the device, whether a stream runs, the pad list and
    /// the rows wanted.
    type Case<'a> = (
        &'a str,
        crate::platform::Platform,
        bool,
        &'a [PadInfo],
        &'a [Row],
    );

    /// A numbered controller of one model: twins share the key and differ by id.
    fn player(id: &str, number: u8) -> PadInfo {
        PadInfo {
            id: id.into(),
            number: Some(number),
            ..pad()
        }
    }

    fn desktop() -> crate::screens::Device {
        crate::screens::Device::test()
    }

    /// Test replaces the menu with the input test; Rumble asks the host for a pulse and
    /// stays; Back leaves.
    #[test]
    fn the_rows_open_the_test_or_pulse_the_pad() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        let mut s = PadMenuScreen::new(&pad(), vec![Row::Test, Row::Rumble]);
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(matches!(
            fx.nav,
            Some(crate::screens::Nav::Replace(ref b)) if matches!(**b, Screen::InputTest(_))
        ));
        // The test is of this menu's controller, whichever controller pressed.
        let this = PadInfo {
            id: "7".into(),
            ..pad()
        };
        let mut named = Outbox::default();
        PadMenuScreen::new(&this, vec![Row::Test]).menu(MenuEvent::Confirm, &mut ctx, &mut named);
        let of = match named.nav {
            Some(crate::screens::Nav::Replace(b)) => match *b {
                Screen::InputTest(test) => Some((test.pad, test.kind)),
                _ => None,
            },
            _ => None,
        };
        assert_eq!(of, Some((Some("7".into()), Some(this.pref))));
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Move(MenuDir::Down), &mut ctx, &mut fx);
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::PadAction {
                action: "rumble".into(),
                pad_key: "054c:0ce6:DualSense".into(),
                pad: String::new(),
                to: None,
            }]
        );
        assert!(fx.nav.is_none(), "rumble keeps the menu up");
        assert_eq!(s.announcement(&ctx).as_deref(), Some("Rumble, Test"));
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Back, &mut ctx, &mut fx);
        assert!(matches!(fx.nav, Some(crate::screens::Nav::Pop)));
    }

    /// The rows each state of a controller and a device offers, in order. A platform with no
    /// player rules, such as webOS, offers none of Player, Identify, Change order and Forget.
    /// Change order needs two controllers in use and no stream.
    #[test]
    fn the_rows_follow_the_controller_and_the_device() {
        use crate::platform::Platform;
        let live = [player("7", 1), player("9", 2)];
        let resting = PadInfo {
            number: None,
            ..player("9", 2)
        };
        let held = PadInfo {
            held: Some(120),
            ..player("9", 2)
        };
        let unnumbered = PadInfo {
            forwarded: false,
            number: None,
            ..player("9", 2)
        };
        let speaker = PadInfo {
            audio: true,
            ..player("7", 1)
        };
        let steam = [PadInfo {
            steam_virtual: true,
            ..player("7", 1)
        }];
        let alone = [player("7", 1)];
        let resting_beside_two = [player("7", 1), player("9", 2), resting.clone()];
        use Row::{ChangeOrder, Forget, Identify, Player, SpeakerVolume, Test};
        let cases: [Case; 13] = [
            (
                "live",
                Platform::Desktop,
                false,
                &live,
                &[Player, Identify, Test, ChangeOrder, Forget],
            ),
            (
                "one controller in use",
                Platform::Desktop,
                false,
                &alone,
                &[Player, Identify, Test, Forget],
            ),
            (
                "resting beside two in use",
                Platform::Desktop,
                false,
                &resting_beside_two,
                &[Identify, Test, ChangeOrder, Forget],
            ),
            (
                "a stream runs",
                Platform::Desktop,
                true,
                &live,
                &[Identify, Test, Forget],
            ),
            (
                "resting",
                Platform::Desktop,
                false,
                &[resting],
                &[Identify, Test, Forget],
            ),
            (
                "held",
                Platform::Desktop,
                false,
                &[held],
                &[Identify, Test, Forget],
            ),
            (
                "not forwarded",
                Platform::Desktop,
                false,
                &[unnumbered],
                &[Identify, Test, Forget],
            ),
            (
                "Steam in front",
                Platform::Desktop,
                false,
                &steam,
                &[Identify, Test, Forget],
            ),
            (
                "this client plays its speaker",
                Platform::Desktop,
                false,
                &[speaker],
                &[Player, Identify, Test, SpeakerVolume, Forget],
            ),
            (
                "Android keeps the rules",
                Platform::Android,
                false,
                &live,
                &[Player, Identify, Test, Row::Rumble, ChangeOrder, Forget],
            ),
            ("nothing to offer", Platform::Web, false, &live, &[]),
            (
                "Apple keeps the rules",
                Platform::Apple,
                false,
                &live,
                &[Player, Identify, Test, Row::Rumble, ChangeOrder, Forget],
            ),
            ("no player rules", Platform::WebOS, false, &live, &[Test]),
        ];
        for (name, platform, streaming, pads, want) in cases {
            let mut settings = Settings::default();
            let library = crate::library::LibraryShared::default();
            let device = crate::screens::Device {
                platform,
                ..desktop()
            };
            let ctx = Ctx {
                pads,
                device: &device,
                streaming,
                ..Ctx::test(&mut settings, &library)
            };
            let pad = pads.last().unwrap();
            let pad = if name == "this client plays its speaker" {
                &pads[0]
            } else {
                pad
            };
            assert_eq!(rows_for(pad, &ctx), want, "{name}");
        }
    }

    /// A console that does not stream, beside a side that plays, offers neither Player nor
    /// Change order: a game on any side holds the numbers.
    #[test]
    fn a_side_that_plays_holds_the_numbers() {
        use crate::screens::map::{Plays, Split};
        use pf_client_core::sides::{Sides, Who};
        let mut sides = Sides::new(4);
        let left = sides.keyboard();
        let right = sides.open(Who::Pad(2)).unwrap();
        let split = Split::of(&sides, right, |s| (s == left).then(Plays::default));
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let pads = [player("7", 1), player("9", 2)];
        let ctx = Ctx {
            pads: &pads,
            split: Some(&split),
            ..Ctx::test(&mut settings, &library)
        };
        use Row::{Forget, Identify, Test};
        assert_eq!(rows_for(&pads[1], &ctx), [Identify, Test, Forget]);
    }

    /// Turn off is offered for a Bluetooth controller on a device whose session pairs, and nowhere
    /// else; Forget says it unpairs in the same place. OK on it names the controller by id.
    #[test]
    fn turn_off_is_for_a_bluetooth_controller_where_the_console_pairs() {
        use crate::platform::Platform;
        use crate::screens::Pairs;
        let on = |link| PadInfo {
            link,
            ..player("9", 2)
        };
        let cases = [
            (
                "Bluetooth, pairs here",
                Platform::Desktop,
                Pairs::Here,
                PadLink::Bluetooth,
                true,
            ),
            (
                "USB, pairs here",
                Platform::Desktop,
                Pairs::Here,
                PadLink::Usb,
                false,
            ),
            (
                "Bluetooth, Windows today",
                Platform::Desktop,
                Pairs::Elsewhere,
                PadLink::Bluetooth,
                false,
            ),
            (
                "Bluetooth, Steam's",
                Platform::Desktop,
                Pairs::Steam,
                PadLink::Bluetooth,
                false,
            ),
        ];
        for (name, platform, pairs, link, want) in cases {
            let mut settings = Settings::default();
            let library = crate::library::LibraryShared::default();
            let device = crate::screens::Device {
                platform,
                pairs,
                ..desktop()
            };
            let pads = [on(link)];
            let ctx = Ctx {
                pads: &pads,
                device: &device,
                ..Ctx::test(&mut settings, &library)
            };
            assert_eq!(
                rows_for(&pads[0], &ctx).contains(&Row::TurnOff),
                want,
                "{name}"
            );
            let mut menu = PadMenuScreen::new(&pads[0], vec![Row::TurnOff, Row::Forget]);
            assert_eq!(
                menu.note(&ctx),
                pf_l10n::console::console_pad_turn_off_detail()
            );
            let mut fx = Outbox::default();
            let mut ctx = ctx;
            menu.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
            assert_eq!(
                fx.cmds,
                vec![ConsoleCmd::PadAction {
                    action: "turn_off".into(),
                    pad_key: "054c:0ce6:DualSense".into(),
                    pad: "9".into(),
                    to: None,
                }],
                "{name}"
            );
            menu.menu(
                MenuEvent::Move(MenuDir::Down),
                &mut ctx,
                &mut Outbox::default(),
            );
            let forget = menu.note(&ctx);
            let paired = pf_l10n::console::console_pad_forget_paired_detail();
            assert_eq!(forget == paired, want, "{name}");
        }
    }

    /// Left and Right on Player ask for the number beside this controller, naming it by id: its
    /// twin shares the key. The ends are boundaries, and the row shows the number of the next
    /// pad list.
    #[test]
    fn player_steps_by_id_and_follows_the_pad_list() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let twins = [player("7", 1), player("9", 2), player("11", 3)];
        let mut ctx = Ctx {
            pads: &twins,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = PadMenuScreen::new(&twins[1], vec![Row::Player, Row::Identify]);
        let step = |dir, s: &mut PadMenuScreen, ctx: &mut Ctx| {
            let mut fx = Outbox::default();
            let pulse = s.menu(MenuEvent::Move(dir), ctx, &mut fx);
            (fx.cmds, pulse)
        };
        let (cmds, pulse) = step(MenuDir::Left, &mut s, &mut ctx);
        assert_eq!(
            cmds,
            vec![ConsoleCmd::PadAction {
                action: "step".into(),
                pad_key: "054c:0ce6:DualSense".into(),
                pad: "9".into(),
                to: Some(1),
            }]
        );
        assert_eq!(pulse, Some(MenuPulse::Adjust(0)), "the first number");
        let (cmds, _) = step(MenuDir::Right, &mut s, &mut ctx);
        assert!(matches!(
            &cmds[..],
            [ConsoleCmd::PadAction { to: Some(3), .. }]
        ));
        assert_eq!(s.announcement(&ctx).as_deref(), Some("Player, 2"));

        // The worker swapped the two: the row reads the new number.
        let swapped = [player("7", 2), player("9", 1), player("11", 3)];
        let ctx = Ctx {
            pads: &swapped,
            ..Ctx::test(&mut settings, &library)
        };
        assert_eq!(s.announcement(&ctx).as_deref(), Some("Player, 1"));

        // At Player 1 Left is a boundary, and at the last number Right is.
        let mut ctx = ctx;
        let (cmds, pulse) = step(MenuDir::Left, &mut s, &mut ctx);
        assert!(cmds.is_empty() && matches!(pulse, Some(MenuPulse::Boundary)));
        let mut last = PadMenuScreen::new(&twins[2], vec![Row::Player]);
        let (cmds, pulse) = step(MenuDir::Right, &mut last, &mut ctx);
        assert!(cmds.is_empty() && matches!(pulse, Some(MenuPulse::Boundary)));
        // OK does not step: a row runs or it does not.
        let mut fx = Outbox::default();
        let ok = s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(fx.cmds.is_empty() && matches!(ok, Some(MenuPulse::Boundary)));
    }

    /// Identify sends its command with the id and keeps the menu up.
    #[test]
    fn identify_names_its_controller_and_stays() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        let mut s = PadMenuScreen::new(&player("9", 2), vec![Row::Identify]);
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::PadAction {
                action: "identify".into(),
                pad_key: "054c:0ce6:DualSense".into(),
                pad: "9".into(),
                to: None,
            }]
        );
        assert!(fx.nav.is_none());
    }

    /// Forget arms on the first press and says so; moving to another row disarms it, and the
    /// second press on the row sends the command with the id and leaves.
    #[test]
    fn forget_arms_on_the_first_press_and_fires_on_the_second() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        let mut s = PadMenuScreen::new(&player("9", 2), vec![Row::Identify, Row::Forget]);
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Move(MenuDir::Down), &mut ctx, &mut fx);
        assert_eq!(
            s.announcement(&ctx).as_deref(),
            Some(pf_l10n::console::console_pad_row_forget())
        );
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(
            fx.cmds.is_empty() && fx.nav.is_none(),
            "the first press only arms"
        );
        assert_eq!(
            s.announcement(&ctx).as_deref(),
            Some(pf_l10n::console::console_pad_forget_armed())
        );

        // Away and back: disarmed.
        s.menu(MenuEvent::Move(MenuDir::Up), &mut ctx, &mut fx);
        s.menu(MenuEvent::Move(MenuDir::Down), &mut ctx, &mut fx);
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(
            fx.cmds.is_empty(),
            "the press after leaving the row arms again"
        );

        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::PadAction {
                action: "forget".into(),
                pad_key: "054c:0ce6:DualSense".into(),
                pad: "9".into(),
                to: None,
            }]
        );
        assert!(matches!(fx.nav, Some(crate::screens::Nav::Pop)));
    }

    /// The row is the catalogue's `pad_speaker_volume`, labelled by its message. Right at
    /// 100 % is a boundary, Left stores 90 % under the pad's key, OK does nothing.
    #[test]
    fn the_volume_row_steps_the_pads_stored_volume() {
        let raw = include_str!("../../../../../clients/shared/settings-catalog.json");
        let file: serde_json::Value =
            serde_json::from_str(raw).expect("settings-catalog.json parses");
        let row = file["per_controller"]
            .as_array()
            .expect("per_controller")
            .iter()
            .find(|r| r["key"] == "pad_speaker_volume")
            .expect("the catalogue lists pad_speaker_volume");
        assert_eq!(row["category"], "controllers");
        assert_eq!(row["default"], "100");

        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        let mut s = PadMenuScreen::new(&pad(), vec![Row::SpeakerVolume]);
        assert_eq!(s.rows, vec![Row::SpeakerVolume]);
        let label = pf_l10n::get("player_pad_speaker_volume").unwrap().text();
        assert_eq!(s.rows[0].label(), label);
        assert_eq!(s.title(), "DualSense");

        let mut fx = Outbox::default();
        let right = s.menu(MenuEvent::Move(MenuDir::Right), &mut ctx, &mut fx);
        assert!(matches!(right, Some(MenuPulse::Boundary)));
        let ok = s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert!(matches!(ok, Some(MenuPulse::Boundary)));
        assert!(fx.nav.is_none() && fx.cmds.is_empty());

        let left = s.menu(MenuEvent::Move(MenuDir::Left), &mut ctx, &mut fx);
        assert_eq!(left, Some(MenuPulse::Adjust(90)));
        assert_eq!(ctx.settings.pad_speaker_volume(&pad().key), 90);
        assert_eq!(ctx.settings.pads[&pad().key].speaker_volume, Some(90));
        assert_eq!(
            s.announcement(&ctx).unwrap(),
            format!("{label}, {}", percent(90))
        );

        // Down to the floor, where Left is a boundary again.
        for _ in 0..9 {
            s.menu(MenuEvent::Move(MenuDir::Left), &mut ctx, &mut fx);
        }
        assert_eq!(ctx.settings.pad_speaker_volume(&pad().key), 0);
        let left = s.menu(MenuEvent::Move(MenuDir::Left), &mut ctx, &mut fx);
        assert!(matches!(left, Some(MenuPulse::Boundary)));
    }

    /// A press on the drawn track seeks to the nearest step: the ends are 0 and 100 %, the
    /// middle 50. Back at 100 % the pad's entry is gone.
    #[test]
    fn a_press_on_the_track_seeks_the_volume() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        let mut s = PadMenuScreen::new(&pad(), vec![Row::SpeakerVolume]);
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((900, 300)).unwrap();
        let rect = Rect::from_xywh(0.0, 0.0, 900.0, 300.0);
        for _ in 0..30 {
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut ctx);
        }
        let y = f64::from(s.list.row_rect(0).unwrap().center_y());
        let press = |x: f64| Pointer {
            x,
            y,
            kind: crate::pointer::PointerKind::Press,
        };
        let on: Vec<f64> = (0..900)
            .map(f64::from)
            .filter(|x| s.list.on_track(0, press(*x)))
            .collect();
        let (lo, hi) = (on[0], *on.last().unwrap());
        let mut seek = |x: f64| {
            let mut fx = Outbox::default();
            assert!(s.pointer(press(x), &mut ctx, &mut fx));
            assert!(fx.nav.is_none() && fx.cmds.is_empty());
            ctx.settings.pad_speaker_volume(&pad().key)
        };
        assert_eq!(seek(lo), 0);
        assert_eq!(seek((lo + hi) / 2.0), 50);
        assert_eq!(seek(hi), 100);
        assert!(!ctx.settings.pads.contains_key(&pad().key));
    }
}
