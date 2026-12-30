//! What can be done with a controller, one row each at the foot of its column. Identify flashes it,
//! where the platform keeps player numbers. Test runs the live input test where the host can, Rumble
//! pulses its motor where the host holds the device, and Speaker volume sets what this client plays
//! through it. Change order lets every controller press in turn. Turn off disconnects a Bluetooth
//! controller where the console pairs. Forget takes it out of the remembered order, and drops a
//! Bluetooth pairing there too. Design: `controllers-and-players.md` §3.3.

use super::{can_rumble, can_test, in_use, steam_in_front, PadAction, PlayersScreen};
use crate::model::ConsoleCmd;
use crate::screens::{change_order, input_test, Ctx, Outbox, Pairs, Screen};
use crate::view::kit::End;
use crate::view::Hosted;
use pf_client_core::menu_nav::{MenuPulse, PadInfo, PadLink};

/// One step on the volume row, percent.
const VOLUME_STEP: i32 = 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Row {
    Identify,
    Test,
    Rumble,
    SpeakerVolume,
    ChangeOrder,
    TurnOff,
    Forget,
}

impl Row {
    /// `armed`: the next press on Forget forgets. A column has no room for the row's name beside that.
    pub(super) fn label(self, armed: bool) -> &'static str {
        use pf_l10n::console as c;
        match self {
            Row::Identify => c::console_pad_row_identify(),
            Row::Test => c::console_pad_test_controller(),
            Row::Rumble => c::console_pad_rumble(),
            Row::SpeakerVolume => pf_l10n::client::player_pad_speaker_volume(),
            Row::ChangeOrder => c::console_pad_row_change_order(),
            Row::TurnOff => c::console_pad_row_turn_off(),
            Row::Forget if armed => pf_l10n::client::ring_press_again(),
            Row::Forget => c::console_pad_row_forget(),
        }
    }

    /// The label for one who does not see the row.
    pub(super) fn spoken(self, armed: bool) -> &'static str {
        match self {
            Row::Forget if armed => pf_l10n::console::console_pad_forget_armed(),
            _ => self.label(false),
        }
    }

    /// What stands at the row's right: what it is set to, or what OK does where the label does not
    /// say it.
    pub(super) fn value(self, pad: &PadInfo, ctx: &Ctx) -> Option<String> {
        match self {
            Row::Rumble => Some(pf_l10n::console::console_pad_test().into()),
            Row::SpeakerVolume => {
                let volume = ctx.settings.pad_speaker_volume(&pad.key);
                Some(pf_l10n::common::common_percent(volume))
            }
            _ => None,
        }
    }

    pub(super) fn end(self) -> End {
        match self {
            Row::Test | Row::ChangeOrder => End::Opens,
            Row::SpeakerVolume => End::Steps,
            _ => End::None,
        }
    }
}

/// The rows a controller offers here, in order. None where nothing can be done with it.
///
/// Change order needs two controllers in use, no stream on any side of the window, whose game holds
/// the numbers, and no Steam order. Identify and Forget are the player rules' own. Test, Rumble and
/// Speaker volume are the host's and this client's. Turn off is for a Bluetooth controller where the
/// console pairs.
pub(crate) fn rows_for(pad: &PadInfo, ctx: &Ctx) -> Vec<Row> {
    let platform = ctx.device.platform;
    let rules = platform.facts().player_rules;
    // The volume matters only while the setting plays the pad's speaker (`"pad"`).
    let speaker = pad.audio && ctx.settings.pad_speaker == "pad";
    let streams =
        ctx.streaming || (ctx.split).is_some_and(|s| s.sides.iter().any(|f| f.plays.is_some()));
    let orders = rules && !streams && !steam_in_front(ctx.pads) && in_use(ctx.pads) >= 2;
    [
        (Row::Identify, rules),
        (Row::Test, can_test(platform)),
        (Row::Rumble, can_rumble(pad, platform)),
        (Row::SpeakerVolume, speaker),
        (Row::ChangeOrder, orders),
        (Row::TurnOff, rules && unpairs(pad, ctx)),
        (Row::Forget, rules),
    ]
    .into_iter()
    .filter_map(|(row, offered)| offered.then_some(row))
    .collect()
}

/// A controller on Bluetooth that this console can disconnect and unpair.
fn unpairs(pad: &PadInfo, ctx: &Ctx) -> bool {
    pad.link == PadLink::Bluetooth && ctx.device.pairs == Pairs::Here
}

/// `action` on `pad`, named by its id: two controllers of one model share the key.
fn command(action: PadAction, pad: &PadInfo) -> ConsoleCmd {
    ConsoleCmd::PadAction {
        action: action.id().into(),
        pad_key: pad.key.clone(),
        pad: pad.id.clone(),
        to: None,
    }
}

impl PlayersScreen {
    /// OK on the `row` of the controller `pad`, whose name in the tree is `ident`.
    pub(super) fn choose(
        &mut self,
        row: Row,
        pad: &PadInfo,
        ident: String,
        ctx: &Ctx,
        fx: &mut Outbox,
    ) -> MenuPulse {
        let mut asks = |action| fx.cmds.push(command(action, pad));
        match row {
            Row::Identify => asks(PadAction::Identify),
            Row::Rumble => asks(PadAction::Rumble),
            // Its column goes with it, so a notice says how it comes back.
            Row::TurnOff => {
                asks(PadAction::TurnOff);
                fx.toast = Some(pf_l10n::console::console_pad_turn_off_detail().into());
            }
            Row::Forget if self.armed.as_ref() == Some(&ident) => {
                asks(PadAction::Forget);
                self.armed = None;
            }
            // A loss: the first press says what goes, and the second forgets.
            Row::Forget => {
                use pf_l10n::console as c;
                fx.toast = Some(match unpairs(pad, ctx) {
                    true => c::console_pad_forget_paired_detail().into(),
                    false => c::console_pad_forget_detail().into(),
                });
                self.armed = Some(ident);
            }
            // These cover the page, so a search ends with it.
            Row::Test => {
                self.close_add();
                let test = input_test::InputTestScreen::new(&pad.id, pad.pref);
                fx.push(Screen::InputTest(Hosted::of(test)));
            }
            Row::ChangeOrder => {
                self.close_add();
                let order = change_order::ChangeOrderScreen;
                fx.push(Screen::ChangeOrder(Hosted::of(order)));
            }
            Row::SpeakerVolume => return MenuPulse::Boundary,
        }
        MenuPulse::Confirm
    }
}

/// Saves the speaker volume of `pad` `by` steps on, rebased on the store like every write. The pulse has
/// the volume it moved to, or is a refusal at an end. `round`: under 0 it goes on at 100, for a finger,
/// which has one way to press the row.
pub(super) fn step_volume(pad: &PadInfo, by: i32, round: bool, ctx: &mut Ctx) -> MenuPulse {
    let mut moved = false;
    ctx.write(|c| {
        let now = i32::from(c.settings.pad_speaker_volume(&pad.key));
        let to = now + by * VOLUME_STEP;
        let next = if round && to < 0 {
            100
        } else {
            to.clamp(0, 100)
        };
        moved = next != now;
        if moved {
            c.settings.set_pad_speaker_volume(&pad.key, next as u8);
        }
        moved
    });
    match moved {
        true => MenuPulse::Adjust(ctx.settings.pad_speaker_volume(&pad.key)),
        false => MenuPulse::Boundary,
    }
}
