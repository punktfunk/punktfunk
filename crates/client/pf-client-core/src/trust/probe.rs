//! Reachability probes: whether a saved host answers as itself, and where. [`sweep`] is the
//! presence a front-end draws.

use super::{hex, same_pin, AddOutcome, Answered, HostEdit, KnownHost, KnownHosts, TypedAdd};
use crate::connect::CardKey;
use crate::host_list::{same_host, Adverts};
use anyhow::Result;
use punktfunk_core::client::NativeClient;
#[cfg(any(fetch, test))]
use punktfunk_core::discovery::DiscoveredHost;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// How long each probe of a sweep waits. Presence is that sweep and nothing else: a host
/// reached only over Tailscale or a VPN never advertises on mDNS.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);
/// How often a front-end sweeps; a sleeping host shows Offline within one cycle.
pub const PROBE_INTERVAL: Duration = Duration::from_secs(12);
/// How long [`add_typed`] waits for a typed address to say who it is.
pub const ADD_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
/// Most probes [`probe_reachable_many`] runs at once, each a thread with a runtime and a socket.
const PROBE_POOL: usize = 32;
/// Most unsaved adverts one sweep asks, the first in key order, so they fit one round of the
/// pool. A LAN holds a handful; a peer that announces hundreds gets this many asks, not one each.
#[cfg(any(fetch, test))]
const UNSAVED_ASKS: usize = PROBE_POOL;

/// Who answered a sweep as themselves, by [`CardKey`]. A front-end draws [`sweep`]'s.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Presence {
    online: BTreeSet<CardKey>,
}

impl Presence {
    /// A presence that stands in for a sweep in which the hosts of `answered` answered, for a
    /// screenshot scene or a test. Nothing that draws a real host list builds one.
    pub fn as_if_swept(answered: impl IntoIterator<Item = CardKey>) -> Presence {
        Presence {
            online: answered.into_iter().collect(),
        }
    }

    /// Whether the host of this card key answered as itself.
    pub fn online(&self, key: &CardKey) -> bool {
        self.online.contains(key)
    }
}

/// One sweep, blocking for about [`PROBE_TIMEOUT`] past the loopback look. Each saved host with
/// an address and no invite is asked where it could be ([`probe_known`]). The adverts [`sweep_asks`] picks are
/// asked where they advertise, as the pin they advertise: an advert outlives a host that went to
/// sleep, so it is never presence alone. The loopback misses of hosts no longer listed are
/// forgotten, then [`sweep_asks`]'s loopback list is asked whether it is this device's own host.
#[cfg(fetch)]
pub fn sweep(known: &KnownHosts, adverts: &Adverts) -> Presence {
    let (saved, fresh, here) = sweep_asks(known, adverts);
    let timeout = PROBE_TIMEOUT;
    let listed = (known.hosts.iter().map(|h| h.fp_hex.as_str()))
        .chain(adverts.values().map(|a| a.fp_hex.as_str()));
    super::local::forget_unlisted_misses(listed);
    super::local::look(&here, super::local::LOOK_TIMEOUT);
    let targets = (fresh.iter())
        .map(|a| (a.addr.clone(), a.port, a.fp_hex.clone()))
        .collect();
    let (saved_up, fresh_up) = std::thread::scope(|s| {
        let fresh_up = s.spawn(move || probe_reachable_many(targets, timeout));
        let saved_up = probe_known(&saved, adverts, timeout);
        (saved_up, fresh_up.join().unwrap_or_default())
    });
    let keys = (saved.iter().map(CardKey::of)).chain(fresh.into_iter().map(CardKey::of_advert));
    let online = keys.zip(saved_up.into_iter().chain(fresh_up));
    Presence {
        online: online.filter_map(|(key, up)| up.then_some(key)).collect(),
    }
}

/// What one sweep asks, in three lists. Each saved host with an address and no invite, as saved,
/// so one that keeps its address is asked there alone. The first [`UNSAVED_ASKS`] adverts no saved host
/// matches, in key order, so the same ones are asked from sweep to sweep. At loopback, each
/// `(port, fingerprint)` of those hosts and adverts, plus the one advert each saved host goes by,
/// so copies of a saved host's advert add no looks.
#[cfg(any(fetch, test))]
fn sweep_asks<'a>(
    known: &KnownHosts,
    adverts: &'a Adverts,
) -> (Vec<KnownHost>, Vec<&'a DiscoveredHost>, Vec<(u16, String)>) {
    let saved: Vec<_> = (known.hosts.iter())
        .filter(|h| !h.addr.is_empty() && h.invite.is_none())
        .cloned()
        .collect();
    let matched = |a: &DiscoveredHost| known.hosts.iter().any(|h| same_host(h, a));
    let fresh: Vec<_> = (adverts.values())
        .filter(|a| !matched(a))
        .take(UNSAVED_ASKS)
        .collect();
    let goes_by = (known.hosts.iter()).filter_map(|h| adverts.values().find(|a| same_host(h, a)));
    let here = (saved.iter().map(|h| (h.port, h.fp_hex.clone())))
        .chain((goes_by.chain(fresh.iter().copied())).map(|a| (a.port, a.fp_hex.clone())))
        .collect();
    (saved, fresh, here)
}

/// Probe several hosts on at most [`PROBE_POOL`] threads: wall clock is about one `timeout`
/// for up to that many, not the sum. Result index matches `targets`, each
/// `(addr, port, expected_fp_hex)`.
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
    on_pool(&targets, |(addr, port, want)| {
        answered_as_self(want, NativeClient::probe_identity(addr, *port, timeout))
    })
}

/// `ask` of each target on at most [`PROBE_POOL`] threads, each taking the next target until
/// none is left. Result index matches `targets`; a target whose ask panicked reads `false`.
fn on_pool<T: Sync>(targets: &[T], ask: impl Fn(&T) -> bool + Sync) -> Vec<bool> {
    let next = AtomicUsize::new(0);
    let up: Vec<AtomicBool> = targets.iter().map(|_| AtomicBool::new(false)).collect();
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..targets.len().min(PROBE_POOL))
            .map(|_| {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(target) = targets.get(i) else { break };
                    up[i].store(ask(target), Ordering::Relaxed);
                })
            })
            .collect();
        for worker in workers {
            let _ = worker.join();
        }
    });
    up.into_iter().map(AtomicBool::into_inner).collect()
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

/// Save an address a person typed, blocking up to [`ADD_PROBE_TIMEOUT`] to ask who answers
/// there first ([`KnownHosts::add_answering`]). The handshake proves the answerer holds the
/// certificate it shows, so a saved host that answers needs no pairing at this address. An
/// edit that offers its own pin is saved without the ask.
pub fn add_typed(edit: &HostEdit) -> Result<TypedAdd> {
    let addr = edit.addr.as_deref().map(str::trim).unwrap_or_default();
    let port = edit.port.unwrap_or(crate::deeplink::DEFAULT_PORT);
    let offers_pin = edit.fp.as_deref().is_some_and(|fp| !fp.trim().is_empty());
    let answered = (!offers_pin && !addr.is_empty())
        .then(|| NativeClient::probe_identity(addr, port, ADD_PROBE_TIMEOUT))
        .flatten()
        .map(|fp| hex(&fp));
    let mut added = Ok(TypedAdd::Saved(AddOutcome::Unchanged));
    KnownHosts::update_if(|known| {
        added = known.add_answering(edit, answered.as_deref());
        added.is_ok().then_some(())
    })?;
    added
}

/// Probe every saved host where it could be ([`ask_known`], with the address `adverts`
/// shows each at on this network) and write what the answers settle to the store
/// ([`KnownHosts::settle`]). Result index matches `hosts`: `true` = online.
pub fn probe_known(hosts: &[KnownHost], adverts: &Adverts, timeout: Duration) -> Vec<bool> {
    let advert = |h: &KnownHost| {
        let a = adverts.values().find(|a| same_host(h, a))?;
        Some((a.addr.clone(), a.port))
    };
    let found = ask_known(hosts, &advert, timeout);
    let mut up: Vec<bool> = found.iter().map(|f| f.at.is_some()).collect();
    let _ = KnownHosts::update_if(|known| {
        let changed;
        (up, changed) = known.settle(hosts, &found);
        changed.then_some(())
    });
    up
}

/// Ask every host of `hosts` where it could be, in parallel, each for up to `timeout` a
/// round. Writes nothing: [`KnownHosts::settle`] takes the answers. A pinned host is asked by
/// [`where_answers`], with the address `advert_of` says it advertises on this network. A
/// host saved by address alone is asked there only, and the answer names who replied. A host
/// with an invite is not asked: it has no online state.
pub fn ask_known(
    hosts: &[KnownHost],
    advert_of: &(dyn Fn(&KnownHost) -> Option<(String, u16)> + Sync),
    timeout: Duration,
) -> Vec<Answered> {
    let on_frame = punktfunk_core::discovery::hosts_frame_adapter();
    let ask = |h: &KnownHost| {
        if h.invite.is_some() {
            return Answered::default();
        }
        if h.fp_hex.is_empty() {
            let who = NativeClient::probe_identity(&h.addr, h.port, timeout);
            let at = who.map(|_| (h.addr.clone(), h.port));
            let who = who.map(|fp| hex(&fp));
            return Answered { at, who };
        }
        let asks = |addr: &str, port: u16| {
            answered_as_self(&h.fp_hex, NativeClient::probe_identity(addr, port, timeout))
        };
        let advert = advert_of(h);
        let advert = advert.as_ref().map(|(a, port)| (a.as_str(), *port));
        let at = where_answers(h, on_frame, advert, &asks);
        Answered { at, who: None }
    };
    std::thread::scope(|s| {
        let handles: Vec<_> = hosts.iter().map(|h| s.spawn(|| ask(h))).collect();
        (handles.into_iter())
            .map(|j| j.join().unwrap_or_default())
            .collect()
    })
}

/// Where `h`, a pinned host, answers as itself when `asks` says whether it does at an
/// address: the earliest answer of the first of [`rounds`], else of the second.
fn where_answers(
    h: &KnownHost,
    on_frame: bool,
    advert: Option<(&str, u16)>,
    asks: &(dyn Fn(&str, u16) -> bool + Sync),
) -> Option<(String, u16)> {
    let (first, rest) = rounds(h, on_frame, advert);
    first_answering(&first, asks).or_else(|| first_answering(&rest, asks))
}

type Round = Vec<(String, u16)>;

/// The two rounds `h` is asked in. First: its adapter address on a Frame
/// ([`frame_link_addr`]), `advert`, then its address. Second: the addresses the player gave
/// it, then the ones it left. A host with no pin is named by its address, and one that keeps
/// its address is pinned to it, so each is asked there alone.
fn rounds(h: &KnownHost, on_frame: bool, advert: Option<(&str, u16)>) -> (Round, Round) {
    let here = (h.addr.as_str(), h.port);
    if h.keep_addr || h.fp_hex.is_empty() {
        return (vec![(h.addr.clone(), h.port)], Vec::new());
    }
    let mut first: Vec<(&str, u16)> = Vec::new();
    let adapter = frame_link_addr(h, on_frame).map(|a| (a, h.port));
    for c in adapter.into_iter().chain(advert).chain([here]) {
        if !first.contains(&c) {
            first.push(c);
        }
    }
    let given = h.added_addrs.iter().map(|a| (a.addr.as_str(), a.port));
    let left = h.prev_addrs.iter().map(|a| (a.as_str(), h.port));
    let mut rest: Vec<(&str, u16)> = Vec::new();
    for c in given.chain(left) {
        if !first.contains(&c) && !rest.contains(&c) {
            rest.push(c);
        }
    }
    let owned = |round: Vec<(&str, u16)>| -> Round {
        round.into_iter().map(|(a, p)| (a.to_string(), p)).collect()
    };
    (owned(first), owned(rest))
}

/// The first of `candidates`, in order, that `asks` says answers. All are asked at once.
fn first_answering(
    candidates: &[(String, u16)],
    asks: &(dyn Fn(&str, u16) -> bool + Sync),
) -> Option<(String, u16)> {
    let hits: Vec<bool> = std::thread::scope(|s| {
        let handles: Vec<_> = candidates
            .iter()
            .map(|(a, port)| s.spawn(move || asks(a, *port)))
            .collect();
        handles
            .into_iter()
            .map(|j| j.join().unwrap_or(false))
            .collect()
    });
    (candidates.iter().zip(hits)).find_map(|(c, hit)| hit.then(|| c.clone()))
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

    /// Where a paired host is found, from the shared vector file: the advertised address
    /// first, a kept address alone.
    #[test]
    fn shared_address_vectors_agree_on_where_a_host_answers() {
        use crate::trust::hosts::tests::{address_vectors, vector_host};
        let at = |v: &serde_json::Value| {
            let port = v["port"].as_u64().unwrap_or(0) as u16;
            v["addr"].as_str().map(|a| (a.to_string(), port))
        };
        for case in address_vectors("pick", 10) {
            let h = vector_host(&case["host"]);
            let answers: Vec<_> = case["answers"].as_array().unwrap().iter().map(at).collect();
            let asks = |a: &str, port: u16| answers.contains(&Some((a.to_string(), port)));
            let advert = at(&case["advert"]);
            let advert = advert.as_ref().map(|(a, port)| (a.as_str(), *port));
            let found = where_answers(&h, false, advert, &asks);
            assert_eq!(found, at(&case["expect"]), "{}", case["name"]);
        }
    }

    /// A sweep asks each saved host with an address as it is saved, keep-address and all, and
    /// the adverts no saved host matches: an unsaved host is online only when it answers.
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
        let (saved, fresh, _) = sweep_asks(&known, &adverts);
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

    /// A flood of unsaved adverts gets [`UNSAVED_ASKS`] asks, the first in key order, and copies
    /// of a saved host's advert get one loopback look between them.
    #[test]
    fn a_sweep_asks_a_bounded_number_of_adverts() {
        let saved = KnownHost {
            addr: "10.0.0.2".into(),
            port: 9777,
            fp_hex: "a".repeat(64),
            ..Default::default()
        };
        let known = KnownHosts { hosts: vec![saved] };
        let mut adverts = Adverts::default();
        let fold = |adverts: &mut Adverts, key: String, port: u16, fp: String| {
            let mut a = crate::host_list::tests::host(&key, &format!("{key}.local."), "10.0.0.9");
            (a.port, a.fp_hex) = (port, fp);
            adverts.fold(crate::host_list::DiscoveryEvent::Resolved(a));
        };
        for i in 0..UNSAVED_ASKS + 8 {
            fold(
                &mut adverts,
                format!("stranger-{i:03}"),
                9777,
                format!("f{i}"),
            );
        }
        for i in 0..8 {
            fold(&mut adverts, format!("copy-{i}"), 9800 + i, "a".repeat(64));
        }
        let (_, fresh, here) = sweep_asks(&known, &adverts);
        assert_eq!(fresh.len(), UNSAVED_ASKS);
        assert_eq!(fresh[0].key, "stranger-000", "the first in key order");
        assert_eq!(
            here.len(),
            1 + 1 + UNSAVED_ASKS,
            "the record, its advert, the asked"
        );
    }

    /// No more than [`PROBE_POOL`] probes run at once, and the answers keep target order.
    #[test]
    fn probes_run_on_a_fixed_pool_in_target_order() {
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let targets: Vec<usize> = (0..PROBE_POOL * 3).collect();
        let up = on_pool(&targets, |&i| {
            most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(5));
            running.fetch_sub(1, Ordering::SeqCst);
            i % 3 == 0
        });
        let want: Vec<bool> = targets.iter().map(|i| i % 3 == 0).collect();
        assert_eq!(up, want);
        assert!(most.load(Ordering::SeqCst) <= PROBE_POOL);
    }

    /// An advert reads as the card key its host's card goes by, and only an answer lights it.
    #[test]
    fn an_advert_is_present_only_when_its_key_answered() {
        let mut a = crate::host_list::tests::host("den", "den.local.", "10.0.0.5");
        let up = Presence::as_if_swept([CardKey::parse(&a.fp_hex)]);
        assert!(up.online(&CardKey::of_advert(&a)));
        assert!(!Presence::default().online(&CardKey::of_advert(&a)));
        a.fp_hex.clear();
        let typed = Presence::as_if_swept([CardKey::parse("10.0.0.5:9777")]);
        assert!(
            typed.online(&CardKey::of_advert(&a)),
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
