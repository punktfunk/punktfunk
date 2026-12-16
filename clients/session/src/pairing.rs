//! The console's Bluetooth: the Add card's search and pairs, and Turn off and Forget on a
//! Bluetooth controller. [`pf_bluetooth`] does the work; this maps its snapshot to what the
//! console draws and its commands to the console's pad actions.
//!
//! A found controller is named by a token, a controller in use by its serial, which is its
//! address: neither the address nor a name for it reaches a log line.

use pf_bluetooth::{Adapter, Bluetooth, DeviceId, Family, PairStep, Snapshot};
use pf_client_core::gamepad::LinkAction;
use pf_console_ui::{BluetoothView, BtAdapter, BtStep, ConsoleShared, FoundPad, Pairs};
use punktfunk_core::config::GamepadPref;
use std::time::{Duration, Instant};

/// How long after the last renewal the search still counts as running: the adapter ends it 5 s
/// after the last one.
const SEARCH_LINGERS: Duration = Duration::from_secs(5);

/// Where this session pairs a controller. Steam owns Bluetooth in Game Mode, and Windows pairs
/// in its own settings until it has a backend.
pub(crate) fn pairs() -> Pairs {
    if !cfg!(target_os = "linux") {
        Pairs::Elsewhere
    } else if pf_client_core::gamescope::under_gamescope() {
        Pairs::Steam
    } else {
        Pairs::Here
    }
}

/// The controller the last pair asked for, kept to name it when the pair fails.
struct Asked {
    id: DeviceId,
    name: String,
}

pub(crate) struct Pairing {
    bt: Bluetooth,
    /// The console renewed the search at this instant, while it still counts.
    searching: Option<Instant>,
    asked: Option<Asked>,
    /// The console holds the report of an adapter nobody has asked anything of since.
    settled: bool,
}

impl Pairing {
    pub(crate) fn start() -> Pairing {
        Pairing {
            bt: Bluetooth::start(),
            searching: None,
            asked: None,
            settled: false,
        }
    }

    /// The hook for [`pf_client_core::gamepad::GamepadService::on_link_action`]: Turn off and
    /// Forget on the controller whose serial the gamepad worker hands over.
    pub(crate) fn link_hook(&self) -> pf_client_core::gamepad::LinkHook {
        let bt = self.bt.clone();
        Box::new(move |what, serial| {
            let Some(id) = DeviceId::from_address(serial) else {
                tracing::debug!("controller serial is no Bluetooth address");
                return;
            };
            match what {
                LinkAction::TurnOff => bt.turn_off(id),
                LinkAction::Forget => bt.forget(id),
            }
        })
    }

    /// The console's search and pair actions. `false` for any other action.
    pub(crate) fn handle(&mut self, action: &str, pad: &str) -> bool {
        match action {
            "scan" => {
                self.searching = Some(Instant::now());
                self.bt.scan(true);
            }
            "scan_stop" => {
                self.searching = None;
                self.bt.scan(false);
            }
            "power_on" => self.bt.power_on(),
            "pair" => {
                let id = DeviceId::from_token(pad);
                let found =
                    id.and_then(|id| self.bt.snapshot().found.into_iter().find(|f| f.id == id));
                if let (Some(id), Some(found)) = (id, found) {
                    self.asked = Some(Asked {
                        id,
                        name: found.name,
                    });
                    self.bt.pair(id);
                }
            }
            _ => return false,
        }
        self.settled = false;
        true
    }

    /// Whether the service should look again soon: a search runs or a pair is under way.
    pub(crate) fn active(&self) -> bool {
        self.asked.is_some() || self.searching.is_some_and(|t| t.elapsed() < SEARCH_LINGERS)
    }

    /// Publishes what the adapter reports, while a search or a pair runs and once after.
    /// Returns the notice for a pair that failed, once.
    pub(crate) fn publish(&mut self, console: &ConsoleShared) -> Option<String> {
        if (self.searching).is_some_and(|t| t.elapsed() >= SEARCH_LINGERS) {
            self.searching = None;
        }
        if self.settled && !self.active() {
            return None;
        }
        self.settled = !self.active();
        let snap = self.bt.snapshot();
        let mut said = view(&snap);
        // A search the console has ended may still show for a moment in the adapter's report.
        if self.searching.is_none() {
            said.found.clear();
            if said.adapter == BtAdapter::Searching {
                said.adapter = BtAdapter::On;
            }
        }
        console.set_bluetooth(said);
        let pair = snap.pair?;
        let asked = self.asked.as_ref().filter(|a| a.id == pair.id)?;
        match pair.step {
            PairStep::Failed => {
                let said = pf_l10n::console::console_pad_add_failed(&asked.name);
                self.asked = None;
                Some(said)
            }
            PairStep::Done => {
                self.asked = None;
                None
            }
            PairStep::Pairing | PairStep::Connecting => None,
        }
    }
}

/// What the console draws of `snap`.
fn view(snap: &Snapshot) -> BluetoothView {
    BluetoothView {
        adapter: match snap.adapter {
            Adapter::NoAdapter => BtAdapter::NoAdapter,
            Adapter::Off => BtAdapter::Off,
            Adapter::NoSandboxName => BtAdapter::Blocked,
            Adapter::Searching => BtAdapter::Searching,
            Adapter::On | Adapter::Unsupported => BtAdapter::On,
        },
        found: (snap.found.iter())
            .map(|f| FoundPad {
                id: f.id.token(),
                name: f.name.clone(),
                pref: match f.family {
                    Family::PlayStation => GamepadPref::DualSense,
                    Family::Xbox => GamepadPref::XboxOne,
                    Family::Nintendo => GamepadPref::SwitchPro,
                    Family::Other => GamepadPref::Auto,
                },
            })
            .collect(),
        pair: snap.pair.map(|p| {
            let step = match p.step {
                PairStep::Pairing => BtStep::Pairing,
                PairStep::Connecting => BtStep::Connecting,
                PairStep::Done => BtStep::Done,
                PairStep::Failed => BtStep::Failed,
            };
            (p.id.token(), step)
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_bluetooth::{Found, Pair};

    /// A controller is offered under its token, a pair keeps the token, and the adapter's own
    /// states keep their names. No field carries an address.
    #[test]
    fn a_snapshot_reads_as_tokens_and_the_adapters_states() {
        let id = DeviceId::from_address("0A:0B:0C:0D:0E:0F").unwrap();
        let snap = Snapshot {
            adapter: Adapter::NoSandboxName,
            found: vec![Found {
                id,
                name: "Pro Controller".into(),
                family: Family::Nintendo,
            }],
            pair: Some(Pair {
                id,
                step: PairStep::Connecting,
            }),
        };
        let v = view(&snap);
        assert_eq!(v.adapter, BtAdapter::Blocked);
        assert_eq!(v.found.len(), 1);
        assert_eq!(v.found[0].id, id.token());
        assert_eq!(v.found[0].pref, GamepadPref::SwitchPro);
        assert_eq!(v.pair, Some((id.token(), BtStep::Connecting)));
        assert!(!format!("{v:?}").to_ascii_lowercase().contains("0a:0b"));
    }

    /// A pair for a token that no found controller carries asks for nothing, and an action
    /// that is not the console's search is left to the pads.
    #[test]
    fn a_stray_token_asks_for_nothing() {
        let mut p = Pairing::start();
        assert!(p.handle("pair", "not a token"));
        assert!(p.asked.is_none());
        assert!(!p.handle("step", "7") && !p.handle("turn_off", "7"));
        assert!(p.handle("scan", "") && p.active());
        assert!(p.handle("scan_stop", "") && !p.active());
    }
}
