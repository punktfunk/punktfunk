//! Client half of host power actions (`design/host-actions.md`): list what the paired
//! host offers this device, then invoke one by id.
//!
//! Same mTLS lane as [`crate::library`]: device identity, fingerprint pin, `mgmt_port`.
//! [`ActionInfo::permitted`] is the host's grant for this device; ungranted rows are
//! omitted rather than offered as a 403. Both calls work out of session so a host tile
//! can sleep the box without a stream.

use serde::Deserialize;

/// One row from `GET /api/v1/actions` for this device.
///
/// Unknown ids are expected: render [`Self::title`] verbatim so a later host can add
/// actions without a client release.
#[derive(Clone, Debug, Deserialize)]
pub struct ActionInfo {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub group: String,
    /// Confirm first: the action drops host state (reboot, shutdown).
    #[serde(default)]
    pub danger: bool,
    /// Host can run it now. False for no-suspend, a foreign inhibitor, missing group.
    #[serde(default)]
    pub available: bool,
    /// Why `available` is false; shown on a disabled row, never used to hide it. The host's
    /// English until [`Self::worded`] puts this app's wording of [`Self::unavailable_code`] here.
    #[serde(default)]
    pub unavailable_reason: Option<String>,
    /// The host message of `unavailable_reason`, `apierr_<code>`. Absent when the reason is the
    /// system's own words, and from a host that predates it.
    #[serde(default)]
    pub unavailable_code: Option<String>,
    /// Host-power grant for this device. False hides the row ([`Self::offerable`]).
    #[serde(default)]
    pub permitted: bool,
}

impl ActionInfo {
    /// Ungranted rows are omitted. Granted-but-unavailable rows stay, disabled, with [`Self::unavailable_reason`].
    pub fn offerable(&self) -> bool {
        self.permitted
    }

    /// Local wording for known ids; [`Self::title`] for anything else so a new host action still shows.
    pub fn label(&self) -> &str {
        known_label(&self.id).unwrap_or(&self.title)
    }

    /// The row with its unavailable reason in this app's language when the host named the
    /// message; the host's English stands for a code this build does not know.
    pub fn worded(mut self) -> Self {
        if let Some(code) = &self.unavailable_code {
            let english = self.unavailable_reason.as_deref().unwrap_or_default();
            let said = crate::host_text::word_code(code, &[], english);
            self.unavailable_reason = Some(said).filter(|s| !s.is_empty());
        }
        self
    }
}

/// This app's wording of a built-in action id; `None` for an id this build does not know.
pub fn known_label(id: &str) -> Option<&'static str> {
    Some(match id {
        "power.sleep" => pf_l10n::host::host_power_sleep(),
        "power.reboot" => pf_l10n::host::host_power_reboot(),
        "power.shutdown" => pf_l10n::host::host_power_shutdown(),
        "host.restart" => pf_l10n::host::host_power_restart_service(),
        "host.update" => pf_l10n::host::hostaction_update(),
        "display.next" => pf_l10n::host::hostaction_display_next(),
        "display.release" => pf_l10n::host::hostaction_display_release(),
        _ => return None,
    })
}

/// What running the [`ActionInfo::danger`] action `id` on `host` loses, for a dialog that asks first.
pub fn confirm_body(id: &str, host: &str) -> String {
    match id {
        "display.release" => pf_l10n::host::hostaction_display_release_confirm_body().to_string(),
        _ => pf_l10n::client::hostcard_action_confirm_body(host),
    }
}

/// `GET /api/v1/actions` on the caller's agent, each row as the host sent it. An answer without
/// rows is a bad reply.
#[cfg(fetch)]
pub fn list(
    api: &crate::library::HostApi,
    https: &ureq::Agent,
) -> Result<Vec<ActionInfo>, crate::library::LibraryError> {
    #[derive(Deserialize)]
    struct ActionList {
        actions: Vec<ActionInfo>,
    }
    let listed = api.get_json::<ActionList>(https, "/api/v1/actions")?;
    Ok(listed.actions)
}

/// [`list`], worded. Empty on any miss, never an error — same contract as [`crate::library::fetch_running`].
///
/// An older host has no such route. A missing menu row is cheaper than failing the host card.
#[cfg(fetch)]
pub fn fetch_actions(
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
) -> Vec<ActionInfo> {
    let api = crate::library::HostApi::new(addr, mgmt_port, stream_port, identity, pin);
    let rows = api.agent().and_then(|https| list(&api, &https));
    rows.unwrap_or_default()
        .into_iter()
        .map(ActionInfo::worded)
        .collect()
}

/// `POST /api/v1/actions/{id}` with an empty body, on the caller's agent. A 202 is the host
/// taking it: the host then ends every session and acts at least 1 s later, up to about 11 s
/// while seats and displays drain.
#[cfg(fetch)]
pub fn request(
    api: &crate::library::HostApi,
    https: &ureq::Agent,
    action_id: &str,
) -> Result<crate::library::Reply, crate::library::LibraryError> {
    // Empty body: no request field reaches the privileged path. Do not percent-encode; ids are `[a-z.]`.
    let path = format!("/api/v1/actions/{action_id}");
    api.call(https, "POST", &path, None)
}

/// [`request`], where any 2xx is `Ok(())` and any other status, 401 and 403 included, is
/// [`crate::library::LibraryError::Http`].
#[cfg(fetch)]
pub fn invoke(
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    pin: Option<[u8; 32]>,
    action_id: &str,
) -> Result<(), crate::library::LibraryError> {
    use crate::library::{HostApi, LibraryError};
    let api = HostApi::new(addr, mgmt_port, stream_port, identity, pin);
    match request(&api, &api.agent()?, action_id)?.status {
        200..=299 => Ok(()),
        code => Err(LibraryError::Http(code)),
    }
}

/// [`invoke`] after the cached rows go: whatever the host said about itself is about to be
/// wrong. A 202 is the last word, so there is nothing to poll.
#[cfg(fetch)]
pub fn attempt(
    host_name: &str,
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    fp_hex: &str,
    action_id: &str,
) -> Result<(), crate::library::LibraryError> {
    invalidate(fp_hex);
    let pin = crate::trust::parse_hex32(fp_hex);
    let done = invoke(addr, mgmt_port, stream_port, identity, pin, action_id);
    match &done {
        Ok(()) => tracing::info!(host = %host_name, action = %action_id, "host action accepted"),
        Err(e) => {
            tracing::warn!(host = %host_name, action = %action_id, error = %e, "host action refused");
        }
    }
    done
}

/// [`attempt`] with the sentence every shell shows, in `Ok` or `Err` by outcome.
#[cfg(fetch)]
#[allow(clippy::too_many_arguments)]
pub fn run(
    host_name: &str,
    addr: &str,
    mgmt_port: u16,
    stream_port: u16,
    identity: &(String, String),
    fp_hex: &str,
    action_id: &str,
    label: &str,
) -> Result<String, String> {
    match attempt(
        host_name,
        addr,
        mgmt_port,
        stream_port,
        identity,
        fp_hex,
        action_id,
    ) {
        Ok(()) => Ok(pf_l10n::client::hostcard_action_sent_body(host_name, label)),
        Err(e) => Err(pf_l10n::client::hostcard_action_failed(label, e)),
    }
}

/// As long as [`crate::library::RUNNING_TTL`]: `display.release` comes and goes with the screens
/// a stream leaves behind.
#[cfg(fetch)]
pub const TTL: std::time::Duration = crate::library::RUNNING_TTL;

/// Settled before a menu draws: a row that appears under a cursor already moving toward
/// it can shut the machine down. One cache so the console, GTK, and Windows tiles agree.
#[cfg(fetch)]
static ACTIONS: crate::library::FpCache<ActionInfo> =
    crate::library::FpCache::new(TTL, "punktfunk-hostactions");

/// Offerable rows last stored for this fingerprint. Empty until [`refresh`] answers, and for no-route / no-grant hosts.
#[cfg(fetch)]
pub fn cached(fp_hex: &str) -> Vec<ActionInfo> {
    ACTIONS.get(fp_hex)
}

/// Ask the host for its rows unless [`TTL`] says the last answer still stands.
/// Idempotent; call it on any shell tick.
#[cfg(fetch)]
pub fn refresh(addr: &str, mgmt_port: u16, stream_port: u16, fp_hex: &str) {
    ACTIONS.refresh(
        addr,
        (mgmt_port, stream_port),
        fp_hex,
        fetch_actions,
        ActionInfo::offerable,
    );
}

/// Drop the cache after [`invoke`]: otherwise the menu still offers Sleep until [`TTL`] lapses on an already-asleep host.
#[cfg(fetch)]
pub fn invalidate(fp_hex: &str) {
    ACTIONS.invalidate(fp_hex);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_prefer_local_wording_and_fall_back_to_the_host() {
        let mk = |id: &str, title: &str| ActionInfo {
            id: id.into(),
            title: title.into(),
            group: "power".into(),
            danger: false,
            available: true,
            unavailable_reason: None,
            unavailable_code: None,
            permitted: true,
        };
        assert_eq!(mk("power.sleep", "Sleep host").label(), "Sleep host");
        assert_eq!(mk("power.reboot", "whatever").label(), "Restart host");
        assert_eq!(mk("host.restart", "x").label(), "Restart Punktfunk");
        assert_eq!(mk("host.update", "x").label(), "Update host");
        assert_eq!(mk("display.next", "x").label(), "Next monitor");
        assert_eq!(mk("display.release", "x").label(), "Release kept screens");
        assert_eq!(
            mk("plugin:vpn:toggle", "Toggle the VPN").label(),
            "Toggle the VPN"
        );
    }

    #[test]
    fn permission_hides_but_unavailability_only_disables() {
        let mut a = ActionInfo {
            id: "power.sleep".into(),
            title: "Sleep host".into(),
            group: "power".into(),
            danger: false,
            available: false,
            unavailable_reason: Some("this machine does not support sleep".into()),
            unavailable_code: None,
            permitted: true,
        };
        assert!(a.offerable(), "unavailable actions are shown with a reason");
        a.permitted = false;
        assert!(!a.offerable(), "an ungranted action is not offered at all");
    }

    #[test]
    fn the_reason_is_worded_by_its_code_and_stays_english_without_one() {
        let row = |code: Option<&str>| ActionInfo {
            unavailable_reason: Some("The host's English.".into()),
            unavailable_code: code.map(Into::into),
            ..serde_json::from_str(r#"{"id":"power.sleep","available":false}"#).unwrap()
        };
        let reason = |a: ActionInfo| a.worded().unavailable_reason.unwrap();
        let known = Some("host_power_not_supported_here");
        assert_eq!(reason(row(known)), "This host doesn't support it");
        pf_l10n::with_language("en-XA", || {
            let said = reason(row(known));
            assert!(said.starts_with('['), "{said}");
        });
        assert_eq!(
            reason(row(Some("from_a_newer_host"))),
            "The host's English."
        );
        // The system's own words arrive without a code.
        assert_eq!(reason(row(None)), "The host's English.");
    }
}
