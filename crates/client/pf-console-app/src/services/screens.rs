//! The host's screens for this device: `GET /api/v1/display/targets` and the write of a pick,
//! on the library's mTLS lane. A host without the route has no Screen section.
use std::time::Duration;

use pf_client_core::display_targets::{Pick, Targets};

use crate::services::library::{
    agent, base_url, classify, get_json, phrase, sentence, LibraryError,
};
use pf_client_core::trust;

/// The floor between two asks of one host: the client core's rate for the same rows. Each ask
/// is a TLS handshake, and `in_use_by` moves only as devices start and end streams.
pub const REFRESH_FLOOR: Duration = pf_client_core::display_targets::TTL;

/// The host's answer as sent, `may_choose` and `role` included; `null` is no answer.
type Answer = Option<Targets>;

/// What this host lets this device stream. `None` on any miss, never an error.
pub fn fetch(addr: &str, mgmt_port: u16, identity: &(String, String), pin: [u8; 32]) -> Answer {
    let path = "/api/v1/display/targets";
    get_json::<Answer>(
        addr,
        mgmt_port,
        identity,
        pin,
        path,
        crate::services::budget::REQUEST,
    )
    .inspect_err(|e| tracing::debug!("display targets ({addr}:{mgmt_port}): {e:?}"))
    .ok()
    .flatten()
}

/// `PUT /api/v1/display/clients/{this device's fingerprint}` with a row's pick. `device` is
/// this device's P-256 certificate, which names its row on the host whichever certificate the
/// call presents. `Err` is why not, as the tail of a sentence a notice frames ([`refusal`]).
pub fn put_pick(
    addr: &str,
    mgmt_port: u16,
    device: &str,
    identity: &(String, String),
    pin: [u8; 32],
    pick: &Pick,
) -> Result<(), String> {
    let (path, body) = pick_request(device, pick).map_err(|e| phrase(&sentence(&e)))?;
    let url = format!("{}{path}", base_url(addr, mgmt_port));
    let mut answer = agent(identity, pin)
        .map_err(|e| phrase(&sentence(&e)))?
        .put(url.as_str())
        .config()
        .http_status_as_error(false)
        .build()
        .header("content-type", "application/json")
        .send(body.as_str())
        .map_err(|e| phrase(&sentence(&classify(e))))?;
    let code = answer.status().as_u16();
    if (200..300).contains(&code) {
        return Ok(());
    }
    let said = answer.body_mut().read_to_string().unwrap_or_default();
    Err(refusal(code, &said))
}

/// Why the host refused a pick, as the tail of a sentence: its own words for a refusal it names
/// (403 `screen_choice_not_granted`), else this lane's for the status.
fn refusal(code: u16, body: &str) -> String {
    pf_client_core::host_text::api_error(body).map_or_else(
        || phrase(&sentence(&classify(ureq::Error::StatusCode(code)))),
        |said| phrase(&said),
    )
}

/// The write's path and body: this device's own row, named by its certificate's fingerprint.
fn pick_request(cert_pem: &str, pick: &Pick) -> Result<(String, String), LibraryError> {
    let device = punktfunk_core::quic::endpoint::fingerprint_of_pem(cert_pem)
        .map_err(|e| LibraryError::Identity(format!("client cert fingerprint: {e}")))?;
    let path = format!("/api/v1/display/clients/{}", trust::hex(&device));
    Ok((path, serde_json::json!(pick).to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::display_targets::{DisplayTarget, Role};

    /// The console gets `may_choose` and `role` as the host sent them; `null` is no section.
    #[test]
    fn the_answer_reaches_the_console_whole() {
        let body = r#"{ "may_choose": false, "host_default": "own", "targets": [{ "id": "own", "label": "Own" }],
            "role": { "yours": "second", "host_default": "main", "offered": ["only", "main", "second", "fourth"] } }"#;
        let t = serde_json::from_str::<Answer>(body).unwrap().unwrap();
        assert!(!t.may_choose);
        let role = t.role.unwrap();
        assert_eq!(
            (role.yours, role.host_default),
            (Some(Role::Second), Role::Main)
        );
        assert_eq!(role.offered, [Role::Only, Role::Main, Role::Second]);
        let older = serde_json::from_str::<Answer>(r#"{"targets": []}"#)
            .unwrap()
            .unwrap();
        assert!(
            older.may_choose,
            "a host before the grant lets every device"
        );
        assert!(older.role.is_none());
        assert_eq!(serde_json::from_str::<Answer>("null").unwrap(), None);
    }

    /// A pick writes this device's own row, named by the P-256 certificate: the screen, and a
    /// role's topology beside it. An ML-DSA-87 pair still builds the agent the call goes out on.
    #[test]
    fn a_pick_writes_this_devices_row() {
        let (cert, _) = punktfunk_core::quic::endpoint::generate_identity().unwrap();
        let fp = trust::hex(&punktfunk_core::quic::endpoint::fingerprint_of_pem(&cert).unwrap());
        let role = Pick {
            screen: DisplayTarget::Own,
            topology: Some("extend".into()),
        };
        let (path, body) = pick_request(&cert, &role).unwrap();
        assert_eq!(path, format!("/api/v1/display/clients/{fp}"));
        assert_eq!(body, r#"{"screen":"own","topology":"extend"}"#);
        let pq = punktfunk_core::quic::endpoint::generate_identity_mldsa87().unwrap();
        assert_ne!(
            pick_request(&pq.0, &role).unwrap().0,
            path,
            "the host names no row by it"
        );
        assert!(
            agent(&pq, [7; 32]).is_ok(),
            "the ML-DSA-87 pair builds an agent"
        );
        let monitor = Pick {
            screen: DisplayTarget::Monitor("HDMI-A-1".into()),
            topology: None,
        };
        assert_eq!(
            pick_request(&cert, &monitor).unwrap().1,
            r#"{"screen":{"monitor":"HDMI-A-1"}}"#
        );
        assert!(matches!(
            pick_request("junk", &monitor),
            Err(LibraryError::Identity(_))
        ));
    }

    /// A refusal the host names reads in the host's words, as the tail of a sentence; one it
    /// does not name reads as this lane's.
    #[test]
    fn a_refused_pick_reads_the_hosts_own_words() {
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
