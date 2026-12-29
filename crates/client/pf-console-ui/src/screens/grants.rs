//! "Not showing?": what makes a controller show up that the device does not see yet, one row
//! for each of [`PASSTHROUGH`]. Reached from the Controllers tab's last card on Android. A row
//! asks the host through [`ConsoleCmd::PadAction`].
//!
//! [`Grants`] is the screen's state, and [`Grants::step`] the one place it acts. [`view`] is what
//! it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::screens::players::{PadAction, PASSTHROUGH};
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::menu_nav::MenuPulse;
use std::borrow::Cow;

mod view;

#[derive(Default)]
pub(crate) struct Grants {
    /// The row that has focus.
    on: usize,
}

pub(crate) enum Msg {
    /// Focus came to a row.
    On(usize),
    /// OK on a row: the grant runs.
    Pick(usize),
}

impl ScreenState for Grants {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, _: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let action = match msg {
            Msg::On(i) => {
                self.on = i;
                return Some(MenuPulse::Move);
            }
            Msg::Pick(i) => PASSTHROUGH.get(i)?.0,
        };
        // Empty key: the device is not an input device yet (SC2 keyboard/mouse mode).
        fx.cmds.push(ConsoleCmd::PadAction {
            action: action.id().to_string(),
            pad_key: String::new(),
            pad: String::new(),
            to: None,
        });
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        pf_l10n::console::console_pad_access_title().into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        let done = Hint::new(HintKey::Back, pf_l10n::common::common_done());
        let verb = PASSTHROUGH.get(self.on).map(|(.., verb)| verb());
        (verb.map(|v| Hint::new(HintKey::Confirm, v)).into_iter())
            .chain([done])
            .collect()
    }

    /// Why the focused row exists.
    fn foot(&self, _: &Ctx) -> Option<Cow<'static, str>> {
        Some(detail(PASSTHROUGH.get(self.on)?.0).into())
    }
}

fn detail(action: PadAction) -> &'static str {
    use pf_l10n::console as c;
    match action {
        PadAction::Sc2Bluetooth => pf_l10n::client::pad_sc2_bluetooth_detail(),
        PadAction::Sc2Usb => c::console_pad_sc2_usb_detail(),
        PadAction::DsUsb => c::console_pad_ds_usb_detail(),
        PadAction::DsHaptics => c::console_pad_ds_haptics_detail(),
        // Not rows here: a controller's own menu, the board and its cards carry these.
        PadAction::Rumble
        | PadAction::AppSettings
        | PadAction::Step
        | PadAction::Identify
        | PadAction::Forget
        | PadAction::TurnOff
        | PadAction::OrderStart
        | PadAction::OrderDone
        | PadAction::OrderBack
        | PadAction::Scan
        | PadAction::ScanStop
        | PadAction::Pair
        | PadAction::PowerOn
        | PadAction::BluetoothSettings => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ConsoleCmd;
    use crate::platform::Platform;
    use crate::screens::{Device, Nav, ScreenView};
    use crate::testbed::Testbed;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};

    fn bed(device: Device) -> Testbed<Hosted<Grants>> {
        let mut bed = Testbed::new(Hosted::of(Grants::default()), &[]);
        bed.device = device;
        bed
    }

    fn android() -> Device {
        Device {
            platform: Platform::Android,
            ..Device::test()
        }
    }

    /// The host is asked for `action`, of no pad.
    fn asks(action: &str) -> Vec<ConsoleCmd> {
        vec![ConsoleCmd::PadAction {
            action: action.into(),
            pad_key: String::new(),
            pad: String::new(),
            to: None,
        }]
    }

    #[test]
    fn ok_on_a_row_asks_the_host_for_that_grant() {
        let mut bed = bed(android());
        bed.go(MenuDir::Down);
        bed.pad(MenuEvent::Confirm);
        assert_eq!(bed.fx.cmds, asks("sc2_usb"));
        let said = bed.spoken();
        assert_eq!(said.as_deref(), Some("Steam Controller 2 over USB, Grant"));
        bed.fx = Outbox::default();
        bed.pad(MenuEvent::Back);
        assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
    }

    /// Every row is drawn, and focus on it says why it exists.
    #[test]
    fn each_row_says_why_it_exists() {
        let mut bed = bed(android());
        bed.frames(1);
        let drawn = {
            let tree = bed.screen.tree();
            (0..).take_while(|i| tree.target_rect(*i).is_some()).count()
        };
        assert_eq!(drawn, PASSTHROUGH.len());
        for (action, ..) in PASSTHROUGH {
            let foot = bed.with(|s, ctx, _| s.foot(ctx));
            assert_eq!(foot.as_deref(), Some(detail(action)));
            assert!(!detail(action).is_empty());
            bed.go(MenuDir::Down);
        }
    }

    /// Rows arrive and focus steps.
    #[test]
    fn it_moves_by_the_rules() {
        let steps: &[fn(&mut Testbed<Hosted<Grants>>)] = &[
            |bed| _ = bed.go(MenuDir::Down),
            |bed| _ = bed.go(MenuDir::Right),
        ];
        Testbed::walk(|| bed(android()), 60, steps);
    }
}
