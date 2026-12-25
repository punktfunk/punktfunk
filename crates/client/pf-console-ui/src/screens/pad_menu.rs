//! A controller's menu, raised by OK or a hold on its Controllers card, its title led by the
//! player's tag. Player steps its number and Identify flashes it, where the platform keeps
//! player numbers. Test runs the live input test where the host can, Rumble pulses its motor
//! where the host holds the device, and Speaker volume sets what this client plays through it.
//! Change order lets every controller press in turn. Turn off disconnects a Bluetooth
//! controller where the console pairs. Forget takes it out of the remembered order, and drops a
//! Bluetooth pairing there too. One row each; Back leaves. Design: `controllers-and-players.md`
//! §3.3.
//!
//! The title band carries the tag, the name and a line of facts. [`view`] is what stands under it.

use crate::glyphs::{button_name, GlyphStyle, Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::screens::players::{
    can_rumble, can_test, card_line, face, steam_in_front, streams_as, told, Face, PadAction,
};
use crate::screens::{Ctx, Outbox, Pairs, Screen, ScreenState};
use crate::view::Hosted;
use crate::widgets::Tag;
use pf_client_core::menu_nav::{MenuPulse, PadInfo, PadLink};
use punktfunk_core::config::GamepadPref;

mod view;

/// One Left or Right on the volume row, percent; a pointer seek lands on a multiple of it.
const VOLUME_STEP: i32 = 10;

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

    fn id(self) -> String {
        format!("{self:?}")
    }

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
    rows: Vec<Row>,
    /// The row that has focus.
    on: Row,
    /// Forget was pressed once and fires on the next press. Focus on another row takes it back.
    armed: bool,
}

/// What was done to a row, each called by its place among the rows.
pub(crate) enum Msg {
    On(usize),
    Choose(usize),
    /// A step to the left (−1) or right (1).
    Step(usize, i32),
    /// A press on the volume's track, this far along it.
    Seek(f32),
}

impl PadMenuScreen {
    /// `rows` is not empty: a card with no row to offer has no menu.
    pub(crate) fn new(pad: &PadInfo, rows: Vec<Row>) -> PadMenuScreen {
        PadMenuScreen {
            name: pad.name.clone(),
            key: pad.key.clone(),
            id: pad.id.clone(),
            style: GlyphStyle::from_pref(Some(pad.pref)),
            link: pad.link,
            pref: pad.pref,
            on: rows[0],
            rows,
            armed: false,
        }
    }

    /// What the focused row does, under the card.
    pub(crate) fn note(&self, ctx: &Ctx) -> String {
        self.on.detail(self.style, unpairs(self.link, ctx))
    }

    fn command(&self, action: PadAction, to: Option<u8>) -> ConsoleCmd {
        ConsoleCmd::PadAction {
            action: action.id().to_string(),
            pad_key: self.key.clone(),
            pad: self.id.clone(),
            to,
        }
    }

    /// This controller's number in the pad list as it is now.
    fn number(&self, ctx: &Ctx) -> Option<u8> {
        ctx.pads.iter().find(|p| p.id == self.id)?.number
    }

    /// One Left or Right on the Player row: ask for the number beside this one. The rules swap
    /// it with whoever holds it, and the row shows the new number from the next pad list. The pulse
    /// says how far along the numbers that is.
    fn renumber(&self, dir: i32, ctx: &Ctx, fx: &mut Outbox) -> MenuPulse {
        let top = ctx.pads.iter().filter(|p| p.number.is_some()).count() as i32;
        let to = (self.number(ctx))
            .map(|n| i32::from(n) + dir)
            .filter(|n| (1..=top).contains(n));
        let Some(to) = to else {
            return MenuPulse::Boundary;
        };
        fx.cmds.push(self.command(PadAction::Step, Some(to as u8)));
        MenuPulse::Adjust((100 * (to - 1) / (top - 1).max(1)) as u8)
    }

    /// Saves this pad's speaker volume as `f` maps the stored one, rebased on the store like
    /// every write. The pulse has the volume it moved to, or is a refusal where that is what it was.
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

    fn choose(&mut self, row: Row, fx: &mut Outbox) -> MenuPulse {
        match row {
            // These two in place of this menu, so that Back returns to the cards: from the test, and
            // from an order whose numbers this menu no longer shows.
            Row::Test => {
                let test = super::input_test::InputTestScreen::new(&self.id, self.pref);
                fx.replace(Screen::InputTest(Hosted::of(test)));
            }
            Row::ChangeOrder => {
                let order = crate::view::Hosted::of(super::change_order::ChangeOrderScreen);
                fx.replace(Screen::ChangeOrder(order));
            }
            Row::Rumble => fx.cmds.push(self.command(PadAction::Rumble, None)),
            Row::Identify => fx.cmds.push(self.command(PadAction::Identify, None)),
            Row::TurnOff => fx.cmds.push(self.command(PadAction::TurnOff, None)),
            // A loss: the first press arms, the second forgets and leaves.
            Row::Forget if !self.armed => self.armed = true,
            Row::Forget => {
                fx.cmds.push(self.command(PadAction::Forget, None));
                fx.pop();
            }
            Row::Player | Row::SpeakerVolume => return MenuPulse::Boundary,
        }
        MenuPulse::Confirm
    }
}

impl ScreenState for PadMenuScreen {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        Some(match msg {
            Msg::On(i) => {
                self.on = self.rows[i];
                self.armed &= self.on == Row::Forget;
                MenuPulse::Move
            }
            Msg::Choose(i) => self.choose(self.rows[i], fx),
            Msg::Step(i, by) => match self.rows[i] {
                Row::Player => self.renumber(by, ctx, fx),
                Row::SpeakerVolume => self.set_volume(ctx, |v| v + by * VOLUME_STEP),
                // A row runs or it does not.
                _ => MenuPulse::Boundary,
            },
            Msg::Seek(to) => {
                let steps = (f64::from(to) * 100.0 / f64::from(VOLUME_STEP)).round() as i32;
                self.set_volume(ctx, |_| steps * VOLUME_STEP)
            }
        })
    }

    /// A row says its label and what it is set to. Change order says what OK does, and Player its
    /// label alone while the controller has no number.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let label = self.on.label();
        match self.on {
            Row::ChangeOrder => Some(format!("{label}, {}", self.on.verb())),
            Row::Player if self.number(ctx).is_none() => Some(label.into()),
            _ => None,
        }
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        let key = match self.on {
            Row::SpeakerVolume | Row::Player => HintKey::Adjust,
            _ => HintKey::Confirm,
        };
        vec![
            Hint::new(key, self.on.verb()),
            Hint::new(HintKey::Back, pf_l10n::common::common_back()),
        ]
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
}

#[cfg(test)]
mod tests;
