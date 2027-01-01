//! The device's own power menu, a sheet that Back at the root opens over its page where the device can
//! sleep, restart or shut down: those, sleep together with the host in use, and the way out of the app.
//!
//! Sleep and Exit act on one press. Restart and Shut down arm on the first press and act on the
//! second. A verb the system refuses keeps its row, disabled, with the reason under it.
//!
//! [`PowerMenu`] is the screen's state, and [`PowerMenu::step`] the one place it acts. [`view`] is
//! what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::model::{ConsoleCmd, DeviceAction, DeviceVerb, HostRow};
use crate::screens::home::in_use;
use crate::screens::map::Split;
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::host_actions::known_label;
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::trust::Settings;

mod view;

const HOST_SLEEP: &str = "power.sleep";

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Device(DeviceAction),
    /// The host in use ([`in_use`]), then this device.
    SleepBoth(Box<HostRow>),
    Exit,
}

pub(crate) struct PowerMenu {
    /// As they stood when the menu opened: no row comes or goes under a focused one.
    rows: Vec<Row>,
    /// The verb whose first press is taken.
    armed: Option<DeviceVerb>,
}

pub(crate) enum Msg {
    /// Focus came to a row.
    On(usize),
    /// OK on a row.
    Choose(usize),
    /// Back, or a press outside of the sheet.
    Close,
}

impl PowerMenu {
    pub(crate) fn new(
        actions: Vec<DeviceAction>,
        hosts: &[HostRow],
        settings: &Settings,
        split: Option<&Split>,
    ) -> PowerMenu {
        let host = host_to_sleep(hosts, settings, split);
        let mut rows = Vec::new();
        for action in actions {
            let sleeps = action.verb == DeviceVerb::Sleep && action.refused.is_none();
            rows.push(Row::Device(action));
            if let Some(h) = host.filter(|_| sleeps) {
                rows.push(Row::SleepBoth(Box::new(h.clone())));
            }
        }
        rows.push(Row::Exit);
        PowerMenu { rows, armed: None }
    }
}

/// The host in use, where it is up, is another machine than this one, and lets this device put
/// it to sleep.
fn host_to_sleep<'a>(
    hosts: &'a [HostRow],
    settings: &Settings,
    split: Option<&Split>,
) -> Option<&'a HostRow> {
    let allows = |h: &HostRow| h.actions.iter().any(|a| a.id == HOST_SLEEP && a.available);
    in_use(hosts, settings, split).filter(|h| h.online && !h.local && allows(h))
}

impl ScreenState for PowerMenu {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, _: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let i = match msg {
            Msg::On(i) => {
                let here = |v: &DeviceVerb| matches!(&self.rows[i], Row::Device(a) if a.verb == *v);
                self.armed = self.armed.filter(here);
                return Some(MenuPulse::Move);
            }
            Msg::Choose(i) => i,
            Msg::Close => {
                fx.pop();
                return None;
            }
        };
        let (verb, also_host) = match self.rows.get(i)? {
            Row::Exit => {
                fx.quit = true;
                fx.pop();
                return Some(MenuPulse::Confirm);
            }
            Row::Device(DeviceAction {
                refused: Some(why), ..
            }) => {
                fx.toast = Some(why.clone());
                return Some(MenuPulse::Boundary);
            }
            Row::Device(action) => (action.verb, None),
            Row::SleepBoth(host) => (DeviceVerb::Sleep, Some(host.clone())),
        };
        if verb != DeviceVerb::Sleep && self.armed != Some(verb) {
            self.armed = Some(verb);
            return Some(MenuPulse::Confirm);
        }
        if let Some(h) = &also_host {
            let action = known_label(HOST_SLEEP).unwrap_or_default();
            fx.toast = Some(pf_l10n::client::hostcard_action_asking(action, &h.name));
        }
        fx.cmds.push(ConsoleCmd::DevicePower { verb, also_host });
        fx.pop();
        Some(MenuPulse::Confirm)
    }

    /// The sheet says it.
    fn title(&self) -> String {
        String::new()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_choose()),
            Hint::new(HintKey::Back, pf_l10n::common::common_close()),
        ]
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use tests::actions_for_test;
