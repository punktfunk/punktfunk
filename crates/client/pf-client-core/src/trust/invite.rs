//! The invite a saved host is joined through: what it holds, the connect it makes, and what
//! each join leaves in the store.
//!
//! The host's record keeps it under the pin of the invite's link. A record with an invite is
//! always joined: `punktfunk-core`'s join opens a path for one connect and no other, so its
//! library, its presence and a wake have no way to the host.

#[cfg(not(target_family = "wasm"))]
use super::same_pin;
use super::{KnownHost, KnownHosts};
use serde::{Deserialize, Serialize};
#[cfg(not(target_family = "wasm"))]
use {
    crate::connect::HostTarget,
    punktfunk_core::client::{ConnectParams, Invite, Joined, PqPin, PqTrust},
    punktfunk_core::error::InviteError,
};

/// An invite as its link and the saved host carry it. `secret` and `rejoin` let their holder
/// knock at the host, so `Debug` leaves them out and no log line may name them.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInvite {
    /// The invite server, `host[:port]`.
    pub server: String,
    /// The bytes behind the code in the invite's link.
    pub secret: [u8; 10],
    /// SHA-256 of the host's ML-DSA-87 certificate, the only one a join dials.
    pub pq: [u8; 32],
    /// The rejoin token the host gave out at the last connect. `None` until the first one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejoin: Option<[u8; 16]>,
    /// The last join found the invite ended. The card asks for a new one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
}

/// The invite server Punktfunk runs, as an invite link names it.
pub const PUNKTFUNK_INVITE_SERVER: &str = "invite.punktfunk.unom.io";

/// Where [`JoinWords::privacy_policy`] leads.
pub const PRIVACY_POLICY_URL: &str = "https://punktfunk.unom.io/legal/privacy";

/// What a join screen says, top to bottom, before anything is sent to the invite server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinWords {
    pub title: String,
    pub approval: &'static str,
    /// Who learns this device's internet address.
    pub address: String,
    /// The link to the privacy policy. `None` for a server Punktfunk doesn't run, which has
    /// its own.
    pub privacy_policy: Option<&'static str>,
    pub join: &'static str,
    /// Under the device code, once the host says its operator decides.
    pub send_code: &'static str,
}

impl std::fmt::Debug for HostInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostInvite")
            .field("server", &self.server)
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

impl HostInvite {
    /// What the screen that joins `host` through this invite says.
    pub fn join_words(&self, host: &str) -> JoinWords {
        use pf_l10n::client as m;
        let name = self.server.strip_suffix(":9770").unwrap_or(&self.server);
        let ours = name.eq_ignore_ascii_case(PUNKTFUNK_INVITE_SERVER);
        JoinWords {
            title: m::join_title(host),
            approval: m::join_approval_hint(),
            address: match ours {
                true => m::join_server_punktfunk_hint().into(),
                false => m::join_server_other_hint(&self.server),
            },
            privacy_policy: ours.then(m::join_privacy_policy),
            join: m::join_action(),
            send_code: m::join_send_code_hint(),
        }
    }

    /// The line on a saved host's card that says how it is reached.
    pub fn card_line(&self) -> &'static str {
        match self.ended {
            true => pf_l10n::client::join_ended(),
            false => pf_l10n::client::hostcard_by_invite(),
        }
    }

    /// Whether both came from one link. The rejoin token and `ended` are what joins added.
    fn same_link(&self, other: &HostInvite) -> bool {
        (&self.server, self.secret, self.pq) == (&other.server, other.secret, other.pq)
    }

    /// This invite as a connect uses it: with the rejoin token `host`'s record holds, which
    /// outlives the invite it came with.
    pub(crate) fn for_host(&self, host: Option<&KnownHost>) -> HostInvite {
        let held = host.and_then(|h| h.invite.as_ref()?.rejoin);
        HostInvite {
            rejoin: held.or(self.rejoin),
            ..self.clone()
        }
    }

    /// `params` as a connect through this invite to the host pinned to `fp`, as `identity`,
    /// this device's ML-DSA-87 identity. It dials no address and falls back to no P-256
    /// certificate: the operator approves the one key.
    #[cfg(not(target_family = "wasm"))]
    pub fn dial(
        &self,
        fp: [u8; 32],
        identity: &(String, String),
        params: ConnectParams,
    ) -> ConnectParams {
        ConnectParams {
            host: String::new(),
            port: 0,
            pin: Some(fp),
            pq: Some(PqTrust {
                identity: identity.clone(),
                host_pin: Some(PqPin::Confirmed(self.pq)),
            }),
            on_pq_pin: None,
            invite: Some(Invite {
                server: self.server.clone(),
                secret: self.secret,
                rejoin: self.rejoin,
            }),
            ..params
        }
    }
}

/// The code a friend reads out while the host's operator decides. It is the ML-DSA-87
/// certificate's: a join presents that one alone, so [`super::device_code`] of the P-256
/// identity would name a device the operator never sees.
#[cfg(not(target_family = "wasm"))]
pub fn invite_device_code() -> Option<String> {
    let identity = super::load_or_create_pq_identity()
        .inspect_err(
            |e| tracing::warn!(error = %format!("{e:#}"), "ML-DSA-87 identity unavailable"),
        )
        .ok()?;
    super::device_code(identity)
}

/// The code the screen shows while `host`'s operator decides on this device: the one the
/// operator sees beside the request. `identity` is this device's P-256 pair, which every
/// connect but a join presents.
#[cfg(not(target_family = "wasm"))]
pub fn approval_code(host: &HostTarget, identity: &(String, String)) -> Option<String> {
    code_for(host, identity, invite_device_code)
}

#[cfg(not(target_family = "wasm"))]
fn code_for(
    host: &HostTarget,
    identity: &(String, String),
    invited: impl FnOnce() -> Option<String>,
) -> Option<String> {
    match host.invite {
        Some(_) => invited(),
        None => super::device_code(identity),
    }
}

#[cfg(not(target_family = "wasm"))]
impl KnownHosts {
    fn pinned_mut(&mut self, fp_hex: &str) -> Option<&mut KnownHost> {
        (self.hosts.iter_mut()).find(|h| same_pin(&h.fp_hex, fp_hex) == Some(true))
    }

    /// `host` is about to be joined through its invite. A record that is joined already takes
    /// the invite of a newer link and keeps its rejoin token. One without an invite waits for
    /// the join to succeed. `true` when it changed.
    fn start_join(&mut self, host: &HostTarget) -> bool {
        let (Some(new), Some(h)) = (&host.invite, self.pinned_mut(host.pin_or_empty())) else {
            return false;
        };
        let changed = h.invite.as_ref().is_some_and(|old| !old.same_link(new));
        if changed {
            h.invite = Some(Box::new(new.for_host(Some(h))));
        }
        changed
    }

    /// `host`'s join ended. One that got in saves the host as paired, with the name the host
    /// gave, no address, its invite and the new rejoin token. An ended invite leaves a host
    /// that has an address, whose card dials it again, and marks any other as ended. A host the
    /// server does not know may only be off, so its record stays. `true` when one changed.
    fn end_join(&mut self, host: &HostTarget, end: Result<&Joined, InviteError>) -> bool {
        let (Some(invite), fp_hex) = (&host.invite, host.pin_or_empty()) else {
            return false;
        };
        let joined = match end {
            Ok(joined) => joined,
            Err(InviteError::Ended) => {
                let Some(h) = self.pinned_mut(fp_hex).filter(|h| h.invite.is_some()) else {
                    return false;
                };
                match h.addr.is_empty() {
                    true => h.invite.iter_mut().for_each(|i| i.ended = true),
                    false => h.invite = None,
                }
                return true;
            }
            Err(_) => return false,
        };
        if self.find_by_fp(fp_hex).is_none() {
            self.hosts.push(KnownHost {
                // As if advertised, so the card follows the name the host gives.
                name: host.name.clone(),
                advert_name: host.name.clone(),
                fp_hex: fp_hex.to_string(),
                ..Default::default()
            });
        }
        let h = self.pinned_mut(fp_hex).expect("found or just added");
        h.follow_advert_name(&joined.host_name);
        h.paired = true;
        h.last_used = super::hosts::now_secs();
        h.set_pq(Some(PqPin::Confirmed(invite.pq)));
        h.invite = Some(Box::new(HostInvite {
            rejoin: Some(joined.rejoin),
            ended: false,
            ..HostInvite::clone(invite)
        }));
        true
    }
}

/// `host` is about to be joined: a host saved with an older invite takes the new link's
/// ([`KnownHosts::end_join`] saves any other). Nothing for a host without an invite.
#[cfg(not(target_family = "wasm"))]
pub fn start_join(host: &HostTarget) {
    let save = || KnownHosts::update_if(|known| known.start_join(host).then_some(()));
    if let Err(e) = host.invite.as_ref().map(|_| save()).transpose() {
        tracing::warn!(error = %format!("{e:#}"), "invite not saved");
    }
}

/// `host`'s join got in or ended without the host: write what that leaves in the store. Every
/// connect of a host with an invite ends here, because each one replaces the rejoin token.
#[cfg(not(target_family = "wasm"))]
pub fn end_join(host: &HostTarget, end: Result<&Joined, InviteError>) {
    if let Err(e) = KnownHosts::update_if(|known| known.end_join(host, end).then_some(())) {
        tracing::warn!(error = %format!("{e:#}"), "joined host not saved");
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;
    use crate::deeplink;

    const CODE: &str = "abcdefghjkmnpqrs";

    fn link(code: &str, name: &str) -> deeplink::DeepLink {
        let (fp, pq) = ("c".repeat(64), "b1".repeat(32));
        let url = format!("punktfunk://invite/{code}?server=a.example&fp={fp}&pq={pq}&name={name}");
        deeplink::parse(&url).unwrap()
    }

    /// A join presents the ML-DSA-87 certificate and any other connect the P-256 one. The
    /// operator reads the code of the certificate that came.
    #[test]
    fn a_wait_shows_the_code_of_the_certificate_it_presents() {
        let p256 = punktfunk_core::quic::endpoint::generate_identity().unwrap();
        let invited = || Some("the join's".to_string());
        let plain = HostTarget::typed("Desk".into(), "10.0.0.2".into(), 9777);
        let own = super::super::device_code(&p256);
        assert!(own.is_some());
        assert_eq!(code_for(&plain, &p256, invited), own);
        let join = target(CODE, &KnownHosts::default());
        assert_eq!(code_for(&join, &p256, invited), invited());
    }

    fn target(code: &str, known: &KnownHosts) -> HostTarget {
        HostTarget::invited(&link(code, "Label"), known).unwrap()
    }

    fn joined(token: u8, name: &str) -> Joined {
        Joined {
            rejoin: [token; 16],
            host_name: name.into(),
        }
    }

    fn reloaded(known: &KnownHosts) -> KnownHosts {
        serde_json::from_str(&serde_json::to_string(known).unwrap()).unwrap()
    }

    /// The first connect saves the host, each later one replaces the rejoin token, and a new
    /// link replaces the invite but not the token.
    #[test]
    fn a_joined_host_is_saved_with_its_invite() {
        let mut known = KnownHosts::default();
        let first = target(CODE, &known);
        assert_eq!((first.name.as_str(), first.addr.as_str()), ("Label", ""));
        assert!(!known.start_join(&first), "not saved before it lets us in");
        assert!(known.end_join(&first, Ok(&joined(1, "Desk"))));
        let mut known = reloaded(&known);
        let h = &known.hosts[0];
        assert_eq!(
            (h.name.as_str(), h.addr.as_str(), h.paired),
            ("Desk", "", true)
        );
        assert_eq!(h.fp_hex, "c".repeat(64));
        assert_eq!(h.pq(), Some(PqPin::Confirmed([0xb1; 32])));
        assert_eq!(h.invite.as_ref().unwrap().rejoin, Some([1; 16]));

        known.end_join(&HostTarget::from(h), Ok(&joined(2, "Den")));
        assert_eq!(
            known.hosts[0].name, "Den",
            "the card follows the host's name"
        );
        assert_eq!(
            HostTarget::from(&known.hosts[0]).invite.unwrap().rejoin,
            Some([2; 16])
        );

        let newer = target(&"z".repeat(16), &known);
        assert_eq!(newer.invite.as_ref().unwrap().rejoin, Some([2; 16]));
        assert!(known.start_join(&newer));
        assert!(!known.start_join(&newer), "the same link changes nothing");
        assert_eq!(known.hosts.len(), 1);
        assert_eq!(known.hosts[0].invite, newer.invite);
    }

    /// An ended invite leaves a host with an address, so its card dials that again. One without
    /// keeps it, marked. No other ending touches the store.
    #[test]
    fn an_ended_invite_leaves_a_host_that_has_an_address() {
        let mut known = KnownHosts::default();
        let host = target(CODE, &known);
        known.end_join(&host, Ok(&joined(1, "Desk")));
        for kept in [InviteError::NoPath, InviteError::Gone] {
            assert!(!known.end_join(&host, Err(kept)));
        }
        assert!(known.end_join(&host, Err(InviteError::Ended)));
        assert!(reloaded(&known).hosts[0].invite.as_ref().unwrap().ended);

        known.hosts[0].move_to("192.168.1.9", 9777);
        assert!(
            known.hosts[0].prev_addrs.is_empty(),
            "no address is none to remember"
        );
        known.end_join(&host, Ok(&joined(2, "Desk")));
        assert_eq!(known.hosts[0].addr, "192.168.1.9");
        assert!(!known.hosts[0].invite.as_ref().unwrap().ended);
        assert!(known.end_join(&host, Err(InviteError::Ended)));
        assert_eq!(known.hosts[0].invite, None);
    }

    /// A person learns which server gets this device's address before it does.
    #[test]
    fn the_join_screen_names_a_server_that_is_not_punktfunks() {
        let mut invite = target(CODE, &KnownHosts::default()).invite.unwrap();
        let words = invite.join_words("Desk");
        assert!(words.title.contains("Desk") && words.address.contains("a.example"));
        assert_eq!(words.privacy_policy, None);
        for ours in ["invite.punktfunk.unom.io", "Invite.Punktfunk.unom.io:9770"] {
            invite.server = ours.into();
            let words = invite.join_words("Desk");
            assert_eq!(words.address, pf_l10n::client::join_server_punktfunk_hint());
            assert!(words.privacy_policy.is_some());
        }
        invite.server = "invite.punktfunk.unom.io.example".into();
        assert_eq!(invite.join_words("Desk").privacy_policy, None);
    }

    /// A store from before invites loads, and a host without one writes no trace of it.
    #[test]
    fn a_host_without_an_invite_stores_none() {
        let old = r#"{"hosts":[{"name":"Desk","addr":"10.0.0.2","port":9777,"fp_hex":"","paired":false}]}"#;
        let known: KnownHosts = serde_json::from_str(old).unwrap();
        assert_eq!(known.hosts[0].invite, None);
        assert!(!serde_json::to_string(&known).unwrap().contains("invite"));
    }

    /// The connect of an invite pins both of the host's certificates and names no address.
    #[test]
    fn an_invite_dials_its_host_by_pin_alone() {
        let mut host = target(CODE, &KnownHosts::default());
        host.addr = "192.168.1.9".into();
        let identity = ("cert".to_string(), "key".to_string());
        let mode = punktfunk_core::config::Mode::exact(1280, 720, 60_000);
        let params = ConnectParams::new(&host.addr, 9777, mode, std::time::Duration::ZERO);
        let invite = host.invite.as_ref().unwrap();
        let p = invite.dial([0xcc; 32], &identity, params);
        assert_eq!((p.host.as_str(), p.port), ("", 0));
        assert_eq!(p.pin, Some([0xcc; 32]));
        let pq = p.pq.unwrap();
        assert_eq!(pq.host_pin, Some(PqPin::Confirmed([0xb1; 32])));
        assert_eq!(pq.identity, identity);
        let sent = p.invite.unwrap();
        assert_eq!((sent.server.as_str(), sent.rejoin), ("a.example", None));
        assert_eq!(Some(sent.secret), pf_invite::parse_link_code(CODE));
    }

    /// Nothing that carries an invite prints its secret or its rejoin token.
    #[test]
    fn no_debug_print_shows_the_secret() {
        let mut known = KnownHosts::default();
        let host = target(CODE, &known);
        let told = joined(0xa5, "Desk");
        known.end_join(&host, Ok(&told));
        let req = crate::connect::ConnectRequest {
            host: HostTarget::from(&known.hosts[0]),
            ..Default::default()
        };
        let secret = req.host.invite.as_ref().unwrap().secret;
        for text in [
            format!("{:?}", known.hosts),
            format!("{req:?}"),
            format!("{told:?}"),
        ] {
            assert!(!text.to_lowercase().contains(CODE), "{text}");
            assert!(!text.contains(&format!("{secret:?}")[1..12]), "{text}");
            assert!(!text.contains("165, 165"), "{text}");
        }
    }
}
