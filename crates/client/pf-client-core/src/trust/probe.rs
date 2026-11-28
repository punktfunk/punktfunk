//! Reachability probes: whether a saved host answers as itself, and where. [`sweep`] is the
//! presence a front-end draws.

#[cfg(any(desktop, test))]
use super::KnownHosts;
use super::{hex, rekey_addr, same_pin, KnownHost};
#[cfg(any(desktop, test))]
use crate::host_list::{same_host, Adverts};
use punktfunk_core::client::NativeClient;
use punktfunk_core::discovery::DiscoveredHost;
use std::collections::BTreeSet;
use std::time::Duration;

/// How long each probe of a sweep waits. Presence is that sweep and nothing else: a host
/// reached only over Tailscale or a VPN never advertises on mDNS.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);
/// How often a front-end sweeps; a sleeping host shows Offline within one cycle.
pub const PROBE_INTERVAL: Duration = Duration::from_secs(12);

/// Who answered a sweep as themselves, by card key: [`KnownHost::card_key`] for a saved host,
/// the same rule for an advert. A front-end reads [`sweep`]'s; a screenshot scene or a test
/// collects one from the card keys it stands in as answered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Presence {
    online: BTreeSet<String>,
}

impl Presence {
    /// Whether the host of this card key answered as itself.
    pub fn online(&self, key: &str) -> bool {
        self.online.contains(key)
    }

    /// Whether the host of this advert answered as itself where it advertises.
    pub fn advert_online(&self, a: &DiscoveredHost) -> bool {
        self.online(&advert_key(a))
    }
}

impl FromIterator<String> for Presence {
    fn from_iter<I: IntoIterator<Item = String>>(keys: I) -> Presence {
        Presence {
            online: keys.into_iter().collect(),
        }
    }
}

/// One sweep, blocking for about [`PROBE_TIMEOUT`] past the loopback look. Each saved host and
/// advert is asked at loopback whether it is this device's own host. Each saved host with an
/// address is asked where it could be ([`probe_known`]), and each advert no saved host matches
/// where it advertises, as the pin it advertises: an advert outlives a host that went to sleep,
/// so it is never presence alone.
#[cfg(desktop)]
pub fn sweep(known: &KnownHosts, adverts: &Adverts) -> Presence {
    let (saved, fresh) = sweep_asks(known, adverts);
    let timeout = PROBE_TIMEOUT;
    let here: Vec<(u16, String)> = (saved.iter().map(|h| (h.port, h.fp_hex.clone())))
        .chain(adverts.values().map(|a| (a.port, a.fp_hex.clone())))
        .collect();
    super::local::look(&here, super::local::LOOK_TIMEOUT);
    let targets = (fresh.iter())
        .map(|a| (a.addr.clone(), a.port, a.fp_hex.clone()))
        .collect();
    let (saved_up, fresh_up) = std::thread::scope(|s| {
        let fresh_up = s.spawn(move || probe_reachable_many(targets, timeout));
        let saved_up = probe_known(&saved, timeout);
        (saved_up, fresh_up.join().unwrap_or_default())
    });
    let keys = (saved.iter().map(KnownHost::card_key)).chain(fresh.into_iter().map(advert_key));
    let online = keys.zip(saved_up.into_iter().chain(fresh_up));
    Presence {
        online: online.filter_map(|(key, up)| up.then_some(key)).collect(),
    }
}

/// What one sweep asks: each saved host with an address, as saved, so one that keeps its
/// address is asked there alone; and each advert no saved host matches.
#[cfg(any(desktop, test))]
fn sweep_asks<'a>(
    known: &KnownHosts,
    adverts: &'a Adverts,
) -> (Vec<KnownHost>, Vec<&'a DiscoveredHost>) {
    let saved = (known.hosts.iter()).filter(|h| !h.addr.is_empty()).cloned();
    let matched = |a: &DiscoveredHost| known.hosts.iter().any(|h| same_host(h, a));
    let fresh = (adverts.values()).filter(|a| !matched(a));
    (saved.collect(), fresh.collect())
}

/// An advert's card key, by the rule of [`KnownHost::card_key`]: the pin, else `addr:port`.
fn advert_key(a: &DiscoveredHost) -> String {
    if a.fp_hex.is_empty() {
        format!("{}:{}", a.addr, a.port)
    } else {
        a.fp_hex.clone()
    }
}

/// Probe several hosts in parallel — wall-clock is ~one `timeout`, not the sum. Result
/// index matches `targets`, each `(addr, port, expected_fp_hex)`.
///
/// A target carrying a fingerprint is online only when THAT host answers. An address is
/// not an identity: a stranger who inherits a sleeping host's lease answers at it, and
/// counting that as the host lights the pip and shuts the wake gate (`!online`) against
/// the machine that needs waking. An empty fingerprint is a record saved by address alone,
/// which has nothing to compare — any answer is the host it names.
pub fn probe_reachable_many(
    targets: Vec<(String, u16, String)>,
    timeout: std::time::Duration,
) -> Vec<bool> {
    let handles: Vec<_> = targets
        .into_iter()
        .map(|(addr, port, want)| {
            std::thread::spawn(move || {
                answered_as_self(&want, NativeClient::probe_identity(&addr, port, timeout))
            })
        })
        .collect();
    handles
        .into_iter()
        .map(|h| h.join().unwrap_or(false))
        .collect()
}

/// [`probe_reachable_many`] for one host: whether it answers at `addr:port` as `fp_hex`.
pub fn probe_one(addr: &str, port: u16, fp_hex: &str, timeout: std::time::Duration) -> bool {
    probe_reachable_many(vec![(addr.to_string(), port, fp_hex.to_string())], timeout)
        .first()
        .copied()
        .unwrap_or(false)
}

/// Whether a probe's answer is the host that was asked for. `answered` is the fingerprint
/// that replied, or `None` when nothing did; `want` is the record's pin, compared by
/// [`same_pin`]. A record saved by address alone has none, so any answer is the host it names.
pub(super) fn answered_as_self(want: &str, answered: Option<[u8; 32]>) -> bool {
    answered.is_some_and(|fp| same_pin(want, &hex(&fp)).unwrap_or(true))
}

/// Probe every saved host where it could be, in parallel: its address, then — only when
/// that is silent — the addresses it left (`prev_addrs`), all at once. A pinned host that
/// answers at one of those moves back there, so Tailscale takes over again once the LAN is
/// gone. On a Steam Frame a pinned host's adapter address is asked beside its address and
/// wins when it answers. A host saved by address alone, or one that keeps its address
/// (`keep_addr`), is asked there only. Result index matches `hosts`: `true` = online.
pub fn probe_known(hosts: &[KnownHost], timeout: std::time::Duration) -> Vec<bool> {
    let on_frame = punktfunk_core::discovery::hosts_frame_adapter();
    let found: Vec<Option<String>> = std::thread::scope(|s| {
        let handles: Vec<_> = (hosts.iter())
            .map(|h| {
                s.spawn(move || {
                    let asks = |addr: &str| {
                        let answer = NativeClient::probe_identity(addr, h.port, timeout);
                        answered_as_self(&h.fp_hex, answer)
                    };
                    where_answers(h, on_frame, &asks)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|j| j.join().ok().flatten())
            .collect()
    });
    for (h, at) in hosts.iter().zip(&found) {
        if let Some(a) = at.as_deref().filter(|a| *a != h.addr) {
            rekey_addr(&h.fp_hex, a, h.port);
        }
    }
    found.iter().map(Option::is_some).collect()
}

/// Where `h` answers as itself when `asks` says whether it does at an address: its adapter
/// address on a Frame ([`frame_link_addr`]), else its address, else the first of the addresses
/// it left. The first two are asked at once. A host that keeps its address is asked there alone.
fn where_answers(
    h: &KnownHost,
    on_frame: bool,
    asks: &(dyn Fn(&str) -> bool + Sync),
) -> Option<String> {
    if h.keep_addr {
        return asks(&h.addr).then(|| h.addr.clone());
    }
    let adapter = frame_link_addr(h, on_frame);
    let (on_adapter, at_addr) = std::thread::scope(|s| {
        let probe = adapter.map(|a| s.spawn(move || asks(a)));
        let at_addr = asks(&h.addr);
        (probe.is_some_and(|j| j.join().unwrap_or(false)), at_addr)
    });
    if on_adapter {
        return adapter.map(str::to_string);
    }
    if at_addr {
        return Some(h.addr.clone());
    }
    if h.fp_hex.is_empty() {
        return None;
    }
    let hits: Vec<bool> = std::thread::scope(|s| {
        let handles: Vec<_> = h
            .prev_addrs
            .iter()
            .map(|a| s.spawn(move || asks(a.as_str())))
            .collect();
        handles
            .into_iter()
            .map(|j| j.join().unwrap_or(false))
            .collect()
    });
    h.prev_addrs
        .iter()
        .zip(hits)
        .find_map(|(a, hit)| hit.then(|| a.clone()))
}

/// The address a pinned host has on this Frame's adapter network, kept from its adverts, while
/// its saved address is elsewhere. `None` off a Frame.
fn frame_link_addr(h: &KnownHost, on_frame: bool) -> Option<&str> {
    use punktfunk_core::discovery::on_frame_adapter_net;
    let adapter = |a: &str| a.parse().is_ok_and(on_frame_adapter_net);
    if !on_frame || h.fp_hex.is_empty() || adapter(&h.addr) {
        return None;
    }
    h.prev_addrs.iter().map(String::as_str).find(|a| adapter(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An address is not an identity: a stranger on a sleeping host's lease completes the
    /// same handshake. Counting that as the host lights the pip and, since wake reads
    /// `!online`, silences Wake-on-LAN for the machine that needs it.
    #[test]
    fn a_probe_answered_by_someone_else_is_not_this_host() {
        let ours = "a".repeat(64);
        let theirs = [0xbbu8; 32];
        assert!(!answered_as_self(&ours, None), "nothing answered");
        assert!(
            !answered_as_self(&ours, Some(theirs)),
            "a stranger on the lease"
        );
        assert!(answered_as_self(&ours, Some([0xaau8; 32])));
        // The store spells a pin lowercase; a hand-typed one need not.
        assert!(answered_as_self(&ours.to_uppercase(), Some([0xaau8; 32])));
        // Saved by address, never paired: there is no pin to compare against.
        assert!(answered_as_self("", Some(theirs)));
        assert!(!answered_as_self("", None));
    }

    /// A host that keeps its address is asked there alone, so it reads Offline while that
    /// address is dead even when it answers at one it left (B2). One that moves is found there.
    #[test]
    fn a_kept_address_is_asked_alone() {
        let kept = KnownHost {
            addr: "10.0.0.2".into(),
            fp_hex: "a".repeat(64),
            prev_addrs: vec!["10.0.0.7".into()],
            keep_addr: true,
            ..Default::default()
        };
        let left = |a: &str| a == "10.0.0.7";
        assert_eq!(where_answers(&kept, false, &left), None);
        let moves = KnownHost {
            keep_addr: false,
            ..kept
        };
        assert_eq!(
            where_answers(&moves, false, &left).as_deref(),
            Some("10.0.0.7")
        );
    }

    /// A sweep asks each saved host with an address as it is saved, keep-address and all, and
    /// every advert no saved host matches: an unsaved host is online only when it answers (P4).
    #[test]
    fn a_sweep_asks_records_as_saved_and_adverts_no_record_matches() {
        let kept = KnownHost {
            addr: "10.0.0.2".into(),
            port: 9777,
            fp_hex: "a".repeat(64),
            keep_addr: true,
            ..Default::default()
        };
        let no_addr = KnownHost {
            fp_hex: "c".repeat(64),
            ..Default::default()
        };
        let known = KnownHosts {
            hosts: vec![kept, no_addr],
        };
        let mut adverts = Adverts::default();
        for (key, addr, fp) in [("desk", "10.0.0.9", 'a'), ("den", "10.0.0.5", 'b')] {
            let mut a = crate::host_list::tests::host(key, &format!("{key}.local."), addr);
            a.fp_hex = fp.to_string().repeat(64);
            adverts.fold(crate::host_list::DiscoveryEvent::Resolved(a));
        }
        let (saved, fresh) = sweep_asks(&known, &adverts);
        let saved: Vec<_> = saved
            .iter()
            .map(|h| (h.addr.as_str(), h.keep_addr))
            .collect();
        assert_eq!(saved, [("10.0.0.2", true)]);
        let fresh: Vec<_> = fresh.iter().map(|a| a.key.as_str()).collect();
        assert_eq!(
            fresh,
            ["den"],
            "a moved saved host is not asked as a stranger"
        );
    }

    /// An advert reads as the card key its host's card goes by, and only an answer lights it.
    #[test]
    fn an_advert_is_present_only_when_its_key_answered() {
        let mut a = crate::host_list::tests::host("den", "den.local.", "10.0.0.5");
        let up: Presence = [a.fp_hex.clone()].into_iter().collect();
        assert!(up.advert_online(&a));
        assert!(!Presence::default().advert_online(&a));
        a.fp_hex.clear();
        let typed: Presence = ["10.0.0.5:9777".to_string()].into_iter().collect();
        assert!(
            typed.advert_online(&a),
            "an advert with no pin goes by its address"
        );
    }

    /// Only a Frame asks the adapter address, only for a pinned host, and only while the saved
    /// address is elsewhere: a host already on the adapter is asked there alone.
    #[test]
    fn a_frame_asks_its_adapter_address_first() {
        let h = KnownHost {
            addr: "192.168.0.130".into(),
            fp_hex: "a".repeat(64),
            prev_addrs: vec!["100.64.0.7".into(), "10.35.78.24".into()],
            ..Default::default()
        };
        assert_eq!(frame_link_addr(&h, true), Some("10.35.78.24"));
        assert_eq!(frame_link_addr(&h, false), None, "not a Frame");
        let bare = KnownHost {
            fp_hex: String::new(),
            ..h.clone()
        };
        assert_eq!(frame_link_addr(&bare, true), None, "saved by address alone");
        let there = KnownHost {
            addr: "10.35.78.24".into(),
            prev_addrs: vec!["10.35.78.23".into(), "192.168.0.130".into()],
            ..h
        };
        assert_eq!(
            frame_link_addr(&there, true),
            None,
            "already on the adapter"
        );
    }
}
