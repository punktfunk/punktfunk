//! "Not showing?": what makes a controller show up that the device does not see yet, one row
//! each, as [`crate::screens::Device::pad_rows`] lists them. Reached from the Controllers tab's
//! last card.
//!
//! A grant row asks the host through [`ConsoleCmd::PadAction`]. The Steam Controller switch is
//! the settings row of the same stored value, edited in place. With it on and Bluetooth access
//! refused, its line says so, and a handheld gains a row into the Settings app.
//!
//! [`Grants`] is the screen's state, and [`Grants::step`] the one place it acts. [`view`] is what
//! it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::screens::players::{PadAction, PadRow, Text, PASSTHROUGH};
use crate::screens::settings::rows::{self, RowId};
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::menu_nav::MenuPulse;
use std::borrow::Cow;

mod view;

#[derive(Default)]
pub(crate) struct Grants {
    /// The row that has focus, once the list has said which.
    on: Option<PadRow>,
}

pub(crate) enum Msg {
    /// Focus came to a row.
    On(usize),
    /// OK on a row: a grant runs, the switch flips.
    Pick(usize),
    /// Left (−1) or right (1) on a row. Only the switch steps.
    Step(usize, i32),
}

/// The switch is on and Bluetooth access is refused, so it reveals nothing.
fn refused(ctx: &Ctx) -> bool {
    ctx.bluetooth_off && rows::sc2_on(ctx.settings)
}

/// The device's rows. The Settings app's only where [`PadRow::AppSettings`] says.
fn pad_rows(ctx: &Ctx) -> Vec<PadRow> {
    let into_settings = refused(ctx) && ctx.device.screen.is_some();
    (ctx.device.pad_rows().iter().copied())
        .filter(|r| *r != PadRow::AppSettings || into_settings)
        .collect()
}

impl Grants {
    /// The row that has focus: the first one until the list has said, and where it is gone.
    fn focused(&self, ctx: &Ctx) -> Option<PadRow> {
        let all = pad_rows(ctx);
        let on = self.on.filter(|on| all.contains(on));
        on.or(all.first().copied())
    }
}

/// A grant row's label and verb.
fn grant_text(action: PadAction) -> (Text, Text) {
    (PASSTHROUGH.iter())
        .find(|(a, ..)| *a == action)
        .map_or((|| "", || ""), |(_, label, verb)| (*label, *verb))
}

/// A step on the switch, or past its last choice with `wrap`.
fn switch(by: i32, wrap: bool, ctx: &mut Ctx) -> MenuPulse {
    match ctx.write(|c| rows::adjust(RowId::Sc2Passthrough, by, wrap, c)) {
        true => rows::step_cue(RowId::Sc2Passthrough, ctx),
        false => MenuPulse::Boundary,
    }
}

impl ScreenState for Grants {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let all = pad_rows(ctx);
        let action = match msg {
            Msg::On(i) => {
                self.on = all.get(i).copied();
                return Some(MenuPulse::Move);
            }
            Msg::Step(i, by) => {
                return Some(match *all.get(i)? {
                    PadRow::Sc2Switch => switch(by, false, ctx),
                    _ => MenuPulse::Boundary,
                });
            }
            Msg::Pick(i) => match *all.get(i)? {
                PadRow::Sc2Switch => return Some(switch(1, true, ctx)),
                PadRow::Grant(action) => action,
                PadRow::AppSettings => PadAction::AppSettings,
            },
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

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        let done = Hint::new(HintKey::Back, pf_l10n::common::common_done());
        let first = match self.focused(ctx) {
            Some(PadRow::Grant(action)) => Hint::new(HintKey::Confirm, (grant_text(action).1)()),
            Some(PadRow::Sc2Switch) => Hint::new(HintKey::Adjust, pf_l10n::common::common_adjust()),
            Some(PadRow::AppSettings) => {
                Hint::new(HintKey::Confirm, pf_l10n::common::common_open())
            }
            None => return vec![done],
        };
        vec![first, done]
    }

    /// Why the focused row exists. The switch's line says when access is refused.
    fn foot(&self, ctx: &Ctx) -> Option<Cow<'static, str>> {
        Some(match self.focused(ctx)? {
            PadRow::Grant(action) => detail(action).into(),
            PadRow::Sc2Switch | PadRow::AppSettings if refused(ctx) => {
                pf_l10n::client::pad_bluetooth_access_off().into()
            }
            PadRow::Sc2Switch | PadRow::AppSettings => rows::detail(RowId::Sc2Passthrough, ctx),
        })
    }
}

fn detail(action: PadAction) -> &'static str {
    use pf_l10n::console as c;
    match action {
        PadAction::Sc2Bluetooth => pf_l10n::client::pad_sc2_bluetooth_detail(),
        PadAction::Sc2Usb => c::console_pad_sc2_usb_detail(),
        PadAction::DsUsb => c::console_pad_ds_usb_detail(),
        PadAction::DsHaptics => c::console_pad_ds_haptics_detail(),
        // Not rows here: pads carry rumble and their own menu the player actions; the Settings
        // app's row has its own line.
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
    use crate::store::SettingsStore;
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

    /// An iPad, as its console hands it: Apple, with a handheld screen.
    fn ipad() -> Device {
        Device {
            platform: Platform::Apple,
            screen: Some(crate::shell::DeviceScreen {
                full: (2732, 2048),
                safe: (2732, 2048),
            }),
            ..Device::test()
        }
    }

    /// How many rows are drawn.
    fn drawn(bed: &mut Testbed<Hosted<Grants>>) -> usize {
        bed.frames(1);
        let tree = bed.screen.tree();
        (0..).take_while(|i| tree.target_rect(*i).is_some()).count()
    }

    fn rows_of(bed: &mut Testbed<Hosted<Grants>>) -> Vec<PadRow> {
        let rows = bed.with(|_, ctx, _| pad_rows(ctx));
        assert_eq!(drawn(bed), rows.len());
        rows
    }

    fn foot(bed: &mut Testbed<Hosted<Grants>>) -> Option<Cow<'static, str>> {
        bed.with(|s, ctx, _| s.foot(ctx))
    }

    /// Android shows its four grants, Apple its one switch. OK on the switch writes the stored
    /// value. With access refused its line says so and a row into the Settings app joins it.
    #[test]
    fn the_screen_holds_the_devices_rows() {
        let rows = rows_of(&mut bed(android()));
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|r| matches!(r, PadRow::Grant(_))));

        let mut bed = bed(ipad());
        rows::set_extra_bool(&mut bed.settings, rows::device_keys::SC2, false);
        bed.store.set(bed.settings.clone());
        assert_eq!(rows_of(&mut bed), vec![PadRow::Sc2Switch]);
        let said = bed.spoken();
        assert_eq!(said.as_deref(), Some("Steam Controller 2 passthrough, Off"));
        bed.pad(MenuEvent::Confirm);
        assert!(bed.fx.cmds.is_empty(), "a switch asks the host nothing");
        assert!(rows::sc2_on(&bed.store.load()), "OK turns it on, saved");
        let hint = pf_l10n::client::player_sc2_capture_hint();
        assert_eq!(foot(&mut bed).as_deref(), Some(hint));

        bed.bluetooth_off = true;
        let both = vec![PadRow::Sc2Switch, PadRow::AppSettings];
        assert_eq!(rows_of(&mut bed), both);
        let off = pf_l10n::client::pad_bluetooth_access_off();
        assert_eq!(foot(&mut bed).as_deref(), Some(off));
        bed.go(MenuDir::Down);
        bed.pad(MenuEvent::Confirm);
        assert_eq!(bed.fx.cmds, asks("app_settings"));

        // Access is back, and the row that had focus is gone.
        bed.bluetooth_off = false;
        assert_eq!(rows_of(&mut bed), vec![PadRow::Sc2Switch]);
        assert_eq!(bed.hints(), [HintKey::Adjust, HintKey::Back]);
        assert_eq!(foot(&mut bed).as_deref(), Some(hint));

        // An Apple TV says the same and has no Settings app to open.
        bed.bluetooth_off = true;
        (bed.device.screen, bed.device.tv) = (None, true);
        assert_eq!(rows_of(&mut bed), vec![PadRow::Sc2Switch]);
    }
    /// Rows arrive, focus steps, the switch swaps its value, and a row comes and goes.
    #[test]
    fn it_moves_by_the_rules() {
        let steps: &[fn(&mut Testbed<Hosted<Grants>>)] = &[
            |bed| _ = bed.go(MenuDir::Down),
            |bed| _ = bed.go(MenuDir::Right),
            |bed| bed.bluetooth_off = true,
            |bed| _ = bed.go(MenuDir::Down),
            |bed| bed.bluetooth_off = false,
        ];
        Testbed::walk(|| bed(ipad()), 250, steps);
        Testbed::walk(|| bed(android()), 60, &steps[..2]);
    }
}
