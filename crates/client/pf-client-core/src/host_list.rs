//! The host list every front-end draws: the advert map it folds mDNS events into, the rule that
//! says whether an advert is a saved host ([`same_host`]: a fingerprint keys a host, and the
//! address decides only when a side has no pin), and the rows the saved hosts, the adverts and
//! the sweep make ([`entries`]).
//!
//! Portable and free of mDNS, so the fold, the match and the rows run on every target, the Mac
//! included. `clients/shared/advert-vectors.json` holds the match to the Swift and Kotlin ports.
//! `discovery` browses and re-exports the fold and the match; Android folds the same events
//! behind its JNI poll.

use crate::connect::{CardKey, HostTarget};
use crate::trust::{KnownHost, KnownHosts};
use punktfunk_core::discovery::DiscoveredHost;
use std::collections::BTreeMap;

/// Is this advert that saved host? Two known fingerprints settle it ([`KnownHost::names`]):
/// the names, or the ML-DSA-87 pins. The address there would treat whoever inherits a
/// sleeping host's DHCP lease AS that host, and read the other OS of a dual-boot box as the OS
/// already saved, so it never reaches the discovered shelf. The address decides only when no
/// fingerprint pair has both sides.
pub fn same_host(k: &crate::trust::KnownHost, d: &DiscoveredHost) -> bool {
    k.names(&d.fp_hex, &d.pq_hex)
        .unwrap_or(k.addr == d.addr && k.port == d.port)
}

// Unboxed: an event is one mDNS change, seconds apart.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum DiscoveryEvent {
    /// Appeared or refreshed (new address, pairing, …).
    Resolved(DiscoveredHost),
    Removed {
        fullname: String,
    },
    /// Every advert before this one is void. The live ones follow.
    Reset,
}

/// The adverts on the LAN, one per [`DiscoveredHost::key`] however many instance names a host
/// advertises under, in key order. Only [`Adverts::fold`] changes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Adverts {
    by_key: BTreeMap<String, DiscoveredHost>,
}

impl Adverts {
    /// Refresh wins (newer address). An mDNS fullname holds one advert: a new `key` under it
    /// replaces the old one. Removal drops by fullname, not `key`. A reset drops every advert.
    pub fn fold(&mut self, event: DiscoveryEvent) {
        match event {
            DiscoveryEvent::Resolved(host) => {
                self.by_key
                    .retain(|k, h| h.fullname != host.fullname || *k == host.key);
                self.by_key.insert(host.key.clone(), host);
            }
            DiscoveryEvent::Removed { fullname } => {
                self.by_key.retain(|_, h| h.fullname != fullname);
            }
            DiscoveryEvent::Reset => self.by_key.clear(),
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

/// One row of a host list, before a front-end draws it: a saved host, or an advert that no saved
/// host matches.
#[derive(Clone, Debug)]
pub struct HostEntry {
    pub key: CardKey,
    /// What a click dials. Its management port is the live advert's of this host, else the
    /// record's; `None` reads as [`crate::library::DEFAULT_MGMT_PORT`].
    pub host: HostTarget,
    /// The saved record; `None` for a host that is only advertised.
    pub record: Option<KnownHost>,
    /// The advert of an unsaved host says `optional`: the one case that offers trust on first use.
    pub pair_optional: bool,
    /// The host answered the last sweep as itself.
    pub online: bool,
    /// The host is this device's own, by its pin.
    pub local: bool,
    /// The advertised OS chain: the live advert's, else the record's.
    pub os: String,
}

/// The host list: saved hosts in store order, each with its live advert ([`same_host`]), then
/// the adverts no saved host matches, by name whatever its case. `online` is the last sweep's
/// answer for a card key; `here` says whether a pin is this device's own host.
pub fn entries(
    known: &KnownHosts,
    adverts: &Adverts,
    online: impl Fn(&CardKey) -> bool,
    here: impl Fn(&str) -> bool,
) -> Vec<HostEntry> {
    let saved = known.hosts.iter().map(|h| {
        let advert = adverts.values().find(|d| same_host(h, d));
        let mut host = HostTarget::from(h);
        host.mgmt_port = advert.and_then(|d| d.mgmt_port).or(h.mgmt_port);
        let key = h.card_key();
        HostEntry {
            host,
            record: Some(h.clone()),
            pair_optional: false,
            online: online(&key),
            local: here(&h.fp_hex),
            os: (advert.filter(|d| !d.os.is_empty()))
                .map_or_else(|| h.os.clone(), |d| d.os.clone()),
            key,
        }
    });
    let matched = |d: &DiscoveredHost| known.hosts.iter().any(|h| same_host(h, d));
    let mut fresh: Vec<&DiscoveredHost> = adverts.values().filter(|d| !matched(d)).collect();
    // Stable: names equal but for case keep the adverts' key order.
    fresh.sort_by_key(|d| d.name.to_lowercase());
    let found = fresh.into_iter().map(|d| HostEntry {
        key: CardKey::of_advert(d),
        host: HostTarget::advert(d),
        record: None,
        pair_optional: d.pair == "optional",
        online: online(&CardKey::of_advert(d)),
        local: here(&d.fp_hex),
        os: d.os.clone(),
    });
    saved.chain(found).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn host(key: &str, fullname: &str, addr: &str) -> DiscoveredHost {
        DiscoveredHost {
            pq_hex: String::new(),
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

    /// The match once a host's pin has moved, from the shared vector file: a saved record holds
    /// the host's name and its ML-DSA-87 pin, an advert carries both.
    #[test]
    fn shared_rollover_vectors_agree_on_who_is_who() {
        let raw = include_str!("../../../../clients/shared/advert-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
        let cases = file["rollover"].as_array().expect("rollover cases");
        assert!(cases.len() >= 8, "the vector file is the contract");
        let s = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap().to_string();
        for case in cases {
            let (saved, advert) = (&case["saved"], &case["advert"]);
            let saved = crate::trust::KnownHost {
                addr: s(saved, "addr"),
                port: saved["port"].as_u64().unwrap() as u16,
                fp_hex: s(saved, "fp"),
                pq_pin: s(saved, "pq"),
                ..Default::default()
            };
            let advert = DiscoveredHost {
                addr: s(advert, "addr"),
                port: advert["port"].as_u64().unwrap() as u16,
                fp_hex: s(advert, "fp"),
                pq_hex: s(advert, "pq"),
                ..host("id", "desk._punktfunk._udp.local.", "")
            };
            let same = case["same"].as_bool().unwrap();
            assert_eq!(same_host(&saved, &advert), same, "{}", s(case, "name"));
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

    /// One instance name that keeps changing its `id` leaves one row, the latest.
    #[test]
    fn a_rotating_id_under_one_name_keeps_one_advert() {
        let mut adverts = Adverts::default();
        for i in 0..50 {
            adverts.fold(DiscoveryEvent::Resolved(host(
                &format!("id-{i}"),
                "desk._punktfunk._udp.local.",
                "192.168.1.9",
            )));
        }
        let out: Vec<DiscoveredHost> = adverts.into_values().collect();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].key, "id-49");
    }

    /// A reset leaves only the adverts that follow it.
    #[test]
    fn a_reset_drops_every_advert() {
        let mut adverts = Adverts::default();
        adverts.fold(DiscoveryEvent::Resolved(host("id-1", "a.", "192.168.1.9")));
        adverts.fold(DiscoveryEvent::Resolved(host("id-2", "b.", "192.168.1.10")));
        adverts.fold(DiscoveryEvent::Reset);
        adverts.fold(DiscoveryEvent::Resolved(host("id-2", "b.", "192.168.1.10")));
        let keys: Vec<String> = adverts.into_values().map(|h| h.key).collect();
        assert_eq!(keys, ["id-2"]);
    }

    /// The rows of a host list, as the GTK shell, the WinUI shell and the console all draw them.
    #[test]
    fn host_entries_table() {
        let (desk, other_os, den) = ("aa".repeat(32), "bb".repeat(32), "cc".repeat(32));
        let record = |name: &str, addr: &str, fp: &str, mgmt: u16, os: &str| KnownHost {
            name: name.into(),
            addr: addr.into(),
            port: 9777,
            fp_hex: fp.into(),
            mgmt_port: Some(mgmt),
            os: os.into(),
            ..Default::default()
        };
        let advert =
            |key: &str, name: &str, addr: &str, fp: &str, mgmt: Option<u16>| DiscoveredHost {
                name: name.into(),
                fp_hex: fp.into(),
                mgmt_port: mgmt,
                ..host(key, &format!("{key}._punktfunk._udp.local."), addr)
            };
        let known = KnownHosts {
            hosts: vec![
                record("Desk", "10.0.0.2", &desk, 47990, "windows"),
                record("Typed", "10.0.0.3", "", 47992, ""),
            ],
        };
        let mut adverts = Adverts::default();
        for d in [
            // Desk, moved to a new lease and a new management port.
            advert("desk", "Desk", "10.0.0.20", &desk, Some(47993)),
            // The other OS of Desk's dual-boot box, at Desk's address.
            DiscoveredHost {
                os: "linux".into(),
                ..advert("linux", "Zeta", "10.0.0.2", &other_os, Some(47991))
            },
            // The placeholder's host, unpinned, saying `optional`.
            DiscoveredHost {
                os: "linux/steamos".into(),
                pair: "optional".into(),
                ..advert("typed", "Typed", "10.0.0.3", "", None)
            },
            DiscoveredHost {
                pair: "optional".into(),
                ..advert("den", "alpha", "10.0.0.5", &den, Some(47990))
            },
        ] {
            adverts.fold(DiscoveryEvent::Resolved(d));
        }
        let up = [CardKey::parse(&desk), CardKey::parse(&den)];
        let rows = entries(&known, &adverts, |k| up.contains(k), |fp| fp == den);
        let keys: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();

        // A saved host and its advert are one row, a moved one too: the pin decides. The other
        // OS at one address is a second row (46022b717a). Saved hosts keep store order; the
        // unsaved follow by name whatever its case, as `host-row-vectors.json` sorts them.
        assert_eq!(keys, [&desk, "10.0.0.3:9777", &den, &other_os]);
        let (desk_row, typed, alpha, zeta) = (&rows[0], &rows[1], &rows[2], &rows[3]);
        assert!(desk_row.record.is_some() && zeta.record.is_none());
        assert_eq!(
            desk_row.host.addr, "10.0.0.2",
            "an advert never moves a card"
        );

        // The management port and the OS: the advert of the same host, else the record, never
        // the advert of another pin at that address.
        assert_eq!(desk_row.host.mgmt_port, Some(47993));
        assert_eq!(typed.host.mgmt_port, Some(47992));
        assert_eq!(zeta.host.mgmt_port, Some(47991));
        assert_eq!(
            (desk_row.os.as_str(), typed.os.as_str()),
            ("windows", "linux/steamos")
        );
        let mut other_only = Adverts::default();
        other_only.fold(DiscoveryEvent::Resolved(advert(
            "linux",
            "Zeta",
            "10.0.0.2",
            &other_os,
            Some(47991),
        )));
        let rows_alone = entries(&known, &other_only, |_| false, |_| false);
        assert_eq!(
            rows_alone[0].host.mgmt_port,
            Some(47990),
            "the record's, not the other OS's"
        );

        // `online` is the sweep's answer for the row's key, saved or not (b7d5c66,
        // 8b417c4258): an advert alone is no presence.
        let online: Vec<bool> = rows.iter().map(|r| r.online).collect();
        assert_eq!(online, [true, false, true, false]);

        // Only an unsaved advert that says `optional` offers trust on first use.
        assert!(alpha.pair_optional && !typed.pair_optional && !zeta.pair_optional);

        // This device's own host is marked, saved or advertised. The console marks both; the
        // shells' found cards don't read it.
        let local: Vec<bool> = rows.iter().map(|r| r.local).collect();
        assert_eq!(local, [false, false, true, false]);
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
