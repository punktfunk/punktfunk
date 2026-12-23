//! The host's screens for this device, and the write of a pick
//! (`pf_client_core::display_targets`). A host without the route has no Screen section.
use std::time::Duration;

use pf_client_core::display_targets::{self, Pick, Targets};
use pf_client_core::library::{agent_within, Reply};
use punktfunk_core::quic::endpoint::fingerprint_of_pem;

use crate::services::budget;
use crate::services::library::{host_api, phrase, sentence, LibraryError};

/// The floor between two asks of one host: the client core's rate for the same rows. Each ask
/// is a TLS handshake, and `in_use_by` moves only as devices start and end streams.
pub const REFRESH_FLOOR: Duration = pf_client_core::display_targets::TTL;

/// What this host lets this device stream, as the host sent it. `None` on any miss, never an
/// error.
pub fn fetch(
    addr: &str,
    mgmt_port: u16,
    identity: &(String, String),
    pin: [u8; 32],
) -> Option<Targets> {
    let api = host_api(addr, mgmt_port, identity, pin);
    agent_within(identity, pin, budget::limits(budget::REQUEST))
        .and_then(|https| display_targets::read(&api, &https))
        .inspect_err(|e| tracing::debug!("display targets ({addr}:{mgmt_port}): {e:?}"))
        .ok()
        .flatten()
}

/// Writes a row's pick to the row of `device`, this device's P-256 certificate, which names it
/// on the host whichever certificate the call presents. `Err` is why not, as the tail of a
/// sentence a notice frames.
pub fn put_pick(
    addr: &str,
    mgmt_port: u16,
    device: &str,
    identity: &(String, String),
    pin: [u8; 32],
    pick: &Pick,
) -> Result<(), String> {
    let put = || {
        let device = fingerprint_of_pem(device)
            .map_err(|e| LibraryError::Identity(format!("client cert fingerprint: {e}")))?;
        let api = host_api(addr, mgmt_port, identity, pin);
        let https = agent_within(identity, pin, budget::limits(budget::REQUEST))?;
        display_targets::put_pick(&api, &https, &device, pick, None)
    };
    taken(put().map_err(|e| phrase(&sentence(&e)))?)
}

/// Whether the host took a pick. A refusal reads in the host's own words when it names one
/// (403 `screen_choice_not_granted`), else in this console's for the status.
fn taken(answer: Reply) -> Result<(), String> {
    let said = pf_client_core::host_text::api_error(&String::from_utf8_lossy(&answer.body));
    let refused = |e| phrase(&said.unwrap_or_else(|| sentence(&e)));
    answer.ok().map(drop).map_err(refused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::test_host::{json, reply, TestHost};
    use pf_client_core::display_targets::{DisplayTarget, Role};
    use pf_client_core::trust;
    use punktfunk_core::quic::endpoint::{generate_identity, generate_identity_mldsa87};

    /// What the console reads from a host whose answer is `body`.
    fn answered(body: &'static str) -> Option<Targets> {
        let me = generate_identity().unwrap();
        let host = TestHost::start(move |_| json(200, body));
        fetch("127.0.0.1", host.port, &me, host.pin)
    }

    /// The console gets `may_choose` and `role` as the host sent them; `null` is no section.
    #[test]
    fn the_answer_reaches_the_console_whole() {
        let body = r#"{ "may_choose": false, "host_default": "own", "targets": [{ "id": "own", "label": "Own" }],
            "role": { "yours": "second", "host_default": "main", "offered": ["only", "main", "second", "fourth"] } }"#;
        let t = answered(body).unwrap();
        assert!(!t.may_choose);
        let role = t.role.unwrap();
        assert_eq!(
            (role.yours, role.host_default),
            (Some(Role::Second), Role::Main)
        );
        assert_eq!(role.offered, [Role::Only, Role::Main, Role::Second]);
        let older = answered(r#"{"targets": []}"#).unwrap();
        assert!(
            older.may_choose,
            "a host before the grant lets every device"
        );
        assert!(older.role.is_none());
        assert_eq!(answered("null"), None);
    }

    /// The path and body of the `PUT` that writes `pick` for the certificate `device`.
    fn written(device: &str, pick: &Pick) -> Result<(String, String), String> {
        let me = generate_identity().unwrap();
        let host = TestHost::start(|_| reply(204, "text/plain", ""));
        put_pick("127.0.0.1", host.port, device, &me, host.pin, pick)?;
        let asked = host.asked().remove(0);
        let path = asked.line.strip_prefix("PUT ").expect("a PUT");
        Ok((path.to_string(), asked.body))
    }

    /// A pick writes this device's own row, named by the P-256 certificate: the screen, and a
    /// role's topology beside it. An ML-DSA-87 pair still builds the agent the call goes out on.
    #[test]
    fn a_pick_writes_this_devices_row() {
        let (cert, _) = generate_identity().unwrap();
        let fp = trust::hex(&fingerprint_of_pem(&cert).unwrap());
        let role = Pick {
            screen: DisplayTarget::Own,
            topology: Some("extend".into()),
        };
        let (path, body) = written(&cert, &role).unwrap();
        assert_eq!(path, format!("/api/v1/display/clients/{fp}"));
        assert_eq!(body, r#"{"screen":"own","topology":"extend"}"#);
        let pq = generate_identity_mldsa87().unwrap();
        assert_ne!(
            written(&pq.0, &role).unwrap().0,
            path,
            "the host names no row by it"
        );
        assert!(
            agent_within(&pq, [7; 32], budget::limits(budget::REQUEST)).is_ok(),
            "the ML-DSA-87 pair builds an agent"
        );
        let monitor = Pick {
            screen: DisplayTarget::Monitor("HDMI-A-1".into()),
            topology: None,
        };
        assert_eq!(
            written(&cert, &monitor).unwrap().1,
            r#"{"screen":{"monitor":"HDMI-A-1"}}"#
        );
        let unread = LibraryError::Identity(String::new());
        assert_eq!(written("junk", &monitor), Err(phrase(&sentence(&unread))));
    }

    /// A refusal the host names reads in the host's words, as the tail of a sentence; one it
    /// does not name reads as this lane's.
    #[test]
    fn a_refused_pick_reads_the_hosts_own_words() {
        let refusal = |status, body: &str| {
            let body = body.into();
            taken(Reply { status, body }).expect_err("a refusal")
        };
        let coded =
            r#"{"error": "This device may not pick a screen.", "code": "from_a_newer_host"}"#;
        assert_eq!(refusal(403, coded), "this device may not pick a screen");
        assert_eq!(
            refusal(403, ""),
            phrase(&sentence(&LibraryError::NotPaired))
        );
        assert_eq!(
            refusal(500, "{}"),
            phrase(&sentence(&LibraryError::Http(500)))
        );
    }
}
