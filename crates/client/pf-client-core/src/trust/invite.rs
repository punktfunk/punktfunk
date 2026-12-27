//! The invite a saved host is joined through: what it holds, the connect it makes, and what
//! each join leaves in the store.
//!
//! An invite's link is text from whoever sent it. A join proves one thing: that the host holds
//! the ML-DSA-87 key behind the link's `pq`. So that pin alone says which saved host a link
//! belongs to ([`KnownHosts::invited`]), and the store changes only once a join got in
//! ([`KnownHosts::end_join`]). A record with an invite is always joined: `punktfunk-core`'s join opens a path for one connect and no other, so its
//! library, its presence and a wake have no way to the host.

use super::hosts::JOINED_KEY;
use super::{hex, parse_hex32, KnownHost, KnownHosts};
use serde::{Deserialize, Deserializer, Serialize};
#[cfg(not(target_family = "wasm"))]
use {
    crate::connect::HostTarget,
    punktfunk_core::client::{ConnectParams, Invite, Joined, PqPin, PqTrust},
    punktfunk_core::error::InviteError,
};

/// An invite as its link and the saved host carry it. `code` and `rejoin` let their holder
/// knock at the host, so `Debug` leaves them out and no log line may name them.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInvite {
    /// The invite server, `host[:port]`.
    pub server: String,
    /// The bytes behind the code in the invite's link. A stored invite without them reads as
    /// zeros, which no link carries: [`joinable`] ends it.
    #[serde(default)]
    pub code: [u8; 20],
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

/// What a join says, top to bottom: the screen before anything is sent to the invite server, and
/// from `send_code` on the wait for the host's operator.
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
    /// Asks for the device code to be sent, once the host says its operator decides.
    pub send_code: &'static str,
    /// Under `send_code`: nothing else is left to do.
    pub starts_itself: &'static str,
    /// The button that puts the code on the clipboard, and its label once it did.
    pub copy_code: &'static str,
    pub code_copied: &'static str,
}

impl std::fmt::Debug for HostInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostInvite")
            .field("server", &self.server)
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

impl JoinWords {
    /// `send_code` and `starts_itself`, for a wait that knows it is a join and not through which
    /// invite.
    pub fn wait() -> [&'static str; 2] {
        use pf_l10n::client as m;
        [m::join_send_code_hint(), m::join_starts_itself()]
    }
}

impl HostInvite {
    /// What the screens that join `host` through this invite say.
    pub fn join_words(&self, host: &str) -> JoinWords {
        use pf_l10n::client as m;
        let name = self.server.strip_suffix(":9770").unwrap_or(&self.server);
        let ours = name.eq_ignore_ascii_case(PUNKTFUNK_INVITE_SERVER);
        let [send_code, starts_itself] = JoinWords::wait();
        JoinWords {
            title: m::join_title(host),
            approval: m::join_approval_hint(),
            address: match ours {
                true => m::join_server_punktfunk_hint().into(),
                false => m::join_server_other_hint(&self.server),
            },
            privacy_policy: ours.then(m::join_privacy_policy),
            join: m::join_action(),
            send_code,
            starts_itself,
            copy_code: m::join_copy_code(),
            code_copied: m::join_code_copied(),
        }
    }

    /// The line on a saved host's card that says how it is reached.
    pub fn card_line(&self) -> &'static str {
        match self.ended {
            true => pf_l10n::client::join_ended(),
            false => pf_l10n::client::hostcard_by_invite(),
        }
    }

    /// Whether both are one invite: one server and one code there.
    pub(crate) fn same_invite(&self, other: &HostInvite) -> bool {
        (&self.server, self.code) == (&other.server, other.code)
    }

    /// The key of a record this invite's join makes ([`JOINED_KEY`]).
    pub(crate) fn key(&self) -> String {
        format!("{JOINED_KEY}{}", hex(&self.pq))
    }

    /// `params` as a connect through this invite, as `identity`, this device's ML-DSA-87
    /// identity. It dials no address and pins the host's ML-DSA-87 certificate alone, with no
    /// P-256 one to fall back to: the operator approves the one key.
    #[cfg(not(target_family = "wasm"))]
    pub fn dial(&self, identity: &(String, String), params: ConnectParams) -> ConnectParams {
        ConnectParams {
            host: String::new(),
            port: 0,
            pin: None,
            pq: Some(PqTrust {
                identity: identity.clone(),
                host_pin: Some(PqPin::Confirmed(self.pq)),
            }),
            on_pq_pin: None,
            invite: Some(Invite {
                server: self.server.clone(),
                code: self.code,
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

impl KnownHost {
    /// The host's invite can't be joined any more. A host with an address and a P-256 pin drops
    /// it, so its card dials the address again; any other is marked, and its card asks for a
    /// new invite.
    fn end_invite(&mut self) {
        match self.addr.is_empty() || self.p256_pin().is_none() {
            true => self.invite.iter_mut().for_each(|i| i.ended = true),
            false => self.invite = None,
        }
    }
}

/// The saved hosts, with every invite ended that was stored without a code.
pub(super) fn joinable<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<KnownHost>, D::Error> {
    let mut hosts = Vec::<KnownHost>::deserialize(d)?;
    for h in &mut hosts {
        if h.invite.as_ref().is_some_and(|i| i.code == [0; 20]) {
            h.end_invite();
        }
    }
    Ok(hosts)
}

impl KnownHosts {
    /// Index of the saved host `invite` leads to: one that holds its ML-DSA-87 pin, pending or
    /// confirmed. Nothing else in a link picks a record. Of two such hosts, the one saved with
    /// this invite.
    pub(crate) fn invited(&self, invite: &HostInvite) -> Option<usize> {
        let holds = |h: &KnownHost| parse_hex32(&h.pq_pin) == Some(invite.pq);
        let own = |h: &KnownHost| h.invite.as_ref().is_some_and(|i| i.same_invite(invite));
        (self.hosts.iter().position(|h| holds(h) && own(h)))
            .or_else(|| self.hosts.iter().position(holds))
    }
}

#[cfg(not(target_family = "wasm"))]
impl KnownHosts {
    /// `host`'s join ended. One that got in proved the ML-DSA-87 pin of `host`'s invite: the
    /// saved host that holds the pin ([`KnownHosts::invited`]), else a new record without an
    /// address or a P-256 pin, is paired and takes the pin, the invite, the new rejoin token
    /// and the host's own name.
    ///
    /// An ended invite touches only the records that hold that very invite
    /// ([`KnownHost::end_invite`]). Every other ending changes nothing: a host the server does
    /// not know may only be off. `true` when a record changed.
    fn end_join(&mut self, host: &HostTarget, end: Result<&Joined, InviteError>) -> bool {
        let Some(invite) = &host.invite else {
            return false;
        };
        let joined = match end {
            Ok(joined) => joined,
            Err(InviteError::Ended) => {
                let own =
                    |h: &&mut KnownHost| h.invite.as_ref().is_some_and(|i| i.same_invite(invite));
                let mut changed = false;
                for h in self.hosts.iter_mut().filter(own) {
                    changed = true;
                    h.end_invite();
                }
                return changed;
            }
            Err(_) => return false,
        };
        let i = self.invited(invite).unwrap_or_else(|| {
            self.hosts.push(KnownHost {
                // As if advertised, so the card follows the name the host gives.
                name: host.name.clone(),
                advert_name: host.name.clone(),
                fp_hex: invite.key(),
                ..Default::default()
            });
            self.hosts.len() - 1
        });
        let h = &mut self.hosts[i];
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

    const CODE: &str = "0123456789abcdefghjkmnpqrstvwxyz";
    const PQ: [u8; 32] = [0xb1; 32];

    fn link(code: &str, name: &str) -> deeplink::DeepLink {
        let pq = hex(&PQ);
        let url = format!("punktfunk://invite/{code}?server=a.example&pq={pq}&name={name}");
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

    /// The store as its file reads, to compare whole.
    fn text(hosts: &[KnownHost]) -> String {
        serde_json::to_string(hosts).unwrap()
    }

    /// A host paired at an address and joined since through an invite of its own, with
    /// `pq_pin` as its ML-DSA-87 pin.
    fn trusted(pq_pin: PqPin) -> KnownHost {
        let mut h = KnownHost {
            name: "Couch".into(),
            addr: "10.0.0.2".into(),
            fp_hex: "c".repeat(64),
            paired: true,
            invite: Some(Box::new(HostInvite {
                server: "own.example".into(),
                code: [7; 20],
                pq: pq_pin.fingerprint(),
                rejoin: Some([9; 16]),
                ended: false,
            })),
            ..Default::default()
        };
        h.set_pq(Some(pq_pin));
        h
    }

    /// Every way a join ends without the host.
    fn failures() -> impl Iterator<Item = InviteError> {
        InviteError::ALL.iter().map(|&(why, _)| why)
    }

    /// A link whose ML-DSA-87 pin no saved host holds is nobody's: the join screen shows the
    /// link's own name, no token goes with it, no failure touches the store, and a join that
    /// got in adds one record beside the others.
    #[test]
    fn a_strangers_link_touches_no_saved_host() {
        let paired_only = KnownHost {
            fp_hex: hex(&PQ),
            ..KnownHost::default()
        };
        let mut known = KnownHosts {
            hosts: vec![trusted(PqPin::Confirmed([0xe1; 32])), paired_only],
        };
        let before = text(&known.hosts);
        let host = target(CODE, &known);
        assert_eq!((host.name.as_str(), host.addr.as_str()), ("Label", ""));
        assert_eq!((host.id.as_deref(), host.mac.len()), (None, 0));
        assert_eq!(host.invite.as_ref().unwrap().rejoin, None);
        for why in failures() {
            assert!(!known.end_join(&host, Err(why)), "{why:?}");
        }
        assert_eq!(text(&known.hosts), before);
        assert!(known.end_join(&host, Ok(&joined(1, "Desk"))));
        assert_eq!(known.hosts.len(), 3);
        assert_eq!(text(&known.hosts[..2]), before);
        assert_eq!(known.hosts[2].name, "Desk");
    }

    /// A link with a saved host's ML-DSA-87 pin, pending or confirmed, is that host's. The screen still shows the link's name, and the record keeps
    /// its own invite until the join got in.
    #[test]
    fn a_link_for_a_saved_host_changes_it_only_once_in() {
        for pin in [PqPin::Pending(PQ), PqPin::Confirmed(PQ)] {
            let mut known = KnownHosts {
                hosts: vec![trusted(pin)],
            };
            let before = text(&known.hosts);
            let host = target(CODE, &known);
            assert_eq!(host.name, "Label");
            assert_eq!(host.id, known.hosts[0].id);
            assert_eq!(host.invite.as_ref().unwrap().rejoin, None);
            for why in failures() {
                assert!(!known.end_join(&host, Err(why)), "{why:?}");
            }
            assert_eq!(text(&known.hosts), before);
            assert!(known.end_join(&host, Ok(&joined(1, "Desk"))));
            let [h] = &known.hosts[..] else {
                panic!("the join made a second record");
            };
            assert_eq!(h.p256_pin(), Some("c".repeat(64).as_str()));
            assert_eq!(h.pq(), Some(PqPin::Confirmed(PQ)));
            let invite = h.invite.as_ref().unwrap();
            assert_eq!(
                (invite.server.as_str(), invite.rejoin),
                ("a.example", Some([1; 16]))
            );
        }
    }

    /// A link with the saved host's pin but another server or another code is another invite.
    #[test]
    fn a_token_goes_only_with_the_invite_it_came_with() {
        let mut known = KnownHosts::default();
        let own = link(CODE, "Label");
        let host = HostTarget::invited(&own, &known).unwrap();
        known.end_join(&host, Ok(&joined(1, "Desk")));
        let mut elsewhere = own.clone();
        elsewhere.invite.as_mut().unwrap().server = "b.example".into();
        let other = link(&"z".repeat(32), "Label");
        for (link, token) in [(own, Some([1; 16])), (elsewhere, None), (other, None)] {
            let host = HostTarget::invited(&link, &known).unwrap();
            assert_eq!(host.id, HostTarget::from(&known.hosts[0]).id);
            assert_eq!(host.invite.unwrap().rejoin, token);
        }
    }

    /// A record a join made has no P-256 pin. Its key is none either, so no advert, no typed
    /// address and no dial takes it for one, and a link it writes carries none.
    #[test]
    fn a_joined_record_is_met_only_through_its_invite() {
        use crate::connect::{trust_route, TrustRoute};
        let mut known = KnownHosts::default();
        let host = target(CODE, &known);
        known.end_join(&host, Ok(&joined(1, "Desk")));
        // An address a person gives the card proves nothing about who answers there.
        known.hosts[0].move_to("10.0.0.2", 9777);
        let h = &known.hosts[0];
        assert_eq!((h.p256_pin(), parse_hex32(&h.fp_hex)), (None, None));
        let (pq, other) = (hex(&PQ), "c".repeat(64));
        for fp in ["", &pq, &other, &h.fp_hex] {
            for advertised in ["", &pq, &other] {
                assert_eq!(h.names(fp, advertised), Some(false), "{fp} {advertised}");
            }
        }
        for asked in [None, Some(""), Some(&*pq), Some(&*other)] {
            assert!(known.resolve(asked, "10.0.0.2", 9777).is_none());
            let route = trust_route(&known, asked, "10.0.0.2", 9777, false);
            assert_eq!(route, TrustRoute::NeedsPairing, "{asked:?}");
        }
        let link = deeplink::DeepLink::for_host(h, None, None);
        assert_eq!((link.fp, link.pq), (None, Some(pq)));
    }

    /// The first connect saves the host, each later one replaces the rejoin token, and a new
    /// link replaces the invite once the join got in.
    #[test]
    fn a_joined_host_is_saved_with_its_invite() {
        let mut known = KnownHosts::default();
        let first = target(CODE, &known);
        assert_eq!((first.name.as_str(), first.addr.as_str()), ("Label", ""));
        assert!(known.end_join(&first, Ok(&joined(1, "Desk"))));
        let mut known = reloaded(&known);
        let h = &known.hosts[0];
        assert_eq!(
            (h.name.as_str(), h.addr.as_str(), h.paired),
            ("Desk", "", true)
        );
        assert_eq!(h.pq(), Some(PqPin::Confirmed(PQ)));
        assert_eq!(HostTarget::from(h).pin(), first.pin(), "one card key");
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

        let newer = target(&"z".repeat(32), &known);
        assert_eq!(newer.invite.as_ref().unwrap().rejoin, None);
        assert!(known.end_join(&newer, Ok(&joined(3, "Den"))));
        assert_eq!(known.hosts.len(), 1);
        let kept = known.hosts[0].invite.as_ref().unwrap();
        assert_eq!(kept.code, newer.invite.as_ref().unwrap().code);
    }

    /// An ended invite leaves a host with an address and a P-256 pin, so its card dials that
    /// again. Any other keeps it, marked. No other ending touches the store.
    #[test]
    fn an_ended_invite_leaves_a_host_that_can_be_dialed() {
        let mut known = KnownHosts::default();
        let host = target(CODE, &known);
        known.end_join(&host, Ok(&joined(1, "Desk")));
        for kept in [InviteError::NoPath, InviteError::Gone] {
            assert!(!known.end_join(&host, Err(kept)));
        }
        assert!(known.end_join(&host, Err(InviteError::Ended)));
        assert!(reloaded(&known).hosts[0].invite.as_ref().unwrap().ended);

        known.hosts[0].move_to("192.168.1.9", 9777);
        known.end_join(&host, Ok(&joined(2, "Desk")));
        assert_eq!(known.hosts[0].addr, "192.168.1.9");
        assert!(!known.hosts[0].invite.as_ref().unwrap().ended);
        assert!(known.end_join(&host, Err(InviteError::Ended)));
        assert!(!known.hosts[0].joins(), "nothing was proven at the address");

        let mut known = KnownHosts {
            hosts: vec![trusted(PqPin::Confirmed(PQ))],
        };
        let own = HostTarget::from(&known.hosts[0]);
        assert!(known.end_join(&own, Err(InviteError::Ended)));
        assert_eq!(known.hosts[0].invite, None);
    }

    /// An invite stored without a code ends, and the store loads whole. A host only ever joined
    /// asks for a new invite, and one with an address and a P-256 pin is dialed there again.
    #[test]
    fn a_saved_invite_without_a_code_has_ended() {
        let mut known = KnownHosts::default();
        known.end_join(&target(CODE, &known), Ok(&joined(1, "Desk")));
        known.hosts.push(KnownHost {
            invite: known.hosts[0].invite.clone(),
            ..trusted(PqPin::Confirmed([2; 32]))
        });
        let mut store = serde_json::to_value(&known).unwrap();
        for host in store["hosts"].as_array_mut().unwrap() {
            let invite = host["invite"].as_object_mut().unwrap();
            invite.remove("code").unwrap();
            invite.insert("secret".into(), serde_json::json!(vec![7; 10]));
        }
        let read: KnownHosts = serde_json::from_value(store).unwrap();
        let ended = |h: &KnownHost| h.invite.as_ref().map(|i| i.ended);
        assert_eq!([0, 1].map(|i| ended(&read.hosts[i])), [Some(true), None]);
        assert_eq!(ended(&reloaded(&known).hosts[0]), Some(false));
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

    /// The connect of an invite pins the host's ML-DSA-87 certificate alone and names no address.
    #[test]
    fn an_invite_dials_its_host_by_pin_alone() {
        let mut host = target(CODE, &KnownHosts::default());
        host.addr = "192.168.1.9".into();
        let identity = ("cert".to_string(), "key".to_string());
        let mode = punktfunk_core::config::Mode::exact(1280, 720, 60_000);
        let params = ConnectParams::new(&host.addr, 9777, mode, std::time::Duration::ZERO);
        let invite = host.invite.as_ref().unwrap();
        let p = invite.dial(&identity, params);
        assert_eq!((p.host.as_str(), p.port, p.pin), ("", 0, None));
        let pq = p.pq.unwrap();
        assert_eq!(pq.host_pin, Some(PqPin::Confirmed(PQ)));
        assert_eq!(pq.identity, identity);
        let sent = p.invite.unwrap();
        assert_eq!((sent.server.as_str(), sent.rejoin), ("a.example", None));
        assert_eq!(Some(sent.code), pf_invite::parse_link_code(CODE));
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
        let bytes = req.host.invite.as_ref().unwrap().code;
        for text in [
            format!("{:?}", known.hosts),
            format!("{req:?}"),
            format!("{told:?}"),
        ] {
            assert!(!text.to_lowercase().contains(CODE), "{text}");
            assert!(!text.contains(&format!("{bytes:?}")[1..12]), "{text}");
            assert!(!text.contains("165, 165"), "{text}");
        }
    }
}
