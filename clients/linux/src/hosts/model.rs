//! What the hosts page draws, as plain values: one [`CardModel`] per card, in the bands and
//! order the device's host sort asks for. Built from core's host list
//! ([`pf_client_core::host_list::entries`]); the page compares a build with the last one, so an
//! unchanged sweep redraws nothing.

use super::ConnectRequest;
use crate::trust::Settings;
use pf_client_core::connect::CardKey;
use pf_client_core::display_targets::{BoundPreset, Targets};
use pf_client_core::host_list::HostEntry;
use pf_client_core::host_order::{self, Arrangeable};
use pf_client_core::host_status::Found;
pub use pf_client_core::host_status::{Phase, Status};
use pf_client_core::library::ResumeGame;
use pf_client_core::profiles::ProfilePick;
use std::collections::HashMap;

/// A preset as a card needs it: what to call it, the colour its chip carries, and the host
/// screen it pins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub accent: Option<String>,
    pub host_screen: Option<String>,
}

impl Preset {
    /// This preset as core's Screen rows read it, when it pins the host screen.
    pub fn bound(&self) -> Option<BoundPreset<'_>> {
        Some(BoundPreset {
            name: &self.name,
            host_screen: self.host_screen.as_deref()?,
        })
    }
}

/// Which host a card belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardKind {
    Saved {
        /// The stable record id the host page is keyed by; `None` only on a record older
        /// than ids, which the store mints on load.
        id: Option<String>,
        paired: bool,
        /// `Some((id, name))` on a pinned host+preset card: a one-click shortcut, never a
        /// second host record.
        pinned: Option<(String, String)>,
        /// The record `Settings::default_host` names.
        is_default: bool,
        /// The profile this device plays as on the host.
        profile: Option<ProfilePick>,
        /// This device's own host: a click opens its library, and nothing streams it.
        local: bool,
    },
    /// Found on the network and not saved: whether a click pairs first, and its tile.
    Discovered(Found),
}

#[derive(Clone, Debug, PartialEq)]
pub struct CardModel {
    /// Unique among the cards: the host's key, or a pinned card's.
    pub key: CardKey,
    pub name: String,
    /// `addr:port`, for the card's tooltip.
    pub address: String,
    /// The advertised OS chain, for the tile's mark.
    pub os: String,
    pub status: Status,
    /// What a plain click connects with: a pinned card's preset, else the host's binding.
    pub chip: Option<Preset>,
    /// "Streams LG TV" or "Second screen"; nothing for the only screen.
    pub screen: Option<String>,
    pub kind: CardKind,
    pub request: ConnectRequest,
    /// The game this device left running there, for the menu's Resume.
    pub resume: Option<ResumeGame>,
    pub last_used: Option<u64>,
}

impl CardModel {
    /// A click wakes first: a saved host, not this device's own, offline with a MAC. A routed
    /// host that is mDNS-blind but awake still dials straight away (`WakeConnect` dials first).
    pub fn wake_first(&self) -> bool {
        matches!(self.status, Status::Offline | Status::OfflineWakes)
            && !self.request.host.mac.is_empty()
            && matches!(self.kind, CardKind::Saved { local: false, .. })
    }

    /// This device's own host: a click opens its library, and it is never streamed or woken.
    pub fn local(&self) -> bool {
        matches!(self.kind, CardKind::Saved { local: true, .. })
    }
}

impl Arrangeable for CardModel {
    fn name(&self) -> &str {
        &self.name
    }
    fn online(&self) -> bool {
        self.status.live()
    }
    fn last_used(&self) -> Option<u64> {
        self.last_used
    }
    fn preset_name(&self) -> Option<&str> {
        self.chip.as_ref().map(|p| p.name.as_str())
    }
}

/// A run of cards under one group caption; `title` is `None` when hosts are not grouped.
#[derive(Clone, Debug, PartialEq)]
pub struct Band {
    pub title: Option<String>,
    pub cards: Vec<CardModel>,
}

/// The live state beside the host list.
pub struct Live<'a> {
    /// This device's sessions by card key, and how far each got.
    pub sessions: &'a HashMap<CardKey, Phase>,
    /// What a host has up, by fingerprint; empty when nothing is.
    pub playing: &'a dyn Fn(&str) -> String,
    /// The game up there that this device can resume, by fingerprint.
    pub resume: &'a dyn Fn(&str) -> Option<ResumeGame>,
    /// The host's Screen answer, by fingerprint.
    pub screen: &'a dyn Fn(&str) -> Option<Targets>,
}

/// What a plain click on the card of `e` asks for: its host, and trust on first use where its
/// advert offers it.
fn request_of(e: &HostEntry) -> ConnectRequest {
    ConnectRequest {
        host: e.host.clone(),
        pair_optional: e.pair_optional,
        ..ConnectRequest::default()
    }
}

/// The saved hosts' cards in the device's order, split into its bands. A host's pinned cards
/// follow it and read its live state; a pin whose preset is gone does not render. A card's
/// screen line is the host's, or its preset's where that decides (`Targets::card_line_under`).
/// This device's own host has one card, with no preset and no screen: nothing streams it.
pub fn saved_bands(
    entries: &[HostEntry],
    presets: &[Preset],
    settings: &Settings,
    live: &Live,
) -> Vec<Band> {
    let mut cards = Vec::new();
    for e in entries {
        let Some(k) = &e.record else {
            continue;
        };
        let local = e.local;
        let (playing, targets) = if k.fp_hex.is_empty() {
            (String::new(), None)
        } else {
            let screen = (!local).then(|| (live.screen)(&k.fp_hex)).flatten();
            ((live.playing)(&k.fp_hex), screen)
        };
        // One session per host: a host this device streams now has nothing to resume.
        let resume = (e.online && k.paired && !local && !live.sessions.contains_key(&e.key))
            .then(|| (live.resume)(&k.fp_hex))
            .flatten();
        let is_default = k.id.is_some() && settings.default_host.as_deref() == k.id.as_deref();
        let card = |pinned: Option<&Preset>, phase: Option<Phase>| {
            let bound = (k.preset_id.as_deref())
                .filter(|_| !local)
                .and_then(|id| presets.iter().find(|p| p.id == id));
            let mut request = request_of(e);
            request.preset = pinned.map(|p| p.id.clone());
            let chip = pinned.or(bound);
            let preset = chip.and_then(Preset::bound);
            CardModel {
                key: match pinned {
                    Some(p) => e.key.pinned(&p.id),
                    None => e.key.clone(),
                },
                name: k.name.clone(),
                address: format!("{}:{}", k.addr, k.port),
                os: k.os.clone(),
                status: Status::of(k, e.online, phase, &playing, settings.auto_wake, local),
                chip: chip.cloned(),
                screen: targets.as_ref().and_then(|t| t.card_line_under(preset)),
                kind: CardKind::Saved {
                    id: k.id.clone(),
                    paired: k.paired,
                    pinned: pinned.map(|p| (p.id.clone(), p.name.clone())),
                    is_default,
                    // Its picture comes from the host itself.
                    profile: k.profile.clone().filter(|_| k.answers()),
                    local,
                },
                request,
                resume: resume.clone(),
                last_used: k.last_used,
            }
        };
        // The session shows on the host's own card, never on a pinned one.
        cards.push(card(None, live.sessions.get(&e.key).copied()));
        for id in k.pinned_presets.iter().filter(|_| !local) {
            if let Some(p) = presets.iter().find(|p| &p.id == id) {
                cards.push(card(Some(p), None));
            }
        }
    }
    host_order::arrange(&mut cards, settings);
    let grouping = host_order::grouping(settings);
    let mut bands: Vec<Band> = Vec::new();
    for c in cards {
        let title = host_order::group_of(&c, grouping);
        match bands.last_mut() {
            Some(b) if b.title == title => b.cards.push(c),
            _ => bands.push(Band {
                title,
                cards: vec![c],
            }),
        }
    }
    bands
}

/// The cards of the hosts only advertised, in the order `entries` lists them. A card reads
/// Online only when its host answered the last sweep.
pub fn discovered_cards(
    entries: &[HostEntry],
    sessions: &HashMap<CardKey, Phase>,
) -> Vec<CardModel> {
    (entries.iter().filter(|e| e.record.is_none()))
        .map(|e| CardModel {
            status: match (sessions.get(&e.key), e.online) {
                (Some(Phase::Connecting), _) => Status::Connecting,
                (Some(Phase::Starting(s)), _) => Status::Starting(*s),
                (_, true) => Status::Online,
                (_, false) => Status::Offline,
            },
            key: e.key.clone(),
            name: e.host.name.clone(),
            address: format!("{}:{}", e.host.addr, e.host.port),
            os: e.os.clone(),
            chip: None,
            screen: None,
            kind: CardKind::Discovered(Found::of(e.pair_optional, e.online)),
            request: request_of(e),
            resume: None,
            last_used: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::{Adverts, DiscoveredHost, DiscoveryEvent};
    use crate::trust::{KnownHost, KnownHosts};
    use pf_l10n::client;

    /// The host list of `hosts` and `adverts`, where `online` is the sweep and `here` the
    /// loopback look.
    fn listed(
        hosts: &[KnownHost],
        adverts: &[DiscoveredHost],
        online: impl Fn(&CardKey) -> bool,
        here: impl Fn(&str) -> bool,
    ) -> Vec<HostEntry> {
        let mut folded = Adverts::default();
        for a in adverts {
            folded.fold(DiscoveryEvent::Resolved(a.clone()));
        }
        let known = KnownHosts {
            hosts: hosts.to_vec(),
        };
        pf_client_core::host_list::entries(&known, &folded, online, here)
    }

    fn host(name: &str, addr: &str, fp: &str) -> KnownHost {
        KnownHost {
            name: name.into(),
            addr: addr.into(),
            port: 9777,
            fp_hex: fp.into(),
            paired: !fp.is_empty(),
            ..Default::default()
        }
    }

    fn bands(hosts: &[KnownHost], presets: &[Preset], s: &Settings) -> Vec<Band> {
        let live = Live {
            sessions: &HashMap::new(),
            playing: &|fp| {
                if fp == "ab" {
                    "Hades".into()
                } else {
                    String::new()
                }
            },
            resume: &|fp| {
                (fp == "ab").then(|| ResumeGame {
                    id: "steam:1145360".into(),
                    title: "Hades".into(),
                })
            },
            screen: &|_| None,
        };
        let entries = listed(hosts, &[], |key| key.as_str() == "ab", |_| false);
        saved_bands(&entries, presets, s, &live)
    }

    #[test]
    fn a_pinned_card_follows_its_host_with_its_own_key() {
        let game = Preset {
            id: "g".into(),
            name: "Game".into(),
            accent: None,
            host_screen: None,
        };
        let mut desk = host("Desk", "10.0.0.2", "ab");
        desk.pinned_presets = vec!["g".into(), "gone".into()];
        let s = Settings {
            default_host: desk.id.clone(),
            ..Default::default()
        };
        let out = bands(&[desk], std::slice::from_ref(&game), &s);
        assert_eq!(out.len(), 1);
        let cards = &out[0].cards;
        assert_eq!(cards.len(), 2, "a pin whose preset is gone does not render");
        assert_eq!(cards[0].status, Status::Playing("Hades".into()));
        assert_eq!(cards[0].chip, None);
        assert_ne!(cards[0].key, cards[1].key);
        assert_eq!(cards[1].chip, Some(game));
        assert_eq!(cards[1].request.preset.as_deref(), Some("g"));
        for c in cards {
            let resume = c.resume.as_ref().map(|g| g.title.as_str());
            assert_eq!(resume, Some("Hades"), "a pin resumes with its preset");
            assert!(matches!(
                c.kind,
                CardKind::Saved {
                    is_default: true,
                    ..
                }
            ));
        }
    }

    #[test]
    fn grouping_splits_the_cards_into_bands() {
        let mut s = Settings::default();
        s.extra
            .insert(host_order::HOST_GROUPING_KEY.into(), "status".into());
        let out = bands(
            &[
                host("Den", "10.0.0.3", "cd"),
                host("Desk", "10.0.0.2", "ab"),
            ],
            &[],
            &s,
        );
        let titles: Vec<_> = out.iter().map(|b| b.title.as_deref()).collect();
        assert_eq!(titles, [Some("Online"), Some("Offline")]);
        assert_eq!(out[0].cards[0].name, "Desk");
    }

    #[test]
    fn a_saved_host_is_not_also_discovered() {
        let advert = |key: &str, fp: &str| DiscoveredHost {
            key: key.into(),
            fullname: format!("{key}._punktfunk._udp.local."),
            name: key.into(),
            addr: "10.0.0.9".into(),
            port: 9777,
            fp_hex: fp.into(),
            pq_hex: String::new(),
            pair: "optional".into(),
            mgmt_port: None,
            mac: Vec::new(),
            os: String::new(),
            wire: Vec::new(),
        };
        let adverts = [advert("saved", "ab"), advert("new", "ef")];
        let sessions = HashMap::new();
        let saved = [host("Desk", "10.0.0.2", "ab")];
        let entries = listed(&saved, &adverts, |_| true, |_| false);
        let cards = discovered_cards(&entries, &sessions);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].name, "new");
        assert!(cards[0].request.pair_optional);
        assert_eq!(cards[0].status, Status::Online);

        // By name whatever its case, as `clients/shared/host-row-vectors.json` lists them.
        let adverts = [advert("Zed", "12"), advert("new", "ef")];
        let cards = discovered_cards(&listed(&[], &adverts, |_| true, |_| false), &sessions);
        let names: Vec<&str> = cards.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["new", "Zed"]);
    }

    /// An unsaved host that did not answer the sweep stays listed and reads Offline; a
    /// click on it never wakes it, MAC or not.
    #[test]
    fn an_unsaved_host_that_does_not_answer_reads_offline() {
        let asleep = DiscoveredHost {
            key: "den".into(),
            fullname: "den._punktfunk._udp.local.".into(),
            name: "Den".into(),
            addr: "10.0.0.5".into(),
            port: 9777,
            fp_hex: "cd".into(),
            pq_hex: String::new(),
            pair: "required".into(),
            mgmt_port: None,
            mac: vec!["aa:bb:cc:dd:ee:ff".into()],
            os: String::new(),
            wire: Vec::new(),
        };
        let entries = listed(&[], &[asleep], |_| false, |_| false);
        let cards = discovered_cards(&entries, &HashMap::new());
        assert_eq!(cards.len(), 1, "still listed");
        assert_eq!(cards[0].status, Status::Offline);
        assert!(!cards[0].wake_first());
    }

    /// Two sessions show on their own cards, whatever phase each is in.
    #[test]
    fn each_card_shows_its_own_session() {
        let hosts = [
            host("Desk", "10.0.0.2", "ab"),
            host("Den", "10.0.0.3", "cd"),
            host("Lab", "10.0.0.4", "ef"),
        ];
        let sessions: HashMap<CardKey, Phase> = [
            (hosts[0].card_key(), Phase::Streaming),
            (hosts[1].card_key(), Phase::Connecting),
        ]
        .into_iter()
        .collect();
        let live = Live {
            sessions: &sessions,
            playing: &|_| String::new(),
            resume: &|_| None,
            screen: &|_| None,
        };
        let entries = listed(&hosts, &[], |_| false, |_| false);
        let status = |name: &str| {
            saved_bands(&entries, &[], &Settings::default(), &live)
                .iter()
                .flat_map(|b| &b.cards)
                .find(|c| c.name == name)
                .map(|c| c.status.clone())
        };
        assert_eq!(status("Desk"), Some(Status::Streaming));
        assert_eq!(status("Den"), Some(Status::Connecting));
        assert_eq!(status("Lab"), Some(Status::Offline));
    }

    /// Every card of a host names its screen; a card whose preset pins one the host can give
    /// names the preset's.
    #[test]
    fn a_card_names_its_screen_or_its_presets() {
        let mut desk = host("Desk", "10.0.0.2", "ab");
        desk.pinned_presets = vec!["g".into(), "c".into()];
        let preset = |id: &str, name: &str, host_screen: Option<&str>| Preset {
            id: id.into(),
            name: name.into(),
            accent: None,
            host_screen: host_screen.map(String::from),
        };
        let presets = [
            preset("g", "Game", None),
            preset("c", "Couch", Some("main")),
        ];
        let roles: Targets = serde_json::from_str(
            r#"{"targets": [{"id": "own"}],
               "role": {"yours": "second", "host_default": "only", "offered": ["only", "main", "second"]}}"#,
        )
        .unwrap();
        let live = Live {
            sessions: &HashMap::new(),
            playing: &|_| String::new(),
            resume: &|_| None,
            screen: &|fp| (fp == "ab").then(|| roles.clone()),
        };
        let entries = listed(&[desk], &[], |_| false, |_| false);
        let out = saved_bands(&entries, &presets, &Settings::default(), &live);
        let lines: Vec<_> = out[0].cards.iter().map(|c| c.screen.as_deref()).collect();
        let (second, main) = (client::screen_role_second(), client::screen_role_main());
        assert_eq!(lines, [Some(second), Some(second), Some(main)]);
    }

    /// This device's own host is one card: "This device", no preset, no screen, no pinned
    /// cards, and a click that never wakes or dials.
    #[test]
    fn this_devices_host_is_one_card_that_streams_nothing() {
        let mut desk = host("Desk", "10.0.0.2", "ab");
        desk.pinned_presets = vec!["g".into()];
        desk.preset_id = Some("g".into());
        desk.mac = vec!["aa:bb:cc:dd:ee:ff".into()];
        let game = Preset {
            id: "g".into(),
            name: "Game".into(),
            accent: None,
            host_screen: None,
        };
        let roles: Targets = serde_json::from_str(
            r#"{"targets": [{"id": "own"}],
               "role": {"yours": "second", "host_default": "only", "offered": ["only", "main", "second"]}}"#,
        )
        .unwrap();
        let sessions = HashMap::new();
        let cards = |online: &dyn Fn(&CardKey) -> bool| {
            let live = Live {
                sessions: &sessions,
                playing: &|_| String::new(),
                resume: &|_| None,
                screen: &|_| Some(roles.clone()),
            };
            let entries = listed(std::slice::from_ref(&desk), &[], online, |fp| fp == "ab");
            saved_bands(
                &entries,
                std::slice::from_ref(&game),
                &Settings::default(),
                &live,
            )
            .remove(0)
            .cards
        };
        let awake = cards(&|key| key.as_str() == "ab");
        assert_eq!(awake.len(), 1, "no pinned card");
        assert_eq!(awake[0].status, Status::Here);
        assert_eq!((&awake[0].chip, &awake[0].screen), (&None, &None));
        assert!(awake[0].local());
        let asleep = cards(&|_| false);
        assert_eq!(asleep[0].status, Status::Offline);
        assert!(!asleep[0].wake_first(), "never woken from here");
    }
}
