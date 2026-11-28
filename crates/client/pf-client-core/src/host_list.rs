//! The advert map a host list folds mDNS events into, and the rule that says whether an
//! advert is a saved host: a fingerprint keys a host, and the address decides only when a side
//! has no pin ([`same_host`]).
//!
//! Portable and free of mDNS, so the fold and the match run on every target, the Mac included.
//! `clients/shared/advert-vectors.json` holds the match to the Swift and Kotlin ports.
//! `discovery` browses and re-exports every item here; Android folds the same events behind
//! its JNI poll.

use crate::trust::same_pin;
use punktfunk_core::discovery::DiscoveredHost;
use std::collections::BTreeMap;

/// Is this advert that saved host? Two known fingerprints settle it ([`same_pin`]) — the
/// address there would treat whoever inherits a sleeping host's DHCP lease AS that host, and
/// read the other OS of a dual-boot box as the OS already saved, so it never reaches the
/// discovered shelf. The address decides only when a side has no pin.
pub fn same_host(k: &crate::trust::KnownHost, d: &DiscoveredHost) -> bool {
    same_pin(&k.fp_hex, &d.fp_hex).unwrap_or(k.addr == d.addr && k.port == d.port)
}

#[derive(Debug)]
pub enum DiscoveryEvent {
    /// Appeared or refreshed (new address, pairing, …).
    Resolved(DiscoveredHost),
    Removed {
        fullname: String,
    },
}

/// The adverts on the LAN, one per [`DiscoveredHost::key`] however many instance names a host
/// advertises under, in key order. Only [`Adverts::fold`] changes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Adverts {
    by_key: BTreeMap<String, DiscoveredHost>,
}

impl Adverts {
    /// Refresh wins (newer address). Removal drops by mDNS fullname, not `key`.
    pub fn fold(&mut self, event: DiscoveryEvent) {
        match event {
            DiscoveryEvent::Resolved(host) => {
                self.by_key.insert(host.key.clone(), host);
            }
            DiscoveryEvent::Removed { fullname } => {
                self.by_key.retain(|_, h| h.fullname != fullname);
            }
        }
    }

    pub fn values(&self) -> impl Iterator<Item = &DiscoveredHost> {
        self.by_key.values()
    }

    pub fn into_values(self) -> impl Iterator<Item = DiscoveredHost> {
        self.by_key.into_values()
    }
}

/// [`Adverts::fold`] as a free function, the name Android's JNI poll calls.
pub fn fold(adverts: &mut Adverts, event: DiscoveryEvent) {
    adverts.fold(event);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn host(key: &str, fullname: &str, addr: &str) -> DiscoveredHost {
        DiscoveredHost {
            key: key.into(),
            fullname: fullname.into(),
            name: fullname.split('.').next().unwrap_or("?").into(),
            addr: addr.into(),
            port: 9777,
            fp_hex: "aa".into(),
            pair: "required".into(),
            mgmt_port: Some(47990),
            mac: vec![],
            os: String::new(),
            wire: Vec::new(),
        }
    }

    /// A dual-boot box: one lease, one MAC, a certificate per OS. The advert of the OS
    /// that is up is not the saved record of the other one, so it still reaches the
    /// discovered shelf and can be added.
    #[test]
    fn a_second_os_at_one_address_is_not_the_saved_host() {
        let saved = crate::trust::KnownHost {
            name: "Desk (Windows)".into(),
            addr: "192.168.1.9".into(),
            port: 9777,
            fp_hex: "bb".into(),
            ..Default::default()
        };
        let other_os = host("id-2", "desk-linux._punktfunk._udp.local.", "192.168.1.9");
        assert!(
            !same_host(&saved, &other_os),
            "a different pin is a different host"
        );

        // The same host, on a lease it has moved to, still matches on its pin alone.
        let mut moved = other_os.clone();
        moved.fp_hex = "BB".into();
        moved.addr = "192.168.1.20".into();
        assert!(same_host(&saved, &moved));

        // Neither side pinned: the address is all there is to go on.
        let placeholder = crate::trust::KnownHost {
            addr: "192.168.1.9".into(),
            port: 9777,
            ..Default::default()
        };
        let mut unpinned = other_os.clone();
        unpinned.fp_hex = String::new();
        assert!(same_host(&placeholder, &unpinned));
    }

    /// The match rule every client runs, from the shared vector file.
    #[test]
    fn shared_advert_vectors_agree_on_who_is_who() {
        let raw = include_str!("../../../../clients/shared/advert-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
        let cases = file["match"].as_array().expect("match cases");
        assert!(
            cases.len() >= 10,
            "the vector file is the contract; keep it rich"
        );
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let (saved, advert) = (&case["saved"], &case["advert"]);
            let saved = crate::trust::KnownHost {
                addr: saved["addr"].as_str().unwrap().into(),
                port: saved["port"].as_u64().unwrap() as u16,
                fp_hex: saved["fp"].as_str().unwrap().into(),
                ..Default::default()
            };
            let advert = DiscoveredHost {
                addr: advert["addr"].as_str().unwrap().into(),
                port: advert["port"].as_u64().unwrap() as u16,
                fp_hex: advert["fp"].as_str().unwrap().into(),
                ..host("id", "desk._punktfunk._udp.local.", "")
            };
            assert_eq!(
                same_host(&saved, &advert),
                case["same"].as_bool().unwrap(),
                "{name}"
            );
        }
    }

    #[test]
    fn refreshed_advert_supersedes_the_earlier_one() {
        let mut adverts = Adverts::default();
        fold(
            &mut adverts,
            DiscoveryEvent::Resolved(host("id-1", "desk._punktfunk._udp.local.", "192.168.1.9")),
        );
        fold(
            &mut adverts,
            DiscoveryEvent::Resolved(host("id-1", "desk._punktfunk._udp.local.", "192.168.1.20")),
        );
        // The same host under a second instance name (an mDNS conflict suffix) that sorts first.
        fold(
            &mut adverts,
            DiscoveryEvent::Resolved(host(
                "id-1",
                "desk (2)._punktfunk._udp.local.",
                "192.168.1.30",
            )),
        );
        // The old name's goodbye finds nothing to drop: the advert carries the new name now.
        adverts.fold(DiscoveryEvent::Removed {
            fullname: "desk._punktfunk._udp.local.".into(),
        });
        let out: Vec<DiscoveredHost> = adverts.into_values().collect();
        assert_eq!(out.len(), 1, "same key must not render twice");
        assert_eq!(out[0].addr, "192.168.1.30", "the newest advert wins");
    }

    #[test]
    fn removal_drops_the_advert_it_names() {
        let mut adverts = Adverts::default();
        fold(
            &mut adverts,
            DiscoveryEvent::Resolved(host("id-1", "desk._punktfunk._udp.local.", "192.168.1.9")),
        );
        fold(
            &mut adverts,
            DiscoveryEvent::Resolved(host("id-2", "tv._punktfunk._udp.local.", "192.168.1.10")),
        );
        fold(
            &mut adverts,
            DiscoveryEvent::Removed {
                fullname: "desk._punktfunk._udp.local.".into(),
            },
        );
        let out: Vec<DiscoveredHost> = adverts.into_values().collect();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].key, "id-2");
    }

    /// No `id` TXT → keyed by fullname; `advertised_id` must still be `""`,
    /// or a launch would target a nonexistent reference.
    #[test]
    fn advertised_id_is_empty_without_the_txt() {
        let named = host("id-1", "desk._punktfunk._udp.local.", "10.0.0.1");
        assert_eq!(named.advertised_id(), "id-1");
        let anonymous = host(
            "desk._punktfunk._udp.local.",
            "desk._punktfunk._udp.local.",
            "10.0.0.1",
        );
        assert_eq!(anonymous.advertised_id(), "");
    }
}
