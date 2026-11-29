//! Reachability probes: whether a saved host answers as itself, and where. [`sweep`] is the
//! presence a front-end draws.

#[cfg(any(desktop, test))]
use super::KnownHosts;
use super::{hex, rekey_addr, same_pin, KnownHost};
use crate::connect::CardKey;
#[cfg(any(desktop, test))]
use crate::host_list::{same_host, Adverts};
use punktfunk_core::client::NativeClient;
#[cfg(any(desktop, test))]
use punktfunk_core::discovery::DiscoveredHost;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// How long each probe of a sweep waits. Presence is that sweep and nothing else: a host
/// reached only over Tailscale or a VPN never advertises on mDNS.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);
/// How often a front-end sweeps; a sleeping host shows Offline within one cycle.
pub const PROBE_INTERVAL: Duration = Duration::from_secs(12);
/// Most probes [`probe_reachable_many`] runs at once, each a thread with a runtime and a socket.
const PROBE_POOL: usize = 32;
/// Most unsaved adverts one sweep asks, the first in key order, so they fit one round of the
/// pool. A LAN holds a handful; a peer that announces hundreds gets this many asks, not one each.
#[cfg(any(desktop, test))]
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
/// an address is asked where it could be ([`probe_known`]). The adverts [`sweep_asks`] picks are
/// asked where they advertise, as the pin they advertise: an advert outlives a host that went to
/// sleep, so it is never presence alone. The loopback misses of hosts no longer listed are
/// forgotten, then [`sweep_asks`]'s loopback list is asked whether it is this device's own host.
#[cfg(desktop)]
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
        let saved_up = probe_known(&saved, timeout);
        (saved_up, fresh_up.join().unwrap_or_default())
    });
    let keys = (saved.iter().map(CardKey::of)).chain(fresh.into_iter().map(CardKey::of_advert));
    let online = keys.zip(saved_up.into_iter().chain(fresh_up));
    Presence {
        online: online.filter_map(|(key, up)| up.then_some(key)).collect(),
    }
}

/// What one sweep asks, in three lists. Each saved host with an address, as saved, so one that
/// keeps its address is asked there alone. The first [`UNSAVED_ASKS`] adverts no saved host
/// matches, in key order, so the same ones are asked from sweep to sweep. At loopback, each
/// `(port, fingerprint)` of those hosts and adverts, plus the one advert each saved host goes by,
/// so copies of a saved host's advert add no looks.
#[cfg(any(desktop, test))]
fn sweep_asks<'a>(
    known: &KnownHosts,
    adverts: &'a Adverts,
) -> (Vec<KnownHost>, Vec<&'a DiscoveredHost>, Vec<(u16, String)>) {
    let saved: Vec<_> = (known.hosts.iter())
        .filter(|h| !h.addr.is_empty())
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
    /// address is dead even when it answers at one it left. One that moves is found there.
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
