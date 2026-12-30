//! The device's own power for the console's power menu: what this session may do to the machine
//! it runs on, and doing the verb a player picked. Everything here blocks: call it from a worker.
//!
//! In a gamescope session Steam's own menu sleeps the device, so the console offers nothing.

use super::stream_port;
use pf_client_core::host_actions;
use pf_console_ui::{ConsoleShared, DeviceAction, DeviceVerb, HostRow};
use pf_power::{Cause, Verb};

/// Who asked, for the Windows event log's record of a restart or a shutdown.
const REASON: &str = "punktfunk-session";

/// Ask the system again and tell the console: a user who signs in or an app that blocks sleep
/// changes the answer.
pub(super) fn refresh(console: &ConsoleShared) {
    let gamescope = pf_client_core::gamescope::under_gamescope();
    let actions = match gamescope {
        true => Vec::new(),
        false => offered(pf_power::probe),
    };
    console.set_device_actions(actions);
}

/// A row for each verb, one the system refuses with the reason. None at all where nothing here
/// can do any: no logind, or no way to reach it.
fn offered(probe: impl Fn(Verb) -> Result<(), Cause>) -> Vec<DeviceAction> {
    let verbs = [DeviceVerb::Sleep, DeviceVerb::Restart, DeviceVerb::ShutDown];
    let answers = verbs.map(|verb| (verb, probe(system(verb)).err()));
    let never = |c: &Option<Cause>| matches!(c, Some(Cause::NotSupported | Cause::NoLogind(_)));
    if answers.iter().all(|(_, cause)| never(cause)) {
        return Vec::new();
    }
    let row = |(verb, cause): (DeviceVerb, Option<Cause>)| DeviceAction {
        verb,
        refused: cause.map(|c| said(&c).into()),
    };
    answers.map(row).into()
}

/// Ask `also_host` to sleep, then do `verb` here whatever it answered. The ask is bounded by the
/// client's request budget, so a host that is gone delays the device by seconds at most.
pub(super) fn run(
    verb: DeviceVerb,
    also_host: Option<&HostRow>,
    identity: &(String, String),
    console: &ConsoleShared,
) {
    if let Some(h) = also_host {
        let (id, port) = ("power.sleep", stream_port(&h.fp_hex));
        let label = host_actions::known_label(id).unwrap_or(id);
        let asked = host_actions::run(
            &h.name,
            &h.addr,
            h.mgmt_port,
            port,
            identity,
            &h.fp_hex,
            id,
            label,
        );
        if let Err(refused) = asked {
            console.set_answer(refused, false);
        }
    }
    tracing::info!(?verb, "device power action");
    if let Err(cause) = pf_power::act(system(verb), REASON) {
        tracing::warn!(?verb, error = %cause, "device power action refused");
        let failed = pf_l10n::client::hostcard_action_failed(verb.label(), said(&cause));
        console.set_answer(failed, false);
    }
}

fn system(verb: DeviceVerb) -> Verb {
    match verb {
        DeviceVerb::Sleep => Verb::Sleep,
        DeviceVerb::Restart => Verb::Reboot,
        DeviceVerb::ShutDown => Verb::Shutdown,
    }
}

/// `cause` for the player. The log has the system's own words.
fn said(cause: &Cause) -> &'static str {
    match cause {
        Cause::NotSupported => pf_l10n::console::console_power_unsupported(),
        Cause::Challenge | Cause::NoLogind(_) | Cause::Other(_) => {
            pf_l10n::console::console_power_refused()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_verb_keeps_its_row_with_the_reason() {
        let rows = offered(|verb| match verb {
            Verb::Sleep => Err(Cause::NotSupported),
            Verb::Reboot => Err(Cause::Challenge),
            Verb::Shutdown => Ok(()),
        });
        let reasons: Vec<_> = rows.iter().map(|r| r.refused.as_deref()).collect();
        let unsupported = pf_l10n::console::console_power_unsupported();
        let refused = pf_l10n::console::console_power_refused();
        assert_eq!(reasons, [Some(unsupported), Some(refused), None]);
    }

    #[test]
    fn a_device_without_power_control_offers_nothing() {
        let no_bus = |_| Err(Cause::NoLogind("no such name".into()));
        assert!(offered(no_bus).is_empty());
        assert!(offered(|_| Err(Cause::NotSupported)).is_empty());
        assert_eq!(offered(|_| Err(Cause::Challenge)).len(), 3);
    }
}
