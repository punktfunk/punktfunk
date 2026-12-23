//! Host power actions over the management REST API: `POST
//! https://<host>:<mgmt_port>/api/v1/actions/<id>`, on the same mTLS lane and the same pinned
//! identity `library` fetches the game list with. Host-side from `punktfunk-core` 0.33.0.
//!
//! Empty body, no parameters — the id selects a fixed host-side behaviour. On `202` the host
//! ends every live session with a typed close, waits about a second so the response flushes,
//! then acts, so there is nothing for this client to wait around for.
use pf_client_core::host_actions::ActionInfo;
use pf_client_core::library::agent_within;
use serde::Deserialize;

use crate::services::library::{base_url, classify, get_json, sentence, LibraryError};
use crate::services::store::{self, ExitAction};

/// `GET /api/v1/actions`, each row as the client core reads it.
#[derive(Debug, Deserialize)]
struct ActionList {
    actions: Vec<ActionInfo>,
}

/// Which power actions this pairing may actually invoke on a host, as the host itself reports
/// them.
///
/// Per action rather than one yes/no, because the two flags behind it are per action: a VM
/// that cannot suspend lists sleep unavailable while shutdown stays fine. Availability and
/// permission are folded together — an action refused for either reason is equally unusable,
/// and nothing this client does with the answer needs to tell them apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PowerRights {
    pub sleep: bool,
    pub shutdown: bool,
}

impl PowerRights {
    /// Whether one specific pick would be accepted. [`ExitAction::None`] sends nothing, so it
    /// is always allowed.
    pub fn allows(self, action: ExitAction) -> bool {
        match action {
            ExitAction::None => true,
            ExitAction::Sleep => self.sleep,
            ExitAction::Shutdown => self.shutdown,
        }
    }
}

/// Asks the host which power actions this pairing may invoke, blocking.
///
/// `Ok(PowerRights::default())` — the host answered and offers nothing — is a real answer, not
/// an error: no Host power grant on this pairing, or a platform with no executor. Only a
/// transport failure is `Err`.
pub fn probe_rights(
    addr: &str,
    mgmt_port: u16,
    identity: &(String, String),
    pin: [u8; 32],
) -> Result<PowerRights, LibraryError> {
    match fetch_actions(addr, mgmt_port, identity, pin) {
        Ok(actions) => Ok(rights(&actions)),
        // 401/403 is the host answering and offering us nothing — an access mask with no Host
        // power grant, which is a real answer. Everything else is passed up for the caller to
        // classify: a 404 (host older than the actions route) is not the same as a refusal,
        // and telling someone to widen a grant their host has never heard of is worse than
        // saying nothing.
        Err(LibraryError::NotPaired) => Ok(PowerRights::default()),
        Err(e) => {
            tracing::debug!("power rights probe ({addr}:{mgmt_port}): {}", sentence(&e));
            Err(e)
        }
    }
}

/// What the host's rows let this pairing do: an action counts when the host can run it now
/// (`available`) and this pairing holds its grant ([`ActionInfo::offerable`]).
fn rights(actions: &[ActionInfo]) -> PowerRights {
    let usable = |id: &str| {
        actions
            .iter()
            .any(|a| a.id == id && a.available && a.offerable())
    };
    PowerRights {
        sleep: usable("power.sleep"),
        shutdown: usable("power.shutdown"),
    }
}

fn fetch_actions(
    addr: &str,
    mgmt_port: u16,
    identity: &(String, String),
    pin: [u8; 32],
) -> Result<Vec<ActionInfo>, LibraryError> {
    get_json::<ActionList>(
        addr,
        mgmt_port,
        identity,
        pin,
        "/api/v1/actions",
        crate::services::budget::REQUEST,
    )
    .map(|l| l.actions)
}

/// Invokes one action by id, blocking. `Ok(())` means the host accepted it (202) — not that it
/// ran: the executor is on the other side of a deliberate grace period, and by design the
/// process that would report failure is the one going down.
///
/// The interesting refusals are classified rather than swallowed, because the caller's only
/// user-visible output is a log line: 403 is "this pairing has no Host power grant", 409 is
/// "another device is still streaming", 501 is "this host platform has no executor" (macOS).
pub fn invoke(
    addr: &str,
    mgmt_port: u16,
    identity: &(String, String),
    pin: [u8; 32],
    action_id: &str,
    budget: std::time::Duration,
) -> Result<(), LibraryError> {
    let agent = agent_within(identity, pin, crate::services::budget::limits(budget))?;
    let url = format!("{}/api/v1/actions/{action_id}", base_url(addr, mgmt_port));
    match agent.post(url.as_str()).send_empty() {
        Ok(_) => Ok(()),
        Err(e) => Err(classify(e)),
    }
}

/// The host one exit action goes to, captured while the console's `Service` is still alive.
///
/// Carried rather than looked up at exit time because the two paths that quit the process are
/// on opposite sides of the menu: one still holds the `Service`, and the other (a Quit out of the
/// stream) never returns to the menu at all. The certificates are read when it fires.
#[derive(Clone)]
pub struct ExitPlan {
    pub addr: String,
    pub mgmt_port: u16,
    /// This console's P-256 identity.
    pub identity: (String, String),
    /// The host's P-256 fingerprint, which names its record.
    pub name: [u8; 32],
    /// What to do. Never [`ExitAction::None`] — a plan only exists for a host set to actually
    /// do something, which is what [`ExitAction::action_id`] returning `None` rules out.
    pub action: ExitAction,
}

/// Hand-written so a stray `{:?}` can't put `identity`'s client key PEM in the log.
impl std::fmt::Debug for ExitPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExitPlan")
            .field("addr", &self.addr)
            .field("mgmt_port", &self.mgmt_port)
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

impl ExitPlan {
    /// Sends the action within `budget`. `Ok(())` means accepted (202), not that it ran. The
    /// certificates come from the saved record now, after the stream: a pin a reconnect kept
    /// is the one the host admits.
    fn send_within(&self, budget: std::time::Duration) -> Result<(), LibraryError> {
        let Some(action_id) = self.action.action_id() else {
            return Ok(());
        };
        tracing::info!("power action: {action_id} on {}", self.addr);
        let held = store::load().pq_of(&self.name);
        let (identity, pin) = store::mgmt_certs(&self.identity, self.name, held);
        invoke(&self.addr, self.mgmt_port, identity, pin, action_id, budget)
    }

    /// Fires the action on the way out, blocking for at most one management-API request.
    ///
    /// Best-effort by design: the app is quitting either way, and there is no screen left to
    /// report a failure on — so the outcome goes to the log and nothing else.
    pub fn run(&self) {
        match self.send_within(crate::services::budget::EXIT_ACTION) {
            Ok(()) => tracing::info!("exit action accepted"),
            Err(e) => tracing::warn!("exit action refused: {}", sentence(&e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::budget;
    use crate::services::test_host::{json, TestHost};
    use punktfunk_core::quic::endpoint::generate_identity;
    use std::time::Instant;

    /// An action counts only when the host can run it now and this pairing holds its grant; a
    /// row the host omits counts as neither.
    #[test]
    fn an_action_is_usable_when_available_and_granted() {
        let list: ActionList = serde_json::from_str(
            r#"{"actions": [
                {"id": "power.sleep", "title": "Sleep", "available": false, "permitted": true},
                {"id": "power.shutdown", "title": "Shut down", "available": true, "permitted": true},
                {"id": "power.reboot", "title": "Restart", "available": true, "permitted": true}
            ]}"#,
        )
        .expect("the host's rows decode");
        let got = rights(&list.actions);
        assert_eq!(
            got,
            PowerRights {
                sleep: false,
                shutdown: true
            }
        );
        let ungranted: ActionList = serde_json::from_str(
            r#"{"actions": [{"id": "power.shutdown", "available": true, "permitted": false}]}"#,
        )
        .expect("the host's rows decode");
        assert_eq!(rights(&ungranted.actions), PowerRights::default());
    }

    /// The rows are read with one `GET`. A refusal is a host that offers nothing; a host
    /// without the route, or one whose answer has no rows, is a failure.
    #[test]
    fn the_rights_are_read_from_the_hosts_actions() {
        let me = generate_identity().expect("this console's identity");
        let probe = |status: u16, body: &'static str| {
            let host = TestHost::start(move |_| json(status, body));
            let (identity, pin) = store::mgmt_certs(&me, host.pin, None);
            let rights = probe_rights("127.0.0.1", host.port, identity, pin);
            assert_eq!(host.lines(), ["GET /api/v1/actions"]);
            rights
        };
        let rows = r#"{"actions": [{"id": "power.sleep", "available": true, "permitted": true}]}"#;
        let sleeps = PowerRights {
            sleep: true,
            shutdown: false,
        };
        assert_eq!(probe(200, rows).expect("the rows"), sleeps);
        for refused in [401, 403] {
            let rights = probe(refused, "{}").expect("a refusal is an answer");
            assert_eq!(rights, PowerRights::default());
        }
        assert!(matches!(probe(404, "{}"), Err(LibraryError::Http(404))));
        assert!(matches!(probe(200, "{}"), Err(LibraryError::BadReply(_))));
    }

    fn quitting(host: &TestHost, action: ExitAction) -> ExitPlan {
        ExitPlan {
            addr: "127.0.0.1".into(),
            mgmt_port: host.port,
            identity: generate_identity().expect("this console's identity"),
            name: host.pin,
            action,
        }
    }

    /// The action sent as the app quits is the menu's empty `POST`. No action, no request.
    #[test]
    fn the_exit_action_is_an_empty_post() {
        let host = TestHost::start(|_| json(202, "{}"));
        let plan = quitting(&host, ExitAction::Shutdown);
        plan.send_within(budget::REQUEST).expect("it is accepted");
        let none = quitting(&host, ExitAction::None);
        none.send_within(budget::REQUEST).expect("nothing to send");
        assert_eq!(host.lines(), ["POST /api/v1/actions/power.shutdown"]);
        assert_eq!(host.asked()[0].body, "");
    }

    /// A host that takes the request and says nothing is too slow, not down, and it holds the
    /// quitting app for [`budget::EXIT_ACTION`], far under any other request's limit.
    #[test]
    fn a_silent_host_does_not_hold_the_quitting_app() {
        let host = TestHost::start(|_| Vec::new());
        let plan = quitting(&host, ExitAction::Sleep);
        let slow = plan.send_within(std::time::Duration::from_secs(1));
        assert!(matches!(slow, Err(LibraryError::Timeout(_))), "{slow:?}");
        assert_eq!(host.lines(), ["POST /api/v1/actions/power.sleep"]);
        let started = Instant::now();
        plan.run();
        assert!(started.elapsed() < budget::PROBE);
    }
}
