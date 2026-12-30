//! The known-hosts store: pinned records, the trust decisions that write them, and what
//! adverts and connects teach them.

use super::{config_dir, load_json_or_default, read_json, write_atomic};
use crate::connect::CardKey;
use crate::host_list::{same_host, Adverts};
use crate::presets::{PresetsFile, StreamPreset};
use anyhow::Result;
use punktfunk_core::discovery::DiscoveredHost;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

/// One trusted host: pinned cert fingerprint, how trust was granted, last-reached address.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct KnownHost {
    pub name: String,
    pub addr: String,
    pub port: u16,
    /// SHA-256 of the host certificate, lowercase hex — the pin for later connects. It names the
    /// record for good, also once the host's pin has moved to [`Self::pq_pin`]. A record a join
    /// made has no such pin and is named by [`JOINED_KEY`] and its `pq_pin`:
    /// [`Self::p256_pin`] is the pin alone.
    pub fp_hex: String,
    /// SHA-256 of the host's ML-DSA-87 certificate, lowercase hex, from the host's answer to
    /// this client's offer. Empty before.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pq_pin: String,
    /// A connect succeeded on `pq_pin`: the host is dialed on nothing else.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pq_confirmed: bool,
    /// True if trust came from the SPAKE2 PIN ceremony (vs. trust-on-first-use).
    pub paired: bool,
    /// Unix seconds of the last successful connect. `default` so older stores load.
    #[serde(default)]
    pub last_used: Option<u64>,
    /// Wake-on-LAN MACs (`aa:bb:cc:dd:ee:ff`) learned from mDNS `mac` TXT while online,
    /// so we can wake a host that has stopped advertising. `default`; empty until learned.
    #[serde(default)]
    pub mac: Vec<String>,
    /// OS-identity chain (`windows` | `macos` | `linux[/<family>][/<id>]`) from mDNS `os`
    /// TXT, so the card icon survives sleep. `default`; elided when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub os: String,
    /// Management-API port (mDNS `mgmt` TXT), distinct from `port` (native QUIC). Persisted
    /// so a host that moved off the default stays reachable once the advert is gone. `None` =
    /// never learned; resolve via [`KnownHost::effective_mgmt_port`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mgmt_port: Option<u16>,
    /// Share this machine's clipboard with this host (design/clipboard-and-file-transfer.md).
    /// Per-host, not global. Default off; the host must also advertise `HOST_CAP_CLIPBOARD`.
    #[serde(default)]
    pub clipboard_sync: bool,
    /// The player's pick: dial and probe `addr` alone, never follow the host to another
    /// address. A host on two networks, such as a direct link beside the LAN, stays put.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_addr: bool,
    /// Default settings preset for a plain click (design/client-settings-profiles.md).
    /// `None` or a deleted id → global defaults; a dangling binding never blocks a connect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_id: Option<String>,
    /// Extra preset cards for this host; order = card order. Presentation only — not
    /// the default (`preset_id`). Duplicates and dangling ids are dropped at resolve.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_presets: Vec<String>,
    /// Library title id → preset id: what a launch of that title streams with, beating
    /// `preset_id`. Keyed here rather than in the catalog for the §4.1 reason the host
    /// binding is — the catalog owns no host keys, and a title id is only unique per host.
    /// Dangling ids resolve to nothing, exactly like a dangling `preset_id`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub game_presets: BTreeMap<String, String>,
    /// Stable record id, minted lazily, never rewritten. Survives rename and DHCP.
    /// A UI card finds its record by it ([`KnownHosts::index_of_card`]); trust lookups stay
    /// keyed by `fp_hex` / `addr:port`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Addresses this host left or was advertised at, newest first, at most
    /// [`PREV_ADDRS_MAX`]. A host lives at more than one — its LAN lease at home, a
    /// Tailscale address anywhere — so when `addr` goes silent `probe_known` asks these too,
    /// and moves there only when the pin answers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prev_addrs: Vec<String>,
    /// Addresses the player gave this host, oldest first. `probe_known` asks them beside
    /// `prev_addrs`; only the player removes one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_addrs: Vec<AddedAddr>,
    /// The profile this device plays as on this box ([`crate::profiles::picker_decision`]).
    /// Not `profile_id`: that key is the pre-rename spelling of `preset_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<crate::profiles::ProfilePick>,
    /// The name the host last advertised. While `name` equals it, the card follows the
    /// host's renames; a name the player typed differs and stays. Empty until learned.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub advert_name: String,
    /// The invite this host is joined through. A host that has one is never dialed at `addr`,
    /// which stays for the day the invite has ended and is empty for a host only ever joined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<Box<super::HostInvite>>,
}

/// Starts the [`KnownHost::fp_hex`] of a host this device has only ever joined. A join proves
/// the ML-DSA-87 key and no P-256 one, so the record holds no P-256 pin. With this in front its
/// key is no hex, so it parses as no pin and equals no certificate's fingerprint.
pub(crate) const JOINED_KEY: &str = "pq:";

/// Pre-rename binding keys (`design/preset-rename.md`): read when the new key is absent,
/// and written beside it so a client older than the rename keeps its bindings.
const LEGACY_HOST_KEYS: [(&str, &str); 3] = [
    ("preset_id", "profile_id"),
    ("pinned_presets", "pinned_profiles"),
    ("game_presets", "game_profiles"),
];

impl<'de> Deserialize<'de> for KnownHost {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut v = serde_json::Value::deserialize(d)?;
        if let Some(host) = v.as_object_mut() {
            for (new, old) in LEGACY_HOST_KEYS {
                // The new key wins: only this client writes it, and always beside an equal
                // old one, so a record carrying it was last saved here.
                if let Some(legacy) = host.remove(old) {
                    host.entry(new).or_insert(legacy);
                }
            }
        }
        KnownHost::deserialize(v).map_err(serde::de::Error::custom)
    }
}

impl Serialize for KnownHost {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut v = KnownHost::serialize(self, serde_json::value::Serializer)
            .map_err(serde::ser::Error::custom)?;
        if let Some(host) = v.as_object_mut() {
            for (new, old) in LEGACY_HOST_KEYS {
                if let Some(value) = host.get(new).cloned() {
                    host.insert(old.into(), value);
                }
            }
        }
        v.serialize(s)
    }
}

/// One line of a host's Addresses list ([`KnownHost::addr_rows`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddrRow {
    pub addr: String,
    pub port: u16,
    /// The address the host is dialled at.
    pub in_use: bool,
    /// One the player gave. The others are where the host was found.
    pub added: bool,
}

impl AddrRow {
    /// The address as a person types it: the port only when it is not the default one, an
    /// IPv6 address then in brackets.
    pub fn text(&self) -> String {
        match (self.port, self.addr.contains(':')) {
            (crate::deeplink::DEFAULT_PORT, _) => self.addr.clone(),
            (port, true) => format!("[{}]:{port}", self.addr),
            (port, false) => format!("{}:{port}", self.addr),
        }
    }

    /// What the list says under the address: who gave it, and whether it is the one in use.
    pub fn label(&self) -> &'static str {
        match (self.added, self.in_use) {
            (true, true) => pf_l10n::client::hosts_address_added_in_use(),
            (true, false) => pf_l10n::client::hosts_address_added(),
            (false, true) => pf_l10n::client::hosts_address_in_use(),
            (false, false) => pf_l10n::client::hosts_address_found(),
        }
    }
}

/// How many left-behind addresses a host keeps.
pub const PREV_ADDRS_MAX: usize = 3;

/// An address the player gave a host, with its own port: a router may forward another one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedAddr {
    pub addr: String,
    pub port: u16,
}

impl Default for KnownHost {
    /// Blank record with a fresh stable id — construction sites use
    /// `KnownHost { name, addr, port, ..Default::default() }`, so a new field here cannot
    /// silently omit it.
    fn default() -> KnownHost {
        KnownHost {
            name: String::new(),
            addr: String::new(),
            port: 9777,
            fp_hex: String::new(),
            pq_pin: String::new(),
            pq_confirmed: false,
            paired: false,
            last_used: None,
            mac: Vec::new(),
            os: String::new(),
            mgmt_port: None,
            clipboard_sync: false,
            keep_addr: false,
            preset_id: None,
            pinned_presets: Vec::new(),
            game_presets: BTreeMap::new(),
            id: Some(crate::presets::new_record_uuid()),
            prev_addrs: Vec::new(),
            added_addrs: Vec::new(),
            profile: None,
            advert_name: String::new(),
            invite: None,
        }
    }
}

impl KnownHost {
    /// Where else this host is asked when its address is silent: the addresses the player gave
    /// it, then the ones it left. A host with no pin is named by its address, and one that keeps
    /// its address is pinned to it, so neither is asked anywhere else.
    pub fn elsewhere(&self) -> Vec<(String, u16)> {
        if self.keep_addr || self.fp_hex.is_empty() {
            return Vec::new();
        }
        let given = self.added_addrs.iter().map(|a| (a.addr.clone(), a.port));
        let left = self.prev_addrs.iter().map(|a| (a.clone(), self.port));
        given.chain(left).collect()
    }

    /// The key this host's card and its probe result go by ([`CardKey::of`]).
    pub fn card_key(&self) -> CardKey {
        CardKey::of(self)
    }

    /// The host's P-256 pin. `None` for a record saved by address alone and for one a join made.
    pub fn p256_pin(&self) -> Option<&str> {
        (!self.fp_hex.is_empty() && !self.only_joined()).then_some(&self.fp_hex)
    }

    /// Whether only a join ever proved this host, so its record holds no P-256 pin.
    fn only_joined(&self) -> bool {
        self.fp_hex.starts_with(JOINED_KEY)
    }

    /// Learned mgmt port, else the compiled-in default. Library/art calls must use this, not
    /// [`crate::library::DEFAULT_MGMT_PORT`] — that constant is the fallback, not the answer.
    pub fn effective_mgmt_port(&self) -> u16 {
        self.mgmt_port.unwrap_or(crate::library::DEFAULT_MGMT_PORT)
    }

    /// Whether the host answers this device's requests: its games, profiles, screens and power.
    /// It answers a paired device alone, and a host with an invite has no address to ask at.
    pub fn answers(&self) -> bool {
        self.paired && self.invite.is_none()
    }

    /// Whether a click connects: `false` once the host's invite ended.
    pub fn joins(&self) -> bool {
        !self.invite.as_ref().is_some_and(|i| i.ended)
    }

    /// Re-point at `addr:port`, remembering the address it leaves. `false`, and nothing
    /// changed, when already there. An address the player gave stays in `added_addrs` with
    /// its own port, so it is not kept a second time.
    pub fn move_to(&mut self, addr: &str, port: u16) -> bool {
        if self.addr == addr && self.port == port {
            return false;
        }
        let left_added = self.is_added(&self.addr, self.port);
        let old = std::mem::replace(&mut self.addr, addr.to_string());
        self.prev_addrs.retain(|a| a != addr && *a != old);
        if old != addr && !old.is_empty() && !left_added {
            self.prev_addrs.insert(0, old);
        }
        self.prev_addrs.truncate(PREV_ADDRS_MAX);
        self.port = port;
        true
    }

    /// Whether the player gave this host `addr:port`.
    pub fn is_added(&self, addr: &str, port: u16) -> bool {
        (self.added_addrs.iter()).any(|a| a.addr == addr && a.port == port)
    }

    /// Keep `addr:port` as an address the player gave this host. The host stays where it
    /// answers: the sweep moves it. `false` when already kept.
    pub fn add_addr(&mut self, addr: &str, port: u16) -> bool {
        if addr.is_empty() || self.is_added(addr, port) {
            return false;
        }
        self.prev_addrs.retain(|a| a != addr);
        self.added_addrs.push(AddedAddr {
            addr: addr.to_string(),
            port,
        });
        true
    }

    /// Take an address typed into the host's Addresses list; no `port` is the host's own. A
    /// host with a pin keeps it beside the one in use, and the sweep moves there when the
    /// host answers. A host with no pin is asked at one address only, so it moves there and
    /// forgets the one it had: nothing ever answered there as this host.
    pub fn give_addr(&mut self, addr: &str, port: Option<u16>) -> bool {
        let port = port.unwrap_or(self.port);
        if !self.fp_hex.is_empty() {
            return self.add_addr(addr, port);
        }
        let old = self.addr.clone();
        let changed = self.apply_edit(&HostEdit {
            addr: Some(addr.to_string()),
            port: Some(port),
            ..Default::default()
        });
        self.prev_addrs.retain(|a| *a != old);
        changed
    }

    /// Drop an address the player gave. The host stays where it is. `false` when not kept.
    pub fn remove_addr(&mut self, addr: &str, port: u16) -> bool {
        let before = self.added_addrs.len();
        (self.added_addrs).retain(|a| !(a.addr == addr && a.port == port));
        self.added_addrs.len() != before
    }

    /// The host's addresses as its page lists them: the one in use, then the ones the player
    /// gave, then the ones the host left, which share its port. A host only ever joined through
    /// an invite has none in use.
    pub fn addr_rows(&self) -> Vec<AddrRow> {
        let row = |addr: &str, port: u16, in_use: bool| AddrRow {
            addr: addr.to_string(),
            port,
            in_use,
            added: self.is_added(addr, port),
        };
        let here = |addr: &str, port: u16| addr == self.addr && port == self.port;
        let in_use = (!self.addr.is_empty()).then(|| row(&self.addr, self.port, true));
        let mut rows = Vec::from_iter(in_use);
        let added = self.added_addrs.iter();
        rows.extend(
            added
                .filter(|a| !here(&a.addr, a.port))
                .map(|a| row(&a.addr, a.port, false)),
        );
        let left = self.prev_addrs.iter();
        rows.extend(
            left.filter(|a| !here(a, self.port) && !self.is_added(a, self.port))
                .map(|a| row(a, self.port, false)),
        );
        rows
    }

    /// Take over what the placeholder `old` held that this record lacks: a typed name over a
    /// synthesised one, MACs, OS, ports, presets, the profile, and its address as one the
    /// player gave, which the address of a record with no pin always is. Not carried: `paired`
    /// and `clipboard_sync`, which are decisions about a certificate, and the stable id, so a
    /// link never retargets.
    fn absorb(&mut self, old: KnownHost) {
        if (self.name.is_empty() || self.name == self.addr)
            && !old.name.is_empty()
            && old.name != old.addr
        {
            self.name = old.name;
        }
        if self.mac.is_empty() {
            self.mac = old.mac;
        }
        if self.os.is_empty() {
            self.os = old.os;
        }
        if self.mgmt_port.is_none() {
            self.mgmt_port = old.mgmt_port;
        }
        if self.preset_id.is_none() {
            self.preset_id = old.preset_id;
        }
        if self.pinned_presets.is_empty() {
            self.pinned_presets = old.pinned_presets;
        }
        if self.game_presets.is_empty() {
            self.game_presets = old.game_presets;
        }
        if self.profile.is_none() {
            self.profile = old.profile;
        }
        if self.last_used.is_none() {
            self.last_used = old.last_used;
        }
        self.keep_addr |= old.keep_addr;
        self.add_addr(&old.addr, old.port);
        for a in old.added_addrs {
            self.add_addr(&a.addr, a.port);
        }
    }

    /// Take `advertised` as the host's own name. `name` moves with it only while it is still
    /// the name the host last advertised, so a name the player typed stays. `true` if
    /// anything changed.
    pub fn follow_advert_name(&mut self, advertised: &str) -> bool {
        if advertised.is_empty() || self.advert_name == advertised {
            return false;
        }
        if !self.advert_name.is_empty() && self.name == self.advert_name {
            self.name = advertised.to_string();
        }
        self.advert_name = advertised.to_string();
        true
    }

    /// Drop both pins, and the invite that joins by them, and keep the record: the next connect
    /// pairs again. Returns the fingerprint it leaves, which the host's caches are keyed on.
    pub fn unpair(&mut self) -> String {
        self.paired = false;
        (self.pq_pin, self.pq_confirmed) = (String::new(), false);
        self.invite = None;
        std::mem::take(&mut self.fp_hex)
    }

    /// Pins that still exist, in card order, no duplicates. Dangling ids disappear —
    /// a pin is presentation state, never an error.
    pub fn resolved_pins<'a>(&self, catalog: &'a PresetsFile) -> Vec<&'a StreamPreset> {
        let mut out: Vec<&StreamPreset> = Vec::new();
        for id in &self.pinned_presets {
            if out.iter().any(|p| p.id == *id) {
                continue;
            }
            if let Some(p) = catalog.find_by_id(id) {
                out.push(p);
            }
        }
        out
    }

    /// Pin (`on`) or unpin preset `id`'s tile. A new pin goes to the end of the list, and a pin
    /// already there keeps its place. `true` if anything changed.
    pub fn set_pinned(&mut self, id: &str, on: bool) -> bool {
        if self.pinned_presets.iter().any(|x| x == id) == on {
            return false;
        }
        if on {
            self.pinned_presets.push(id.to_string());
        } else {
            self.pinned_presets.retain(|x| x != id);
        }
        true
    }

    /// This title's binding, if it has one. Not resolved against the catalog here —
    /// [`resolve_preset`](crate::settings::resolve_preset) drops a dangling id, the same
    /// way it does for `preset_id`.
    pub fn preset_for_game(&self, game_id: &str) -> Option<&str> {
        self.game_presets.get(game_id).map(String::as_str)
    }

    /// Bind (or with `None`, clear) a title's preset. Idempotent, and a clear removes
    /// the key rather than storing an empty one — the map is skipped when serialising,
    /// so an unbound host keeps writing no `game_presets` at all.
    pub fn bind_game_preset(&mut self, game_id: &str, preset_id: Option<&str>) {
        match preset_id {
            Some(id) => drop(
                self.game_presets
                    .insert(game_id.to_string(), id.to_string()),
            ),
            None => drop(self.game_presets.remove(game_id)),
        }
    }

    /// Apply a person's edit. An address or port change goes through
    /// [`move_to`](Self::move_to), so the address it leaves stays a probe candidate. The new
    /// address is one the player gave, in place of the one edited when that was theirs too. A
    /// blank name or address is no edit. `true` if anything changed.
    pub fn apply_edit(&mut self, edit: &HostEdit) -> bool {
        let mut changed = false;
        if let Some(name) = edit
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
        {
            changed |= self.name != name;
            self.name = name.to_string();
        }
        let addr = edit
            .addr
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .unwrap_or(&self.addr)
            .to_string();
        let port = edit.port.unwrap_or(self.port);
        if addr != self.addr || port != self.port {
            let (old, old_port) = (self.addr.clone(), self.port);
            (self.added_addrs).retain(|a| !(a.addr == old && a.port == old_port));
            self.add_addr(&addr, port);
        }
        changed |= self.move_to(&addr, port);
        if let Some(macs) = &edit.macs {
            changed |= self.mac != *macs;
            self.mac = macs.clone();
        }
        changed
    }
}

/// A person's edit of a saved host: the Add and Edit forms' fields, already validated by
/// [`HostEdit::parse`]. `None` leaves a field as stored. An empty `macs` clears them — a person
/// may, where an advert may only teach one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostEdit {
    pub name: Option<String>,
    pub addr: Option<String>,
    pub port: Option<u16>,
    pub macs: Option<Vec<String>>,
    /// An advertised pin to save the host under (`hosts add --fp`). Only
    /// [`KnownHosts::add`] reads it; an edit never re-pins a record.
    pub fp: Option<String>,
    /// The ML-DSA-87 fingerprint advertised beside `fp` (`hosts add --pq`). It lands only where
    /// `fp` does, on a record that had no pin.
    pub pq: Option<[u8; 32]>,
}

/// What [`KnownHosts::add`] did to the store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddOutcome {
    /// A new record: a placeholder, or pinned to the offered fingerprint.
    Added,
    /// The placeholder at this address took the offered fingerprint.
    Pinned,
    /// The record pinned to the offered fingerprint moved here from `from` (`addr:port`).
    Moved { from: String },
    /// The placeholder at this address took a typed name, port or MACs.
    Edited,
    /// Already saved as asked. Not an error: a panel retrying a save finds this state.
    Unchanged,
}

/// What asking one saved host found ([`super::ask_known`]): where it answers as itself and,
/// for a record saved by address alone, the certificate that answered there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answered {
    pub at: Option<(String, u16)>,
    pub who: Option<String>,
}

/// What [`KnownHosts::add_answering`] did with a typed address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypedAdd {
    /// A saved host answered there, so the address went onto its card, named here. `changed`
    /// is false when that card already held it.
    Joined { name: String, changed: bool },
    /// It was saved as [`KnownHosts::add`] reports.
    Saved(AddOutcome),
}

/// Which connection field a typed value failed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostField {
    Addr,
    Port,
    Macs,
}

/// A typed value the store would refuse, and the sentence that says so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field: HostField,
    pub message: String,
}

impl HostEdit {
    /// The connection fields' text as an edit. A pasted `host:port` address wins over the port
    /// field, and a blank port is [`crate::deeplink::DEFAULT_PORT`]. `name` and `fp` stay `None`.
    pub fn parse(addr: &str, port: &str, macs: &str) -> Result<HostEdit, FieldError> {
        let at = |field| move |message| FieldError { field, message };
        let (addr, spelled) = Self::parse_address(addr).map_err(at(HostField::Addr))?;
        let port = Self::parse_port(port).map_err(at(HostField::Port))?;
        let macs = Self::parse_macs(macs).map_err(at(HostField::Macs))?;
        Ok(HostEdit {
            addr: Some(addr),
            port: Some(spelled.unwrap_or(port)),
            macs: Some(macs),
            ..Default::default()
        })
    }

    /// A console form's entry, whose port is already a number. The address is stored bare, as
    /// [`Self::parse`] stores it, and a pasted port wins. Text that reads as no host stays as
    /// typed.
    pub fn typed(name: String, addr: String, port: u16) -> HostEdit {
        let (addr, port) = match Self::parse_address(&addr) {
            Ok((addr, spelled)) => (addr, spelled.unwrap_or(port)),
            Err(_) => (addr, port),
        };
        HostEdit {
            name: Some(name),
            addr: Some(addr),
            port: Some(port),
            ..Default::default()
        }
    }

    /// The address field: trimmed, a pasted `host:port` split. `Err` is the sentence to show.
    pub fn parse_address(text: &str) -> Result<(String, Option<u16>), String> {
        let addr = text.trim();
        if addr.is_empty() {
            return Err(pf_l10n::client::hosts_error_address_empty().into());
        }
        crate::deeplink::split_host_port(addr)
            .ok_or_else(|| pf_l10n::client::hosts_error_address_invalid(addr))
    }

    /// The port field; blank is [`crate::deeplink::DEFAULT_PORT`].
    pub fn parse_port(text: &str) -> Result<u16, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(crate::deeplink::DEFAULT_PORT);
        }
        text.parse::<u16>()
            .ok()
            .filter(|&p| p != 0)
            .ok_or_else(|| pf_l10n::client::hosts_error_port_invalid(text))
    }

    /// The Wake-on-LAN field: a list, or empty to clear it.
    pub fn parse_macs(text: &str) -> Result<Vec<String>, String> {
        crate::wol::parse_mac_list(text).map_err(pf_l10n::client::hosts_error_mac_invalid)
    }
}

// The pin's type is in the `quic` half of punktfunk-core, which wasm leaves out.
#[cfg(not(target_family = "wasm"))]
impl KnownHost {
    /// The host's ML-DSA-87 pin as this record holds it, `Confirmed` once a dial landed on it.
    pub fn pq(&self) -> Option<punktfunk_core::client::PqPin> {
        use punktfunk_core::client::PqPin;
        super::parse_hex32(&self.pq_pin).map(|pin| match self.pq_confirmed {
            true => PqPin::Confirmed(pin),
            false => PqPin::Pending(pin),
        })
    }

    /// Hold `pin` as the host's ML-DSA-87 pin. `None` drops it.
    pub fn set_pq(&mut self, pin: Option<punktfunk_core::client::PqPin>) {
        use punktfunk_core::client::PqPin;
        self.pq_pin = pin
            .map(|p| super::hex(&p.fingerprint()))
            .unwrap_or_default();
        self.pq_confirmed = matches!(pin, Some(PqPin::Confirmed(_)));
    }
}

impl KnownHost {
    /// Whether a host showing `fp`, its name, and `pq`, its ML-DSA-87 fingerprint, is this
    /// record: the names agree or the ML-DSA-87 pins do ([`same_pin`]). `None` when neither
    /// pair has both sides, and then only the address may decide. Never a host only ever joined:
    /// it was met through its invite, and anyone on the network may advertise its public pin.
    pub fn names(&self, fp: &str, pq: &str) -> Option<bool> {
        if self.only_joined() {
            return Some(false);
        }
        match (same_pin(&self.fp_hex, fp), same_pin(&self.pq_pin, pq)) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (name, pin) => name.or(pin),
        }
    }
}

/// The identity rule, in one place: whether two fingerprints name one host. `Some` when
/// both sides have one, and then the address is not asked: both OS installs of a dual-boot
/// box answer at one lease with a certificate each. `None` when a side has none — an empty
/// fingerprint is not a key — and only then may a caller go by address. Hex case is not
/// part of a pin.
pub fn same_pin(a: &str, b: &str) -> Option<bool> {
    (!a.is_empty() && !b.is_empty()).then(|| a.eq_ignore_ascii_case(b))
}

thread_local! {
    /// Set while this thread holds a store lock. A second lock on the sidecar would wait on
    /// the first for ever, so a nested edit runs under the outer one. One flag for every
    /// store: a thread holding one lock takes no other, so two processes never wait in a ring.
    // Already `const`; clippy flags it anyway on an Android target.
    #[allow(clippy::missing_const_for_thread_local)]
    static LOCK_HELD: Cell<bool> = const { Cell::new(false) };
}

/// A store's lock across processes, held for one read, apply, save: the saved hosts, the
/// settings file and the identity key each have one. It sits on a sidecar file: a save
/// renames a new file over the store, so a lock on the store would stay with the file that
/// was replaced. Best effort: where it can't be taken, the edit still runs. The wait has no
/// deadline; the OS frees the lock of a holder that dies.
pub(crate) struct StoreLock {
    file: Option<File>,
    nested: bool,
}

impl StoreLock {
    pub(crate) fn take(store: &Path) -> StoreLock {
        let nested = LOCK_HELD.replace(true);
        let file = if nested { None } else { Self::lock(store) };
        StoreLock { file, nested }
    }

    /// The sidecar, locked. Opened read-only when it exists: a lock needs no write access,
    /// and the file may be another user's (the Decky backend runs the CLI as root).
    /// `File::lock` is 1.89, past the workspace `rust-version`; the toolchain pin is 1.96.
    #[clippy::msrv = "1.89"]
    fn lock(store: &Path) -> Option<File> {
        let mut name = store.file_name()?.to_os_string();
        name.push(".lock");
        let path = store.with_file_name(name);
        let create = || {
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
        };
        let file = File::open(&path).or_else(|_| create()).ok()?;
        file.lock().ok()?;
        Some(file)
    }
}

impl Drop for StoreLock {
    #[clippy::msrv = "1.89"]
    fn drop(&mut self) {
        // Windows frees a closed handle's lock late; unlock so the next writer is not kept.
        if let Some(file) = &self.file {
            let _ = file.unlock();
        }
        LOCK_HELD.set(self.nested);
    }
}

/// Size, modification time and unix inode of a store's files, and how many known-hosts and
/// preset saves this process has made: whether a re-read could find anything new. Equal stamps
/// mean no save landed between them, except two same-size saves by another process inside one
/// clock tick to a file that keeps its inode: on Windows, or a save written in place. A save
/// renames a new file over the old one, which on unix always brings a new inode. A missing file
/// is a stamp of its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileStamp(Vec<Option<(u64, Option<std::time::SystemTime>, u64)>>, u64);

/// Known-hosts and preset-catalog saves by this process.
static SAVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl FileStamp {
    /// Take `paths`' stamp into `self`; `true` when it differs from the one held. A fresh
    /// `FileStamp::default()` matches no file, so its first call is always `true`. The save
    /// count is read first, so a save during the stamp shows at the next call.
    pub(crate) fn moved(&mut self, paths: &[&Path]) -> bool {
        let saves = SAVES.load(std::sync::atomic::Ordering::SeqCst);
        let files = (paths.iter())
            .map(|p| {
                let meta = std::fs::metadata(p).ok()?;
                #[cfg(unix)]
                let inode = std::os::unix::fs::MetadataExt::ino(&meta);
                #[cfg(not(unix))]
                let inode = 0;
                Some((meta.len(), meta.modified().ok(), inode))
            })
            .collect();
        std::mem::replace(self, FileStamp(files, saves)) != *self
    }

    /// This process wrote a store. Call after the write lands.
    pub(crate) fn saved() {
        SAVES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct KnownHosts {
    #[serde(deserialize_with = "super::invite::joinable")]
    pub hosts: Vec<KnownHost>,
}

impl KnownHosts {
    fn path() -> Result<PathBuf> {
        Ok(config_dir()?.join("client-known-hosts.json"))
    }

    /// [`load`](Self::load), or `None` while the file is as `seen` recorded it. The stamp is
    /// taken before the read, so a save in between shows on the next call.
    pub fn load_if_changed(seen: &mut FileStamp) -> Option<KnownHosts> {
        let path = Self::path().ok()?;
        seen.moved(&[&path]).then(Self::load)
    }

    /// The store, minting ids on records that lack one. The mint is a write, so it is
    /// redone under the lock on the store as it is then: two processes minting from one
    /// read would each save their own ids. A read-only dir re-mints in memory.
    pub fn load() -> KnownHosts {
        let mut k = Self::read();
        if !k.mint_missing_ids() {
            return k;
        }
        Self::update(|fresh| KnownHosts {
            hosts: fresh.hosts.clone(),
        })
        .unwrap_or(k)
    }

    /// The store as on disk — no mint, so no write and no lock.
    pub fn read() -> KnownHosts {
        Self::path()
            .map(|p| load_json_or_default(&p))
            .unwrap_or_default()
    }

    /// Mint a stable id on every record that lacks one. `true` = needs persisting.
    /// Idempotent: a store that has been through it once is byte-identical.
    pub fn mint_missing_ids(&mut self) -> bool {
        let mut minted = false;
        for h in &mut self.hosts {
            if h.id.as_deref().is_none_or(str::is_empty) {
                h.id = Some(crate::presets::new_record_uuid());
                minted = true;
            }
        }
        minted
    }

    /// Only [`locked_at`](Self::locked_at) writes the store: a write outside the lock can
    /// drop another process's edit.
    fn save_at(&self, p: &Path) -> Result<()> {
        std::fs::create_dir_all(p.parent().unwrap())?;
        // Temp+rename: losing this file to a torn write costs the user every pairing.
        write_atomic(p, serde_json::to_string_pretty(self)?.as_bytes())?;
        FileStamp::saved();
        // Omarchy menu mirrors this store; this is the one door every mutation walks.
        // No-op unless `--omarchy-menu on` — a scoped test HOME never has that.
        // `desktop` too: `trust` is portable, and a TV build has no omarchy_menu to call.
        #[cfg(all(desktop, target_os = "linux"))]
        crate::omarchy_menu::sync_if_enabled();
        Ok(())
    }

    /// One edit of the store at `path`, alone: under the lock, re-read, run `f`, and write
    /// when it returns `true` beside its result. Another process's edit lands before or
    /// after this one, never in between. A store that exists but can't be read refuses the
    /// edit, so no save replaces it.
    fn locked_at<R>(path: &Path, f: impl FnOnce(&mut KnownHosts) -> (bool, R)) -> Result<R> {
        let _lock = StoreLock::take(path);
        let mut known: KnownHosts = read_json(path)?.unwrap_or_default();
        let (write, r) = f(&mut known);
        if write {
            known.save_at(path)?;
        }
        Ok(r)
    }

    /// Re-read the store, apply `f`, save, all under the store's lock: an edit that keeps
    /// what another process wrote. Records that lack an id get one in the same write.
    pub fn update<R>(f: impl FnOnce(&mut KnownHosts) -> R) -> Result<R> {
        Self::locked_at(&Self::path()?, |known| {
            known.mint_missing_ids();
            (true, f(known))
        })
    }

    /// [`update`](Self::update) for an edit that may come to nothing: `None` from `f` (no
    /// such record, nothing changed, a refusal) leaves the file alone.
    pub fn update_if<R>(f: impl FnOnce(&mut KnownHosts) -> Option<R>) -> Result<Option<R>> {
        Self::locked_at(&Self::path()?, |known| {
            let minted = known.mint_missing_ids();
            let r = f(known);
            (minted || r.is_some(), r)
        })
    }

    /// The record pinned to `fp_hex`, by [`same_pin`]: an empty fingerprint finds nothing.
    pub fn find_by_fp(&self, fp_hex: &str) -> Option<&KnownHost> {
        self.hosts
            .iter()
            .find(|h| same_pin(&h.fp_hex, fp_hex) == Some(true))
    }

    /// Hand the record pinned to `fp_hex` to `f`, and save when `f` says it changed.
    /// No-op, and no disk write, for an empty or unstored fingerprint.
    fn update_by_fp(fp_hex: &str, f: impl FnOnce(&mut KnownHost) -> bool) {
        if fp_hex.is_empty() {
            return;
        }
        let _ = Self::update_if(|known| {
            let host = known.hosts.iter_mut().find(|h| h.fp_hex == fp_hex);
            host.is_some_and(f).then_some(())
        });
    }

    /// Index of the record an `addr:port` lookup resolves to (so mutators avoid a second
    /// borrow).
    ///
    /// A real fingerprint beats a placeholder; among real ones the last record wins —
    /// records are only appended by a trust decision. A host only ever joined was never proven
    /// at an address, so none finds it. Lookup order, not authorisation: the pin still has to
    /// match the cert the host presents.
    pub fn index_by_addr(&self, addr: &str, port: u16) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (i, h) in self.hosts.iter().enumerate() {
            if h.addr != addr || h.port != port || h.only_joined() {
                continue;
            }
            let better = match best {
                None => true,
                Some(b) => !h.fp_hex.is_empty() || self.hosts[b].fp_hex.is_empty(),
            };
            if better {
                best = Some(i);
            }
        }
        best
    }

    pub fn find_by_addr(&self, addr: &str, port: u16) -> Option<&KnownHost> {
        self.index_by_addr(addr, port).map(|i| &self.hosts[i])
    }

    /// Index of the unpinned placeholder saved at `addr:port`. A record pinned there is an
    /// identity the address does not name on its own: both OS installs of a dual-boot box
    /// answer at one lease.
    pub fn placeholder_at(&self, addr: &str, port: u16) -> Option<usize> {
        self.hosts
            .iter()
            .position(|h| h.fp_hex.is_empty() && h.addr == addr && h.port == port)
    }

    /// Index of the record a dial is about. With a pin: the record pinned to it, else the
    /// placeholder at `addr:port` waiting for one — never a record pinned to another
    /// fingerprint, which at a shared address is the other OS of a dual-boot box, with its
    /// own name, binding and clipboard. `Some("")` is a card saved without a pin: its
    /// placeholder only. `None` is a bare typed address: whatever it answers with
    /// ([`KnownHosts::index_by_addr`]). Pins are compared by [`same_pin`].
    pub fn resolve_index(&self, fp_hex: Option<&str>, addr: &str, port: u16) -> Option<usize> {
        let Some(fp_hex) = fp_hex else {
            return self.index_by_addr(addr, port);
        };
        self.hosts
            .iter()
            .position(|h| same_pin(&h.fp_hex, fp_hex) == Some(true))
            .or_else(|| self.placeholder_at(addr, port))
    }

    pub fn resolve(&self, fp_hex: Option<&str>, addr: &str, port: u16) -> Option<&KnownHost> {
        self.resolve_index(fp_hex, addr, port)
            .map(|i| &self.hosts[i])
    }

    /// Drop the record pinned to `fp_hex`. An empty fingerprint removes NOTHING: `retain`
    /// on `!= ""` would delete every not-yet-paired host at once. Placeholders go through
    /// [`KnownHosts::remove_card`].
    pub fn remove_by_fp(&mut self, fp_hex: &str) -> bool {
        if fp_hex.is_empty() {
            return false;
        }
        let before = self.hosts.len();
        self.hosts.retain(|h| h.fp_hex != fp_hex);
        self.hosts.len() != before
    }

    /// Index of the record a UI card names: its stable [`KnownHost::id`], falling back to
    /// `addr:port` for a record minted before ids existed. Deliberately never keyed by a
    /// fingerprint — a card for an unpaired host carries an empty one.
    pub fn index_of_card(&self, id: Option<&str>, addr: &str, port: u16) -> Option<usize> {
        if let Some(id) = id.filter(|i| !i.is_empty()) {
            if let Some(i) = self.hosts.iter().position(|h| h.id.as_deref() == Some(id)) {
                return Some(i);
            }
        }
        self.index_by_addr(addr, port)
    }

    /// Drop exactly the record a card names — one record, never a class of them.
    pub fn remove_card(&mut self, id: Option<&str>, addr: &str, port: u16) -> bool {
        match self.index_of_card(id, addr, port) {
            Some(i) => {
                self.hosts.remove(i);
                true
            }
            None => false,
        }
    }

    /// Insert or refresh an entry, keyed by fingerprint ([`same_pin`]): an entry without one
    /// is always a new record, never the first placeholder saved anywhere. `paired` only ever
    /// upgrades (a later TOFU connect must not demote a PIN-paired host). The record moves to
    /// the entry's address unless it keeps its own (`keep_addr`), and the address it leaves
    /// stays one the sweep asks.
    pub fn upsert(&mut self, entry: KnownHost) {
        let same = |h: &&mut KnownHost| same_pin(&h.fp_hex, &entry.fp_hex) == Some(true);
        if let Some(h) = self.hosts.iter_mut().find(same) {
            // A label the user chose is theirs. A name that is empty, or is just the address,
            // is one the caller synthesised for want of anything better: a re-pair must not
            // replace "Desk" with "192.168.1.50".
            if !entry.name.is_empty() && (entry.name != entry.addr || h.name.is_empty()) {
                h.name = entry.name;
            }
            // A kept address is the player's: a pairing elsewhere does not move it.
            if !h.keep_addr {
                h.move_to(&entry.addr, entry.port);
            }
            // The host's ML-DSA-87 pin stays: only a pairing ceremony starts it over
            // ([`save_paired`]), and an approval during a session keeps the host's records.
            h.paired |= entry.paired;
            // A refresh without a timestamp must not erase the stored one.
            if entry.last_used.is_some() {
                h.last_used = entry.last_used;
            }
            // A trust-decision upsert carries no MAC — do not wipe learned ones.
            if !entry.mac.is_empty() {
                h.mac = entry.mac;
            }
            // Same for the OS chain: only a carrier moves it.
            if !entry.os.is_empty() {
                h.os = entry.os;
            }
            // Same for mgmt port: `None` on reconnect must not clear a learned one.
            if entry.mgmt_port.is_some() {
                h.mgmt_port = entry.mgmt_port;
            }
            // User-set fields a refresh never carries: clipboard, preset, pins,
            // per-game bindings, profile, id. Only an upsert carrying a value moves one.
            if entry.clipboard_sync {
                h.clipboard_sync = true;
            }
            if entry.preset_id.is_some() {
                h.preset_id = entry.preset_id;
            }
            if !entry.pinned_presets.is_empty() {
                h.pinned_presets = entry.pinned_presets;
            }
            if !entry.game_presets.is_empty() {
                h.game_presets = entry.game_presets;
            }
            if entry.profile.is_some() {
                h.profile = entry.profile;
            }
            if h.id.as_deref().is_none_or(str::is_empty) {
                h.id = entry.id;
            }
        } else {
            self.hosts.push(entry);
        }
    }

    /// Save a host without dialing it. An address is not an identity: a record pinned at
    /// `addr:port` may be the other OS of a dual-boot box, so only the placeholder there takes
    /// the edit. With no pin offered, that placeholder, else a new one. With a pin: the record
    /// already pinned to it here, else the placeholder here, else the record pinned to it
    /// elsewhere moves here, else a new pinned record. A pin never replaces another. An offered
    /// ML-DSA-87 pin is taken only for a name no record has: an advert can carry a saved host's
    /// name beside its own pin.
    ///
    /// An offered pin's name is an advert's: it lands only on a record still named after its
    /// address. The first trust decision pins a placeholder
    /// ([`upsert_trusted`](Self::upsert_trusted) retires it then, keeping its MACs).
    pub fn add(&mut self, edit: &HostEdit) -> Result<AddOutcome> {
        let addr = edit.addr.as_deref().map(str::trim).unwrap_or_default();
        anyhow::ensure!(!addr.is_empty(), "empty host address");
        let port = edit.port.unwrap_or(crate::deeplink::DEFAULT_PORT);
        let fp = edit.fp.as_deref().unwrap_or_default().trim();
        let pinned_to = |h: &KnownHost| !fp.is_empty() && h.fp_hex.eq_ignore_ascii_case(fp);
        let (pq_pin, pq_confirmed) = match self.hosts.iter().find(|h| pinned_to(h)) {
            Some(h) => (h.pq_pin.clone(), h.pq_confirmed),
            None => {
                let offered = edit.pq.filter(|_| !fp.is_empty());
                (offered.map(|pq| super::hex(&pq)).unwrap_or_default(), false)
            }
        };
        if self
            .hosts
            .iter()
            .any(|h| pinned_to(h) && h.addr == addr && h.port == port)
        {
            return Ok(AddOutcome::Unchanged);
        }
        if let Some(i) = self.placeholder_at(addr, port) {
            let h = &mut self.hosts[i];
            if fp.is_empty() {
                return Ok(match h.apply_edit(edit) {
                    true => AddOutcome::Edited,
                    false => AddOutcome::Unchanged,
                });
            }
            h.fp_hex = fp.to_ascii_lowercase();
            (h.pq_pin, h.pq_confirmed) = (pq_pin, pq_confirmed);
            let label = edit.name.as_deref().map(str::trim).unwrap_or_default();
            if !label.is_empty() && h.name == h.addr {
                h.name = label.to_string();
            }
            return Ok(AddOutcome::Pinned);
        }
        if let Some(h) = self.hosts.iter_mut().find(|h| pinned_to(h)) {
            let from = format!("{}:{}", h.addr, h.port);
            h.move_to(addr, port);
            return Ok(AddOutcome::Moved { from });
        }
        let mut h = KnownHost {
            name: addr.to_string(),
            addr: addr.to_string(),
            port,
            fp_hex: fp.to_ascii_lowercase(),
            pq_pin,
            ..Default::default()
        };
        h.apply_edit(edit);
        // No pin offered: a person typed this address.
        if fp.is_empty() {
            h.add_addr(addr, port);
        }
        self.hosts.push(h);
        Ok(AddOutcome::Added)
    }

    /// [`upsert`](Self::upsert) for an authorised trust decision (PIN, TOFU accept,
    /// delegated, headless pair). Also folds the fp-less placeholders claiming the same
    /// `addr:port` into it ([`Self::fold_placeholders`]): this decision is their pin.
    ///
    /// A record carrying a DIFFERENT fingerprint survives: an address is not an
    /// identity. Both OS installs of a dual-boot box answer at one lease with one MAC
    /// and a certificate each, so retiring by address takes the sibling the user
    /// paired. A re-keyed host leaves its old card behind for one Forget.
    ///
    /// Discovery and wake re-key stay on plain `upsert` — an unauthenticated advert
    /// must not delete a saved host by claiming its address.
    pub fn upsert_trusted(&mut self, entry: KnownHost) {
        let (addr, port, fp_hex) = (entry.addr.clone(), entry.port, entry.fp_hex.clone());
        self.upsert(entry);
        self.fold_placeholders(&fp_hex, &addr, port);
    }

    /// Fold every unpinned placeholder at `addr:port` into the record pinned to `fp_hex`
    /// ([`KnownHost::absorb`]). Only for a caller that knows that host answers there: a pin
    /// decision, or a probe its certificate answered. `true` when one went. An empty or
    /// unstored fingerprint names no record, so nothing folds.
    pub fn fold_placeholders(&mut self, fp_hex: &str, addr: &str, port: u16) -> bool {
        if self.find_by_fp(fp_hex).is_none() {
            return false;
        }
        let (keep, retired): (Vec<KnownHost>, Vec<KnownHost>) = std::mem::take(&mut self.hosts)
            .into_iter()
            .partition(|h| !(h.addr == addr && h.port == port && h.fp_hex.is_empty()));
        self.hosts = keep;
        let folded = !retired.is_empty();
        let pinned = |h: &&mut KnownHost| same_pin(&h.fp_hex, fp_hex) == Some(true);
        if let Some(h) = self.hosts.iter_mut().find(pinned) {
            for old in retired {
                tracing::info!(
                    addr = %addr, port, kept_fp = %fp_hex,
                    "placeholder folded into its host"
                );
                h.absorb(old);
            }
        }
        folded
    }

    /// Give the record pinned to `fp_hex` the address `addr:port`, where its certificate
    /// answered: the address is kept ([`KnownHost::add_addr`]), a placeholder saved there
    /// folds in, and the record stays where it is. Its name and whether the store changed,
    /// or `None` when no record is pinned to `fp_hex`.
    pub fn join(&mut self, fp_hex: &str, addr: &str, port: u16) -> Option<(String, bool)> {
        let folded = self.fold_placeholders(fp_hex, addr, port);
        let pinned = |h: &&mut KnownHost| same_pin(&h.fp_hex, fp_hex) == Some(true);
        let h = self.hosts.iter_mut().find(pinned)?;
        let added = h.add_addr(addr, port);
        Some((h.name.clone(), folded || added))
    }

    /// A record saved by address alone at `addr:port` answered as the certificate `fp_hex`:
    /// fold it into the saved host of that pin ([`Self::fold_placeholders`]). With
    /// `move_there`, for a host that answered nowhere else, the host also moves there unless
    /// it keeps its address. Whether the store changed, and whether the host moved.
    pub fn fold_answered(
        &mut self,
        fp_hex: &str,
        addr: &str,
        port: u16,
        move_there: bool,
    ) -> (bool, bool) {
        let folded = self.fold_placeholders(fp_hex, addr, port);
        let pinned = |h: &&mut KnownHost| same_pin(&h.fp_hex, fp_hex) == Some(true);
        let host = self.hosts.iter_mut().find(pinned).filter(|_| move_there);
        let moved = host.is_some_and(|h| !h.keep_addr && h.move_to(addr, port));
        (folded || moved, moved)
    }

    /// Write what a sweep found. `found[i]` is the answer of `asked[i]`, a copy of this
    /// list's records from before the ask. A pinned host that answered elsewhere moves there
    /// unless it keeps its address. A record saved by address alone that answered as a saved
    /// host's certificate folds into that host ([`Self::fold_answered`]), which moves there
    /// when it answered nowhere else. Who is online, by index of `asked`, and whether this
    /// list changed. A folded record reads offline: its host carries the answer.
    pub fn settle(&mut self, asked: &[KnownHost], found: &[Answered]) -> (Vec<bool>, bool) {
        let mut up: Vec<bool> = found.iter().map(|f| f.at.is_some()).collect();
        let mut changed = false;
        for (i, (h, f)) in asked.iter().zip(found).enumerate() {
            let Some((addr, port)) = &f.at else { continue };
            match &f.who {
                None => {
                    let pinned = |k: &&mut KnownHost| same_pin(&k.fp_hex, &h.fp_hex) == Some(true);
                    let host = self.hosts.iter_mut().find(pinned);
                    changed |= host.is_some_and(|k| !k.keep_addr && k.move_to(addr, *port));
                }
                Some(who) => {
                    let named = |k: &KnownHost| same_pin(&k.fp_hex, who) == Some(true);
                    let Some(j) = asked.iter().position(named) else {
                        continue;
                    };
                    let (wrote, moved) = self.fold_answered(who, &h.addr, h.port, !up[j]);
                    changed |= wrote;
                    up[i] = false;
                    up[j] |= moved;
                }
            }
        }
        (up, changed)
    }

    /// [`Self::add`] for an address a person typed, once a probe said who answers there.
    /// `answered` naming a saved host joins the address to it ([`Self::join`]): the same
    /// certificate is the same host, so no card is added and nothing pairs. Any other answer
    /// saves as [`Self::add`] does, and an edit that offers its own pin always does.
    pub fn add_answering(&mut self, edit: &HostEdit, answered: Option<&str>) -> Result<TypedAdd> {
        let addr = edit.addr.as_deref().map(str::trim).unwrap_or_default();
        let port = edit.port.unwrap_or(crate::deeplink::DEFAULT_PORT);
        let offers_pin = edit.fp.as_deref().is_some_and(|fp| !fp.trim().is_empty());
        if let Some(fp) = answered.filter(|_| !offers_pin && !addr.is_empty()) {
            if let Some((name, changed)) = self.join(fp, addr, port) {
                return Ok(TypedAdd::Joined { name, changed });
            }
        }
        self.add(edit).map(TypedAdd::Saved)
    }
}

/// The pin every trust decision (TOFU, PIN, delegated, headless) ends in, upserted under
/// the store's lock. `mac` is the wake MAC(s) the caller learned; empty keeps the saved ones.
/// A failed save is returned: the callers say "Paired" the moment this comes back.
pub fn persist_host(
    name: &str,
    addr: &str,
    port: u16,
    fp_hex: &str,
    paired: bool,
    mac: &[String],
) -> Result<()> {
    // `upsert_trusted`: this is the authorised decision.
    KnownHosts::update(|known| {
        known.upsert_trusted(trusted_entry(name, addr, port, fp_hex, paired, mac))
    })
}

/// The entry a trust decision upserts. `..Default::default()` so user-set fields arrive
/// uncarried; a literal would reset them on re-pair.
fn trusted_entry(
    name: &str,
    addr: &str,
    port: u16,
    fp_hex: &str,
    paired: bool,
    mac: &[String],
) -> KnownHost {
    KnownHost {
        name: name.to_string(),
        addr: addr.to_string(),
        port,
        fp_hex: fp_hex.to_string(),
        paired,
        mac: mac.to_vec(),
        ..Default::default()
    }
}

/// A host a pairing ceremony verified, and the store's answer to saving it.
pub struct Paired {
    /// The certificate fingerprint the ceremony verified.
    pub fp: [u8; 32],
    /// [`fp`](Self::fp) as lowercase hex, the form the store and the shells key on.
    pub fp_hex: String,
    /// `Err` when the ceremony held and the write did not. The pairing stands; a shell says
    /// "Paired, but couldn't save" and does not retry the ceremony.
    pub saved: Result<()>,
}

/// The save every pairing ceremony ends in: the host `fp` names, trusted and `paired`, as
/// [`persist_host`] writes it, with the host's ML-DSA-87 pin the ceremony gave. A ceremony
/// starts that pin over, as the host does with this client's, so `None` clears a kept one.
/// `mac` is as there.
// The pin's type is in the `quic` half of punktfunk-core, which wasm leaves out.
#[cfg(not(target_family = "wasm"))]
pub fn save_paired(
    name: &str,
    addr: &str,
    port: u16,
    fp: [u8; 32],
    pq: Option<punktfunk_core::client::PqPin>,
    mac: &[String],
) -> Paired {
    let fp_hex = punktfunk_core::fp::hex(&fp);
    let saved = KnownHosts::update(|known| {
        known.upsert_trusted(trusted_entry(name, addr, port, &fp_hex, true, mac));
        let named = |h: &&mut KnownHost| same_pin(&h.fp_hex, &fp_hex) == Some(true);
        if let Some(h) = known.hosts.iter_mut().find(named) {
            h.set_pq(pq);
        }
    });
    Paired { fp, fp_hex, saved }
}

/// Record an advert should land on: the one its caller matched, by pin, or the placeholder
/// at its address. The address alone would teach the other OS of a dual-boot box this
/// one's OS mark and MAC.
fn learn_target<'a>(
    known: &'a mut KnownHosts,
    fp_hex: &str,
    addr: &str,
    port: u16,
) -> Option<&'a mut KnownHost> {
    let i = known.resolve_index(Some(fp_hex), addr, port)?;
    known.hosts.get_mut(i)
}

/// Copy MAC / OS / mgmt port from an advert onto a saved record and note the address it
/// advertises; `true` if anything moved. Pure (no disk). An omitted field is left alone, and
/// the MAC is learned once — see below.
fn apply_advert(
    h: &mut KnownHost,
    addr: &str,
    mac: &[String],
    os: &str,
    mgmt_port: Option<u16>,
) -> bool {
    let mut changed = false;
    // A candidate for `probe_known`, never a move: two machines sharing an mDNS hostname
    // hand each other's IPs to both adverts. A record with no pin cannot verify one.
    if !h.fp_hex.is_empty()
        && !addr.is_empty()
        && addr != h.addr
        && !h.prev_addrs.iter().any(|a| a == addr)
        && !h.added_addrs.iter().any(|a| a.addr == addr)
    {
        h.prev_addrs.insert(0, addr.to_string());
        h.prev_addrs.truncate(PREV_ADDRS_MAX);
        changed = true;
    }
    // An advert may TEACH a wake MAC, never replace one. The fingerprint it matched on is
    // broadcast in clear, so anything on the LAN can claim to be this host; every other
    // field here is corrected by the next real advert, but a MAC is not — a sleeping host
    // sends none, which is exactly when wake is the only way back.
    if !mac.is_empty() && h.mac.is_empty() {
        h.mac = mac.to_vec();
        changed = true;
    }
    if !os.is_empty() && h.os != os {
        h.os = os.to_string();
        changed = true;
    }
    // 0 is how "not advertised" reaches us from a caller whose own type has no `Option`.
    if mgmt_port.is_some_and(|p| p != 0 && h.mgmt_port != Some(p)) {
        h.mgmt_port = mgmt_port;
        changed = true;
    }
    changed
}

/// Persist name / MAC / OS / mgmt port from a live advert onto the record saved at
/// `addr:port`, and keep the advert's address as a place [`probe_known`](super::probe_known)
/// asks. `true` when the record changed and was saved. No-op, and no disk write, when nothing
/// changed — call it on every discovery tick.
///
/// Mints no record ids: `punktfunk discover` calls this, and hands none out.
pub fn learn_from_advert(fp_hex: &str, addr: &str, port: u16, advert: &DiscoveredHost) -> bool {
    let Ok(path) = KnownHosts::path() else {
        return false;
    };
    KnownHosts::locked_at(&path, |known| {
        let learned = learn_target(known, fp_hex, addr, port).is_some_and(|h| {
            apply_advert(h, &advert.addr, &advert.mac, &advert.os, advert.mgmt_port)
                | h.follow_advert_name(&advert.name)
        });
        (learned, learned)
    })
    .unwrap_or(false)
}

/// What each saved host's advert teaches it: for every record in `known`, the advert
/// [`same_host`] matches, through [`learn_from_advert`]. `true` when a record changed. Call it
/// after a discovery event or a store change; it writes nothing when nothing moved.
pub fn learn_from_adverts(known: &KnownHosts, adverts: &Adverts) -> bool {
    let mut changed = false;
    for k in &known.hosts {
        if let Some(a) = adverts.values().find(|a| same_host(k, a)) {
            changed |= learn_from_advert(&k.fp_hex, &k.addr, k.port, a);
        }
    }
    changed
}

/// Re-point a saved host at the address it now answers at, matched by fingerprint, keeping
/// the one it leaves in `prev_addrs`. No-op, and no disk write, when unchanged or when the
/// host keeps its address. Only for an address where the pin answered: an mDNS advert's
/// address is not proof of who is there.
pub fn rekey_addr(fp_hex: &str, addr: &str, port: u16) {
    KnownHosts::update_by_fp(fp_hex, |h| !h.keep_addr && h.move_to(addr, port));
}

/// Stamp now as this host's last successful connect. No-op if the fingerprint is not stored:
/// an empty one would stamp a placeholder, and `last_used` drives the "most recent" accent.
pub fn touch_last_used(fp_hex: &str) {
    KnownHosts::update_by_fp(fp_hex, |h| {
        h.last_used = now_secs();
        true
    });
}

/// Now, as [`KnownHost::last_used`] counts it.
pub(super) fn now_secs() -> Option<u64> {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.ok().map(|d| d.as_secs())
}

/// Persist mgmt port from the session `Welcome`, keyed by fingerprint.
///
/// mDNS-free: [`learn_from_advert`] needs a visible advert; this fires on any successful
/// connect, including a host added by IP. No-op, and no disk write, when unchanged.
pub fn learn_mgmt_port_by_fp(fp_hex: &str, mgmt_port: u16) {
    if mgmt_port == 0 {
        return;
    }
    KnownHosts::update_by_fp(fp_hex, |h| {
        let changed = h.mgmt_port != Some(mgmt_port);
        h.mgmt_port = Some(mgmt_port);
        changed
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::trust::parse_hex32;

    #[test]
    fn set_pinned_keeps_one_entry_per_preset() {
        let mut h = KnownHost::default();
        assert!(h.set_pinned("a", true));
        assert!(h.set_pinned("b", true));
        assert!(!h.set_pinned("a", true), "a repeat changes nothing");
        assert_eq!(h.pinned_presets, ["a", "b"]);
        assert!(h.set_pinned("a", false));
        assert!(!h.set_pinned("gone", false));
        assert_eq!(h.pinned_presets, ["b"]);
    }

    /// Unpaired placeholders must not share the empty pin as a key: each would show the
    /// last-probed one's pip.
    #[test]
    fn card_key_is_the_pin_else_the_address() {
        let placeholder = |addr: &str| KnownHost {
            addr: addr.into(),
            port: 9777,
            ..Default::default()
        };
        assert_eq!(placeholder("10.0.0.2").card_key().as_str(), "10.0.0.2:9777");
        assert_ne!(
            placeholder("10.0.0.2").card_key(),
            placeholder("10.0.0.3").card_key()
        );
        let pinned = KnownHost {
            fp_hex: "ab".repeat(32),
            ..placeholder("10.0.0.2")
        };
        assert_eq!(pinned.card_key().as_str(), "ab".repeat(32));
    }

    /// 64-hex fingerprint of one repeated digit — readable and distinct per letter.
    fn fp(c: char) -> String {
        std::iter::repeat_n(c, 64).collect()
    }

    /// A store path in a scratch dir of its own; the dir exists, the file does not.
    fn scratch_store(tag: &str) -> PathBuf {
        crate::presets::tests::scratch_dir(tag).join("client-known-hosts.json")
    }

    fn named(name: &str) -> KnownHost {
        KnownHost {
            name: name.into(),
            ..Default::default()
        }
    }

    /// Two edits of one store never interleave. The first holds the lock while the second
    /// starts; unlocked, the second would read an empty store and its save would drop the
    /// first one's record.
    #[test]
    fn a_second_edit_waits_for_the_first_and_keeps_its_write() {
        let _guard = crate::trust::store_health_lock();
        let path = scratch_store("hosts-lock");
        // A sidecar this user can only read, as when root made it, locks all the same.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let sidecar = path.with_file_name("client-known-hosts.json.lock");
            std::fs::write(&sidecar, b"").unwrap();
            std::fs::set_permissions(&sidecar, std::fs::Permissions::from_mode(0o444)).unwrap();
        }
        let (entered, first_is_in) = std::sync::mpsc::channel();
        let first = std::thread::spawn({
            let path = path.clone();
            move || {
                KnownHosts::locked_at(&path, |k| {
                    entered.send(()).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(150));
                    k.hosts.push(named("first"));
                    (true, ())
                })
                .unwrap();
            }
        });
        first_is_in.recv().unwrap();
        let seen = KnownHosts::locked_at(&path, |k| {
            let seen = k.hosts.len();
            k.hosts.push(named("second"));
            (true, seen)
        })
        .unwrap();
        first.join().unwrap();
        assert_eq!(seen, 1, "the second edit read the first one's write");
        let stored: KnownHosts = load_json_or_default(&path);
        let names: Vec<&str> = stored.hosts.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["first", "second"]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A store that exists but does not parse is set aside as `.bad` before the edit
    /// saves over it, and the saved store is valid.
    #[test]
    fn an_edit_keeps_an_unparsable_store_beside_the_new_one() {
        let _guard = crate::trust::store_health_lock();
        let path = scratch_store("hosts-unparsable");
        // UTF-16 with a BOM: a store an editor re-saved in another encoding.
        let utf16: Vec<u8> = "\u{feff}{\"hosts\":[]}"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        for bad in [utf16, b"{\"hosts\":[{".to_vec()] {
            let _ = std::fs::remove_file(path.with_extension("json.bad"));
            std::fs::write(&path, &bad).unwrap();
            KnownHosts::locked_at(&path, |k| (true, k.hosts.push(named("fresh")))).unwrap();
            assert_eq!(std::fs::read(path.with_extension("json.bad")).unwrap(), bad);
            let stored: KnownHosts = load_json_or_default(&path);
            assert_eq!(stored.hosts.len(), 1);
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A store that exists but can't be read refuses the edit before it runs, so no save
    /// replaces every pairing with the one edit.
    #[test]
    fn an_unreadable_store_refuses_the_edit() {
        let _guard = crate::trust::store_health_lock();
        let path = scratch_store("hosts-unreadable");
        std::fs::create_dir_all(&path).unwrap();
        let mut ran = false;
        let edit = KnownHosts::locked_at(&path, |k| {
            ran = true;
            (true, k.hosts.push(named("fresh")))
        });
        assert!(edit.is_err() && !ran);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// An edit made from inside another on one thread runs under the outer lock rather than
    /// waiting on it, and `false` leaves the file as the inner edit wrote it.
    #[test]
    fn a_nested_edit_does_not_wait_on_its_own_lock() {
        let _guard = crate::trust::store_health_lock();
        let path = scratch_store("hosts-nested");
        KnownHosts::locked_at(&path, |_| {
            KnownHosts::locked_at(&path, |inner| (true, inner.hosts.push(named("inner")))).unwrap();
            (false, ())
        })
        .unwrap();
        let stored: KnownHosts = load_json_or_default(&path);
        assert_eq!(stored.hosts.len(), 1);
        // The thread no longer counts as holding the lock: a later edit takes it again.
        assert!(!LOCK_HELD.get());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A re-read is owed on the first look and after a save, and not otherwise.
    #[test]
    fn a_stamp_moves_with_the_file_and_not_without_it() {
        let _guard = crate::trust::store_health_lock();
        let path = scratch_store("hosts-stamp");
        let mut seen = FileStamp::default();
        assert!(seen.moved(&[&path]), "the first look reads, file or none");
        assert!(!seen.moved(&[&path]), "a file that stays missing");
        KnownHosts::locked_at(&path, |k| (true, k.hosts.push(named("one")))).unwrap();
        assert!(seen.moved(&[&path]), "the file appeared");
        assert!(!seen.moved(&[&path]));
        KnownHosts::locked_at(&path, |k| (true, k.hosts.push(named("two")))).unwrap();
        assert!(seen.moved(&[&path]), "a save that grew the file");
        // A save in the same clock tick at the same size: the file looks untouched.
        let at = std::fs::metadata(&path).unwrap().modified().unwrap();
        KnownHosts::locked_at(&path, |k| (true, k.hosts[1].name = "TWO".into())).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(at).unwrap();
        assert!(seen.moved(&[&path]), "this process's own save");
        assert!(!seen.moved(&[&path]));
        // Another process's save, same tick and size: on unix the rename brings a new inode.
        let bytes = std::fs::read(&path).unwrap();
        crate::trust::write_atomic(&path, &bytes).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(at).unwrap();
        assert_eq!(seen.moved(&[&path]), cfg!(unix), "another process's save");
        std::fs::remove_file(&path).unwrap();
        assert!(seen.moved(&[&path]), "the file went");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Unpairing takes the pin and `paired`, and hands the fingerprint back for the caches
    /// keyed on it. The record, its id and what the user set on it stay.
    #[test]
    fn unpair_drops_the_pin_and_keeps_the_record() {
        let mut h = KnownHost {
            name: "Desk".into(),
            fp_hex: fp('a'),
            paired: true,
            preset_id: Some("aaaaaaaaaaaa".into()),
            ..Default::default()
        };
        let id = h.id.clone();
        assert_eq!(h.unpair(), fp('a'));
        assert!(h.fp_hex.is_empty() && !h.paired);
        assert_eq!(h.name, "Desk");
        assert_eq!(h.preset_id.as_deref(), Some("aaaaaaaaaaaa"));
        assert_eq!(h.id, id);
    }

    /// WinUI known-hosts shape (no `last_used`) loads; same path so the two clients share it.
    #[test]
    fn known_hosts_reads_winui_shell_shape() {
        let shell = r#"{"hosts":[{
            "name": "Gaming PC", "addr": "192.168.1.50", "port": 9777,
            "fp_hex": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "paired": true, "mac": ["aa:bb:cc:dd:ee:ff"]
        }]}"#;
        let k: KnownHosts = serde_json::from_str(shell).unwrap();
        let h = k.find_by_addr("192.168.1.50", 9777).unwrap();
        assert!(h.paired);
        assert_eq!(h.last_used, None);
        assert_eq!(h.mac, vec!["aa:bb:cc:dd:ee:ff".to_string()]);
        assert!(parse_hex32(&h.fp_hex).is_some());
        // Pre-`os` store loads empty and serializes without the key.
        assert_eq!(h.os, "");
        assert!(!serde_json::to_string(&k).unwrap().contains("\"os\""));
    }

    /// Learned OS chain round-trips; an absent key stays absent.
    #[test]
    fn known_hosts_os_chain_round_trips() {
        let k = KnownHosts {
            hosts: vec![KnownHost {
                name: "HTPC".into(),
                addr: "192.168.1.181".into(),
                port: 9777,
                os: "linux/fedora/bazzite".into(),
                ..Default::default()
            }],
        };
        let text = serde_json::to_string(&k).unwrap();
        let back: KnownHosts = serde_json::from_str(&text).unwrap();
        assert_eq!(back.hosts[0].os, "linux/fedora/bazzite");
    }

    /// A pre-presets store loads with no binding/pins and serializes without the new
    /// keys. Id is minted by `load()`, not by deserialization.
    #[test]
    fn known_hosts_migration_is_a_no_op_on_a_pre_presets_store() {
        let old = r#"{"hosts":[{
            "name": "Gaming PC", "addr": "192.168.1.50", "port": 9777,
            "fp_hex": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "paired": true, "clipboard_sync": true
        }]}"#;
        let mut k: KnownHosts = serde_json::from_str(old).unwrap();
        let h = &k.hosts[0];
        assert_eq!(h.preset_id, None);
        assert!(h.pinned_presets.is_empty());
        assert!(h.game_presets.is_empty());
        assert_eq!(h.id, None);
        assert!(h.clipboard_sync);
        let text = serde_json::to_string(&k).unwrap();
        assert!(!text.contains("preset_id"));
        assert!(!text.contains("pinned_presets"));
        assert!(!text.contains("game_presets"));
        assert!(!text.contains("\"id\""));

        // Second pass reports nothing to persist and leaves the minted id alone.
        assert!(k.mint_missing_ids());
        let minted = k.hosts[0].id.clone().unwrap();
        assert_eq!(minted.len(), 36);
        assert!(!k.mint_missing_ids());
        assert_eq!(k.hosts[0].id.as_deref(), Some(minted.as_str()));
        // Empty-string id counts as missing, not as an identity.
        k.hosts[0].id = Some(String::new());
        assert!(k.mint_missing_ids());
        assert_ne!(k.hosts[0].id.as_deref(), Some(""));
    }

    /// A record saved before the rename keeps its bindings, and serializing writes both
    /// spellings, so a client older than the rename still reads them.
    #[test]
    fn a_pre_rename_host_record_keeps_its_bindings() {
        let old = r#"{"hosts":[{
            "name": "Desk", "addr": "192.168.1.50", "port": 9777, "fp_hex": "", "paired": true,
            "profile_id": "aaaaaaaaaaaa", "pinned_profiles": ["bbbbbbbbbbbb"],
            "game_profiles": {"halo": "cccccccccccc"}
        }]}"#;
        let k: KnownHosts = serde_json::from_str(old).unwrap();
        let h = &k.hosts[0];
        assert_eq!(h.preset_id.as_deref(), Some("aaaaaaaaaaaa"));
        assert_eq!(h.pinned_presets, vec!["bbbbbbbbbbbb".to_string()]);
        assert_eq!(h.preset_for_game("halo"), Some("cccccccccccc"));

        let saved = serde_json::to_value(&k).unwrap();
        let rec = &saved["hosts"][0];
        for (new, old) in LEGACY_HOST_KEYS {
            assert!(!rec[new].is_null(), "{new} is written");
            assert_eq!(rec[new], rec[old], "{old} mirrors {new}");
        }
        let again: KnownHosts = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(serde_json::to_value(&again).unwrap(), saved);
    }

    /// Both spellings present: the new one wins, since only this client writes it.
    #[test]
    fn a_new_binding_key_wins_over_its_old_spelling() {
        let both = r#"{"hosts":[{"name": "Desk", "addr": "10.0.0.2", "port": 9777,
            "fp_hex": "", "paired": true, "preset_id": "111111111111", "profile_id": "222222222222"}]}"#;
        let k: KnownHosts = serde_json::from_str(both).unwrap();
        assert_eq!(k.hosts[0].preset_id.as_deref(), Some("111111111111"));
    }

    /// `upsert` preserves user-set fields a trust-decision payload does not carry.
    #[test]
    fn upsert_preserves_user_set_host_state() {
        let fp = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let mut k = KnownHosts {
            hosts: vec![KnownHost {
                pq_pin: String::new(),
                pq_confirmed: false,
                name: "Desk".into(),
                addr: "192.168.1.50".into(),
                port: 9777,
                fp_hex: fp.into(),
                paired: true,
                last_used: Some(1000),
                mac: vec!["aa:bb:cc:dd:ee:ff".into()],
                os: "linux/fedora/bazzite".into(),
                // Not the default port: that would make the keep-on-upsert assertions vacuous.
                mgmt_port: Some(47991),
                clipboard_sync: true,
                keep_addr: false,
                preset_id: Some("aaaaaaaaaaaa".into()),
                pinned_presets: vec!["bbbbbbbbbbbb".into()],
                game_presets: [("halo".to_string(), "cccccccccccc".to_string())].into(),
                id: Some("11111111-2222-4333-8444-555555555555".into()),
                prev_addrs: vec![],
                added_addrs: vec![],
                profile: Some(crate::profiles::ProfilePick {
                    id: "9a3f1c2b7e40".into(),
                    display_name: "Kid".into(),
                    remember: true,
                    ..Default::default()
                }),
                advert_name: String::new(),
                invite: None,
            }],
        };
        // What `persist_host` builds: a trust decision, nothing else.
        k.upsert(KnownHost {
            name: "Desk".into(),
            addr: "192.168.1.51".into(),
            port: 9777,
            fp_hex: fp.into(),
            paired: false,
            ..Default::default()
        });
        let h = &k.hosts[0];
        assert_eq!(k.hosts.len(), 1);
        assert_eq!(h.addr, "192.168.1.51");
        assert!(h.paired);
        assert_eq!(h.last_used, Some(1000));
        assert_eq!(h.mac, vec!["aa:bb:cc:dd:ee:ff".to_string()]);
        assert_eq!(h.os, "linux/fedora/bazzite");
        // Reconnect must not reset mgmt port to None — the library would 404 on the default.
        assert_eq!(h.mgmt_port, Some(47991));
        assert_eq!(
            h.profile.as_ref().map(|p| p.id.as_str()),
            Some("9a3f1c2b7e40")
        );
        assert!(h.clipboard_sync);
        assert_eq!(h.preset_id.as_deref(), Some("aaaaaaaaaaaa"));
        assert_eq!(h.pinned_presets, vec!["bbbbbbbbbbbb".to_string()]);
        assert_eq!(h.preset_for_game("halo"), Some("cccccccccccc"));
        assert_eq!(
            h.id.as_deref(),
            Some("11111111-2222-4333-8444-555555555555")
        );

        // A carried value does move the binding (UI rebind path).
        k.upsert(KnownHost {
            fp_hex: fp.into(),
            preset_id: Some("cccccccccccc".into()),
            pinned_presets: vec!["dddddddddddd".into()],
            ..Default::default()
        });
        assert_eq!(k.hosts[0].preset_id.as_deref(), Some("cccccccccccc"));
        assert_eq!(k.hosts[0].pinned_presets, vec!["dddddddddddd".to_string()]);

        // Same for the per-game map: only a payload that carries one replaces it.
        k.hosts[0].bind_game_preset("halo", Some("dddddddddddd"));
        k.upsert(KnownHost {
            fp_hex: fp.into(),
            ..Default::default()
        });
        assert_eq!(k.hosts[0].preset_for_game("halo"), Some("dddddddddddd"));
        k.hosts[0].bind_game_preset("halo", None);
        assert!(k.hosts[0].game_presets.is_empty());
    }

    /// An entry without a pin lands beside the placeholders already saved, never over the
    /// first of them; a pin in another hex case refreshes its record.
    #[test]
    fn upsert_never_keys_on_an_empty_pin() {
        let at = |name: &str, addr: &str, fp_hex: &str| KnownHost {
            name: name.into(),
            addr: addr.into(),
            port: 9777,
            fp_hex: fp_hex.into(),
            ..Default::default()
        };
        let mut k = KnownHosts {
            hosts: vec![
                at("Attic", "10.0.0.9", ""),
                at("Desk", "10.0.0.2", &fp('a')),
            ],
        };
        k.upsert(at("Den", "10.0.0.3", ""));
        k.upsert(at("Desk", "10.0.0.4", &fp('A')));
        let rows: Vec<(&str, &str)> = k
            .hosts
            .iter()
            .map(|h| (h.name.as_str(), h.addr.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("Attic", "10.0.0.9"),
                ("Desk", "10.0.0.4"),
                ("Den", "10.0.0.3")
            ]
        );
    }

    /// A store written before `mgmt_port` loads, resolves to the default, then takes and
    /// keeps a learned value — the port must outlive the advert.
    #[test]
    fn mgmt_port_survives_a_store_that_predates_it_and_then_persists() {
        // Store written before the field existed: no `mgmt_port` key.
        let old = r#"{"hosts":[{
            "name": "Gaming PC", "addr": "192.168.1.50", "port": 9777,
            "fp_hex": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "paired": true
        }]}"#;
        let mut k: KnownHosts = serde_json::from_str(old).unwrap();
        assert_eq!(k.hosts[0].mgmt_port, None, "absent key decodes to None");
        assert_eq!(
            k.hosts[0].effective_mgmt_port(),
            crate::library::DEFAULT_MGMT_PORT,
            "unknown resolves to the compiled-in default, i.e. today's behaviour"
        );
        // Unset stays out of the serialized form so an untouched store is byte-stable.
        assert!(!serde_json::to_string(&k).unwrap().contains("mgmt_port"));

        // A learned port takes effect and round-trips.
        k.hosts[0].mgmt_port = Some(47991);
        assert_eq!(k.hosts[0].effective_mgmt_port(), 47991);
        let round: KnownHosts = serde_json::from_str(&serde_json::to_string(&k).unwrap()).unwrap();
        assert_eq!(round.hosts[0].mgmt_port, Some(47991));

        // A placeholder's learned port rides onto the pin that retires it, else it
        // drops back to the default.
        let fresh = fp('a');
        let mut k2 = KnownHosts {
            hosts: vec![KnownHost {
                addr: "192.168.1.50".into(),
                port: 9777,
                mgmt_port: Some(47991),
                ..Default::default()
            }],
        };
        k2.upsert_trusted(KnownHost {
            name: "Gaming PC".into(),
            addr: "192.168.1.50".into(),
            port: 9777,
            fp_hex: fresh.clone(),
            paired: true,
            ..Default::default()
        });
        let kept = k2.hosts.iter().find(|h| h.fp_hex == fresh).unwrap();
        assert_eq!(
            kept.mgmt_port,
            Some(47991),
            "the pin must not lose the port"
        );
    }

    /// Two identities at one address are two records. A dual-boot box answers on one
    /// lease with one MAC and a certificate per OS, so pairing the second OS must not
    /// retire the first, which would take the user's name, presets and pins with it.
    #[test]
    fn upsert_trusted_keeps_a_second_identity_at_one_address() {
        let (first, second) = (fp('c'), fp('a'));
        let mut k = KnownHosts {
            hosts: vec![KnownHost {
                pq_pin: String::new(),
                pq_confirmed: false,
                name: "ENRICOS-DESKTOP (local)".into(),
                addr: "127.0.0.1".into(),
                port: 9777,
                fp_hex: first.clone(),
                paired: true,
                last_used: Some(1000),
                mac: vec!["aa:bb:cc:dd:ee:ff".into()],
                os: "windows".into(),
                mgmt_port: Some(47991),
                clipboard_sync: true,
                keep_addr: false,
                preset_id: Some("aaaaaaaaaaaa".into()),
                pinned_presets: vec!["bbbbbbbbbbbb".into()],
                game_presets: [("halo".to_string(), "cccccccccccc".to_string())].into(),
                id: Some("11111111-2222-4333-8444-555555555555".into()),
                prev_addrs: vec![],
                added_addrs: vec![],
                profile: Some(crate::profiles::ProfilePick {
                    id: "9a3f1c2b7e40".into(),
                    display_name: "Kid".into(),
                    remember: true,
                    ..Default::default()
                }),
                advert_name: String::new(),
                invite: None,
            }],
        };
        // The other OS on that box: same address, a certificate the client has never seen.
        k.upsert_trusted(KnownHost {
            name: "127.0.0.1".into(),
            addr: "127.0.0.1".into(),
            port: 9777,
            fp_hex: second.clone(),
            paired: true,
            ..Default::default()
        });
        assert_eq!(k.hosts.len(), 2);
        let kept = k.find_by_fp(&first).expect("the first OS keeps its record");
        assert_eq!(kept.name, "ENRICOS-DESKTOP (local)");
        assert_eq!(kept.mac, vec!["aa:bb:cc:dd:ee:ff".to_string()]);
        assert_eq!(kept.preset_id.as_deref(), Some("aaaaaaaaaaaa"));
        assert_eq!(kept.pinned_presets, vec!["bbbbbbbbbbbb".to_string()]);
        assert_eq!(kept.preset_for_game("halo"), Some("cccccccccccc"));
        assert_eq!(
            kept.profile.as_ref().map(|p| p.display_name.as_str()),
            Some("Kid")
        );
        assert!(kept.clipboard_sync);
        assert_eq!(
            kept.id.as_deref(),
            Some("11111111-2222-4333-8444-555555555555"),
            "a deep link to the first OS still resolves"
        );
        assert!(k.find_by_fp(&second).is_some());
        // The address alone can only answer with one of them: the newest decision.
        assert_eq!(k.find_by_addr("127.0.0.1", 9777).unwrap().fp_hex, second);
    }

    /// A kept address is the player's: pairing at the host's other address leaves it, and a
    /// placeholder the pairing retires hands the switch to the record that survives.
    #[test]
    fn a_kept_address_survives_a_pairing_elsewhere() {
        let mut k = KnownHosts {
            hosts: vec![KnownHost {
                addr: "10.10.0.2".into(),
                fp_hex: fp('a'),
                keep_addr: true,
                ..Default::default()
            }],
        };
        k.upsert_trusted(KnownHost {
            addr: "192.168.1.50".into(),
            fp_hex: fp('a'),
            ..Default::default()
        });
        assert_eq!(k.hosts.len(), 1);
        assert_eq!(k.hosts[0].addr, "10.10.0.2");

        let mut k = KnownHosts {
            hosts: vec![KnownHost {
                addr: "10.10.0.2".into(),
                keep_addr: true,
                ..Default::default()
            }],
        };
        k.upsert_trusted(KnownHost {
            addr: "10.10.0.2".into(),
            fp_hex: fp('a'),
            ..Default::default()
        });
        assert_eq!(k.hosts.len(), 1);
        assert!(k.hosts[0].keep_addr, "the placeholder's switch rides over");
    }

    /// A host that only moved address keeps its one record, `paired`, clipboard, and id.
    #[test]
    fn upsert_trusted_keeps_a_host_that_only_moved_address() {
        let same = fp('a');
        let mut k = KnownHosts {
            hosts: vec![KnownHost {
                name: "Desk".into(),
                addr: "192.168.1.50".into(),
                port: 9777,
                fp_hex: same.clone(),
                paired: true,
                clipboard_sync: true,
                preset_id: Some("aaaaaaaaaaaa".into()),
                id: Some("11111111-2222-4333-8444-555555555555".into()),
                ..Default::default()
            }],
        };
        k.upsert_trusted(KnownHost {
            name: "Desk".into(),
            addr: "192.168.1.51".into(),
            port: 9777,
            fp_hex: same.clone(),
            paired: false,
            ..Default::default()
        });
        assert_eq!(k.hosts.len(), 1);
        let h = &k.hosts[0];
        assert_eq!(h.addr, "192.168.1.51");
        assert!(h.paired);
        assert!(h.clipboard_sync);
        assert_eq!(h.preset_id.as_deref(), Some("aaaaaaaaaaaa"));
        assert_eq!(
            h.id.as_deref(),
            Some("11111111-2222-4333-8444-555555555555")
        );
    }

    /// The addresses a host left are kept, newest first, without repeats, three at most.
    #[test]
    fn move_to_remembers_the_addresses_a_host_left() {
        let mut h = KnownHost {
            addr: "100.64.0.7".into(),
            fp_hex: fp('a'),
            ..Default::default()
        };
        assert!(h.move_to("192.168.1.9", 9777));
        assert!(!h.move_to("192.168.1.9", 9777));
        assert!(h.move_to("100.64.0.7", 9777));
        assert_eq!(h.prev_addrs, ["192.168.1.9"]);
        for a in ["10.0.0.1", "10.0.0.2", "10.0.0.3"] {
            h.move_to(a, 9777);
        }
        assert_eq!(h.prev_addrs, ["10.0.0.2", "10.0.0.1", "100.64.0.7"]);
        assert_eq!(h.addr, "10.0.0.3");
    }

    /// Superseding is scoped to the decision's `addr:port`. An fp-less save retires nothing.
    #[test]
    fn upsert_trusted_leaves_other_addresses_and_placeholders_alone() {
        let mut k = KnownHosts {
            hosts: vec![
                KnownHost {
                    name: "Other box".into(),
                    addr: "192.168.1.50".into(),
                    port: 9777,
                    fp_hex: fp('c'),
                    paired: true,
                    ..Default::default()
                },
                // Same address, different port: a distinct endpoint, not a duplicate.
                KnownHost {
                    name: "Second host".into(),
                    addr: "192.168.1.51".into(),
                    port: 9778,
                    fp_hex: fp('d'),
                    paired: true,
                    ..Default::default()
                },
            ],
        };
        k.upsert_trusted(KnownHost {
            name: "New box".into(),
            addr: "192.168.1.51".into(),
            port: 9777,
            fp_hex: fp('a'),
            paired: true,
            ..Default::default()
        });
        assert_eq!(k.hosts.len(), 3);
        assert_eq!(
            k.find_by_addr("192.168.1.50", 9777).unwrap().fp_hex,
            fp('c')
        );
        assert_eq!(
            k.find_by_addr("192.168.1.51", 9778).unwrap().fp_hex,
            fp('d')
        );

        // Fp-less save alongside a real record: nothing retired; address still hits the pin.
        k.upsert_trusted(KnownHost {
            name: "Typed by hand".into(),
            addr: "192.168.1.50".into(),
            port: 9777,
            ..Default::default()
        });
        assert_eq!(k.hosts.len(), 4);
        assert_eq!(
            k.find_by_addr("192.168.1.50", 9777).unwrap().fp_hex,
            fp('c')
        );
    }

    /// A duplicated store resolves to the newest trust decision, not the first record.
    /// Load does not delete; retirement waits for the next trust decision.
    #[test]
    fn a_duplicated_store_resolves_to_the_newest_record() {
        let (dead, live) = (fp('c'), fp('a'));
        let mut k = KnownHosts {
            hosts: vec![
                KnownHost {
                    name: "ENRICOS-DESKTOP (local)".into(),
                    addr: "127.0.0.1".into(),
                    port: 9777,
                    fp_hex: dead.clone(),
                    paired: true,
                    last_used: Some(9999),
                    ..Default::default()
                },
                KnownHost {
                    name: "127.0.0.1".into(),
                    addr: "127.0.0.1".into(),
                    port: 9777,
                    fp_hex: live.clone(),
                    paired: true,
                    ..Default::default()
                },
            ],
        };
        assert_eq!(k.find_by_addr("127.0.0.1", 9777).unwrap().fp_hex, live);
        assert!(k.find_by_fp(&dead).is_some());
        // A placeholder appended later never displaces a real pin.
        k.hosts.push(KnownHost {
            addr: "127.0.0.1".into(),
            port: 9777,
            ..Default::default()
        });
        assert_eq!(k.find_by_addr("127.0.0.1", 9777).unwrap().fp_hex, live);
        k.upsert_trusted(KnownHost {
            name: "127.0.0.1".into(),
            addr: "127.0.0.1".into(),
            port: 9777,
            fp_hex: live.clone(),
            paired: true,
            ..Default::default()
        });
        assert_eq!(
            k.hosts.len(),
            2,
            "the placeholder goes, the other pin stays"
        );
        assert!(k.find_by_fp(&dead).is_some());
        assert_eq!(k.find_by_addr("127.0.0.1", 9777).unwrap().fp_hex, live);
    }

    /// Forgetting one host that has never been paired takes that host and no other.
    ///
    /// Records saved by address carry an empty fingerprint (`KnownHost { addr, port,
    /// ..Default::default() }`), and `retain(|h| h.fp_hex != key)` on an empty key would drop
    /// every one of them.
    #[test]
    fn forgetting_one_unpaired_host_keeps_the_others() {
        let mut k = KnownHosts {
            hosts: vec![
                KnownHost {
                    name: "Desk".into(),
                    addr: "192.168.1.50".into(),
                    port: 9777,
                    ..Default::default()
                },
                KnownHost {
                    name: "Shed".into(),
                    addr: "192.168.1.51".into(),
                    port: 9777,
                    ..Default::default()
                },
                KnownHost {
                    name: "Paired".into(),
                    addr: "192.168.1.52".into(),
                    port: 9777,
                    fp_hex: fp('a'),
                    ..Default::default()
                },
            ],
        };
        assert!(k.hosts.iter().all(|h| h.id.is_some()), "ids are minted");

        // An empty fingerprint is not a key, in either direction.
        assert!(!k.remove_by_fp(""), "an empty fingerprint removes nothing");
        assert_eq!(k.hosts.len(), 3);
        assert!(k.find_by_fp("").is_none(), "and finds nothing");

        // Forget "Shed" by the card's own identity.
        let shed = k.hosts[1].id.clone();
        assert!(k.remove_card(shed.as_deref(), "192.168.1.51", 9777));
        let left: Vec<&str> = k.hosts.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(left, ["Desk", "Paired"], "only the named card went");

        // A record old enough to predate the minted ids still resolves by address.
        k.hosts[0].id = None;
        assert!(k.remove_card(None, "192.168.1.50", 9777));
        assert_eq!(k.hosts.len(), 1);
        // …and a card naming nothing in the file removes nothing.
        assert!(!k.remove_card(None, "192.168.1.99", 9777));
        assert_eq!(k.hosts.len(), 1);
    }

    /// An advert lands on the fingerprint match, not a stale namesake earlier in the file.
    #[test]
    fn learn_target_prefers_the_fingerprint_match() {
        let (dead, live) = (fp('c'), fp('a'));
        let mut k = KnownHosts {
            hosts: vec![
                KnownHost {
                    addr: "127.0.0.1".into(),
                    port: 9777,
                    fp_hex: dead.clone(),
                    ..Default::default()
                },
                KnownHost {
                    addr: "127.0.0.1".into(),
                    port: 9777,
                    fp_hex: live.clone(),
                    ..Default::default()
                },
            ],
        };
        learn_target(&mut k, &live, "127.0.0.1", 9777).unwrap().os = "windows".into();
        assert_eq!(k.find_by_fp(&live).unwrap().os, "windows");
        assert_eq!(k.find_by_fp(&dead).unwrap().os, "");
        // A pin nobody holds is not its neighbour's; no pin names only a placeholder.
        assert!(learn_target(&mut k, &fp('e'), "127.0.0.1", 9777).is_none());
        assert!(learn_target(&mut k, "", "127.0.0.1", 9777).is_none());
        // Unknown host: write nothing.
        assert!(learn_target(&mut k, &fp('e'), "10.0.0.9", 9777).is_none());
    }

    /// The one pin rule: two fingerprints decide alone, whatever their hex case, and an empty
    /// one decides nothing. With both OS installs of a dual-boot box saved at one address,
    /// each lookup picks by fingerprint.
    #[test]
    fn two_pins_settle_identity_and_an_empty_one_settles_nothing() {
        let (windows, linux) = (fp('a'), fp('b'));
        assert_eq!(same_pin(&windows, &windows.to_uppercase()), Some(true));
        assert_eq!(same_pin(&windows, &linux), Some(false));
        assert_eq!(same_pin(&windows, ""), None);
        assert_eq!(same_pin("", &linux), None);
        assert_eq!(same_pin("", ""), None);

        let at = |name: &str, fp_hex: &str| KnownHost {
            name: name.into(),
            addr: "192.168.1.9".into(),
            fp_hex: fp_hex.into(),
            ..Default::default()
        };
        let k = KnownHosts {
            hosts: vec![at("Windows", &windows), at("Linux", &linux)],
        };
        let resolved = |fp_hex: &str| k.resolve(Some(fp_hex), "192.168.1.9", 9777).unwrap();
        assert_eq!(resolved(&windows).name, "Windows");
        assert_eq!(resolved(&linux.to_uppercase()).name, "Linux");
        assert_eq!(
            k.find_by_fp(&windows.to_uppercase()).unwrap().name,
            "Windows"
        );
        assert!(k.find_by_fp("").is_none());
        // A third certificate at that address is neither of them.
        assert!(k.resolve(Some(&fp('c')), "192.168.1.9", 9777).is_none());
    }

    /// Both OS installs of a dual-boot box at one address: a pin resolves its own record or
    /// the placeholder waiting for it, never the sibling. Only a bare address falls back.
    #[test]
    fn a_pin_resolves_its_own_record_never_the_sibling() {
        let (windows, linux) = (fp('a'), fp('b'));
        let mut k = KnownHosts {
            hosts: vec![KnownHost {
                name: "Desk (Windows)".into(),
                addr: "192.168.1.9".into(),
                port: 9777,
                fp_hex: windows.clone(),
                paired: true,
                ..Default::default()
            }],
        };
        assert!(k.resolve(Some(&linux), "192.168.1.9", 9777).is_none());
        assert!(k.resolve(Some(""), "192.168.1.9", 9777).is_none());
        assert!(k.placeholder_at("192.168.1.9", 9777).is_none());
        assert_eq!(
            k.resolve(None, "192.168.1.9", 9777).unwrap().fp_hex,
            windows
        );
        // A moved lease is still the same pin.
        let moved = k.resolve(Some(&windows), "192.168.1.20", 9777);
        assert_eq!(moved.unwrap().name, "Desk (Windows)");

        k.hosts.push(KnownHost {
            name: "Desk (Linux)".into(),
            addr: "192.168.1.9".into(),
            port: 9777,
            ..Default::default()
        });
        assert_eq!(k.placeholder_at("192.168.1.9", 9777), Some(1));
        let waiting = k.resolve(Some(&linux), "192.168.1.9", 9777);
        assert_eq!(waiting.unwrap().name, "Desk (Linux)");
        // An advert from the second OS teaches its placeholder, not the Windows record.
        learn_target(&mut k, "", "192.168.1.9", 9777).unwrap().os = "linux/arch/cachyos".into();
        assert_eq!(k.hosts[0].os, "");
        assert_eq!(k.hosts[1].os, "linux/arch/cachyos");
    }

    /// An advert writes what it carries, leaves omitted fields, and reports no change
    /// on a repeat — so every discovery tick can call it.
    #[test]
    fn apply_advert_learns_what_it_carries_and_keeps_what_it_omits() {
        let mut h = KnownHost::default();
        let mac = vec!["aa:bb:cc:dd:ee:ff".to_string()];
        assert!(apply_advert(&mut h, "", &mac, "linux/arch", Some(47991)));
        assert_eq!(h.mac, mac);
        assert_eq!(h.os, "linux/arch");
        assert_eq!(h.mgmt_port, Some(47991));
        assert!(!apply_advert(&mut h, "", &mac, "linux/arch", Some(47991)));
        // Absent fields must not overwrite a known MAC — that would cost wake.
        assert!(!apply_advert(&mut h, "", &[], "", None));
        assert_eq!(h.mac, mac);
        assert_eq!(h.os, "linux/arch");
        assert_eq!(h.mgmt_port, Some(47991));
        // 0 is "not advertised" from a caller with no Option — not a port.
        assert!(!apply_advert(&mut h, "", &[], "", Some(0)));
        assert_eq!(h.mgmt_port, Some(47991));
        assert!(apply_advert(&mut h, "", &[], "", Some(47992)));
        assert_eq!(h.mgmt_port, Some(47992));
    }

    /// `wake_mac` in `clients/shared/advert-vectors.json`, which Apple and Android replay too.
    #[test]
    fn an_advert_teaches_a_wake_mac_and_never_replaces_one() {
        let raw = include_str!("../../../../../clients/shared/advert-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).unwrap();
        let macs = |v: &serde_json::Value| -> Vec<String> {
            v.as_array()
                .unwrap()
                .iter()
                .map(|m| m.as_str().unwrap().to_string())
                .collect()
        };
        for row in file["wake_mac"].as_array().unwrap() {
            let mut h = KnownHost {
                mac: macs(&row["saved"]),
                ..Default::default()
            };
            apply_advert(&mut h, "", &macs(&row["advert"]), "", None);
            assert_eq!(h.mac, macs(&row["expect"]), "{}", row["name"]);
        }
    }

    /// An advertised address never moves a pinned card: two machines sharing a hostname
    /// hand each other's IPs to both adverts. It waits in `prev_addrs` for `probe_known`.
    #[test]
    fn apply_advert_notes_its_address_without_moving() {
        let mut h = KnownHost {
            addr: "192.168.1.9".into(),
            fp_hex: "ab".repeat(32),
            ..Default::default()
        };
        assert!(apply_advert(&mut h, "192.168.1.20", &[], "", None));
        assert_eq!(h.addr, "192.168.1.9");
        assert_eq!(h.prev_addrs, ["192.168.1.20"]);
        assert!(!apply_advert(&mut h, "192.168.1.20", &[], "", None));
        assert!(!apply_advert(&mut h, "192.168.1.9", &[], "", None));
        // Nothing to verify a candidate against without a pin.
        let mut bare = KnownHost {
            addr: "192.168.1.9".into(),
            ..Default::default()
        };
        assert!(!apply_advert(&mut bare, "192.168.1.20", &[], "", None));
        assert!(bare.prev_addrs.is_empty());
    }

    /// A card follows the host's renames while it carries the host's own name, and keeps one
    /// the player typed.
    #[test]
    fn a_card_follows_the_host_name_unless_the_player_named_it() {
        let mut h = KnownHost {
            name: "bazzite".into(),
            ..Default::default()
        };
        assert!(h.follow_advert_name("bazzite"));
        assert!(!h.follow_advert_name("bazzite"));
        assert!(!h.follow_advert_name(""));
        assert!(h.follow_advert_name("Living Room"));
        assert_eq!(h.name, "Living Room");
        h.name = "Couch".into();
        assert!(h.follow_advert_name("Den"));
        assert_eq!(h.name, "Couch");
        // A legacy record whose name already differs from the first advert keeps it.
        let mut old = KnownHost {
            name: "Desk".into(),
            ..Default::default()
        };
        old.follow_advert_name("box");
        assert_eq!(old.name, "Desk");
    }

    /// Pins render in card order, deduplicated; dangling ids disappear, never error.
    #[test]
    fn resolved_pins_drop_duplicates_and_dangling_ids() {
        use crate::presets::{PresetsFile, StreamPreset};
        let catalog = PresetsFile {
            version: 1,
            presets: vec![
                StreamPreset {
                    id: "aaaaaaaaaaaa".into(),
                    name: "Work".into(),
                    ..StreamPreset::new("")
                },
                StreamPreset {
                    id: "bbbbbbbbbbbb".into(),
                    name: "Game".into(),
                    ..StreamPreset::new("")
                },
            ],
        };
        let h = KnownHost {
            pinned_presets: vec![
                "bbbbbbbbbbbb".into(),
                "deleted00000".into(),
                "bbbbbbbbbbbb".into(),
                "aaaaaaaaaaaa".into(),
            ],
            ..Default::default()
        };
        let names: Vec<&str> = h
            .resolved_pins(&catalog)
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["Game", "Work"]);
        assert!(KnownHost::default().resolved_pins(&catalog).is_empty());
    }

    /// A typed edit moves the address the way a re-key does and replaces the MACs; blank
    /// fields are no edit; a typed MAC outranks any advert.
    #[test]
    fn a_typed_edit_moves_the_address_and_owns_the_macs() {
        let typed = vec!["01:02:03:04:05:06".to_string()];
        let learned = vec!["aa:bb:cc:dd:ee:ff".to_string()];
        let mut h = KnownHost {
            name: "Desk".into(),
            addr: "192.168.1.9".into(),
            fp_hex: fp('a'),
            mac: learned.clone(),
            ..Default::default()
        };
        assert!(h.apply_edit(&HostEdit {
            name: Some(" Den ".into()),
            addr: Some("192.168.1.20".into()),
            port: Some(9800),
            macs: Some(typed.clone()),
            ..Default::default()
        }));
        assert_eq!(h.name, "Den");
        assert_eq!((h.addr.as_str(), h.port), ("192.168.1.20", 9800));
        assert_eq!(h.prev_addrs, ["192.168.1.9"]);
        assert_eq!(h.mac, typed);

        let blank = HostEdit {
            name: Some("  ".into()),
            addr: Some(String::new()),
            ..Default::default()
        };
        assert!(!h.apply_edit(&blank));
        assert_eq!(h.name, "Den");
        assert!(!apply_advert(&mut h, "", &learned, "", None));
        assert_eq!(h.mac, typed);

        // Cleared, the next advert may teach one again.
        assert!(h.apply_edit(&HostEdit {
            macs: Some(Vec::new()),
            ..Default::default()
        }));
        assert!(apply_advert(&mut h, "", &learned, "", None));
        assert_eq!(h.mac, learned);
    }

    /// Add saves an unpinned placeholder with its MACs; the same address again edits it; the
    /// first pairing pins it and keeps what was typed.
    #[test]
    fn an_added_host_waits_as_a_placeholder_for_its_first_pairing() {
        let macs = vec!["aa:bb:cc:dd:ee:ff".to_string()];
        let mut k = KnownHosts::default();
        let edit = HostEdit {
            addr: Some("192.168.1.9".into()),
            port: Some(9777),
            macs: Some(macs.clone()),
            ..Default::default()
        };
        assert_eq!(k.add(&edit).unwrap(), AddOutcome::Added);
        assert_eq!(k.hosts[0].name, "192.168.1.9");
        assert!(k.hosts[0].fp_hex.is_empty());
        assert_eq!(k.hosts[0].mac, macs);
        assert_eq!(k.add(&edit).unwrap(), AddOutcome::Unchanged);

        let named = HostEdit {
            name: Some("Desk".into()),
            ..edit.clone()
        };
        assert_eq!(k.add(&named).unwrap(), AddOutcome::Edited);
        assert_eq!(k.hosts.len(), 1);
        assert_eq!(k.hosts[0].name, "Desk");

        // The CLI pairs with the address as the name.
        k.upsert_trusted(KnownHost {
            name: "192.168.1.9".into(),
            addr: "192.168.1.9".into(),
            port: 9777,
            fp_hex: fp('a'),
            paired: true,
            ..Default::default()
        });
        assert_eq!(k.hosts.len(), 1);
        assert_eq!(k.hosts[0].name, "Desk");
        assert_eq!(k.hosts[0].mac, macs);
        assert!(k.add(&HostEdit::default()).is_err());
    }

    /// An advert with a saved host's name beside a pin of its own changes no pin: not where the
    /// host is saved, not where it moves to, and not on a placeholder at another address. A
    /// record from trust on first use holds as one from a PIN does.
    #[test]
    fn a_saved_name_lends_itself_to_no_other_pin() {
        let (name, own) = ("ab".repeat(32), "07".repeat(32));
        let saved = |pq_pin: &str| KnownHost {
            fp_hex: name.clone(),
            addr: "10.0.0.2".into(),
            port: 9777,
            pq_pin: pq_pin.into(),
            pq_confirmed: !pq_pin.is_empty(),
            ..Default::default()
        };
        let placeholder = KnownHost {
            addr: "10.0.0.3".into(),
            port: 9777,
            ..Default::default()
        };
        let forged = |addr: &str| HostEdit {
            fp: Some(name.clone()),
            pq: Some([9; 32]),
            ..HostEdit::typed("Desk".into(), addr.into(), 9777)
        };
        for held in [own.as_str(), ""] {
            for addr in ["10.0.0.2", "10.0.0.3", "10.0.0.4"] {
                let mut k = KnownHosts {
                    hosts: vec![saved(held), placeholder.clone()],
                };
                k.add(&forged(addr)).unwrap();
                let named = k.hosts.iter().filter(|h| h.fp_hex == name);
                let pins: Vec<_> = named.map(|h| (&*h.pq_pin, h.pq_confirmed)).collect();
                assert!(!pins.is_empty());
                assert!(
                    pins.iter().all(|p| *p == (held, !held.is_empty())),
                    "{held:?} at {addr}: {pins:?}"
                );
            }
        }
    }

    /// `add` files a pin once and never over another. A placeholder takes an advertised pin,
    /// and its label only while named after its address; the same pin again changes nothing; a
    /// moved lease re-points the record; the other OS of a dual-boot box is filed beside the
    /// first. A typed address never edits the record pinned there: not its name, not its MACs.
    #[test]
    fn add_files_a_pin_once_and_never_over_another() {
        use AddOutcome::*;
        let learned = vec!["aa:bb:cc:dd:ee:ff".to_string()];
        let at = "192.168.1.9";
        let moved = Moved {
            from: format!("{at}:9777"),
        };
        for (seed, (addr, fp, name), want, after) in [
            (
                (at, at, ""),
                (at, "ABC123", Some("Den")),
                Pinned,
                vec![("Den", at, "abc123")],
            ),
            (
                ("Rig", at, ""),
                (at, "abc123", Some("Den")),
                Pinned,
                vec![("Rig", at, "abc123")],
            ),
            (
                ("Desk", at, "ABC123"),
                (at, "abc123", Some("Den")),
                Unchanged,
                vec![("Desk", at, "ABC123")],
            ),
            (
                ("Desk", at, "abc123"),
                (at, "beef", None),
                Added,
                vec![("Desk", at, "abc123"), (at, at, "beef")],
            ),
            (
                ("Desk", at, "abc123"),
                ("192.168.1.50", "abc123", None),
                moved,
                vec![("Desk", "192.168.1.50", "abc123")],
            ),
            (
                ("Win", at, "abc123"),
                (at, "", Some("Linux")),
                Added,
                vec![("Win", at, "abc123"), ("Linux", at, "")],
            ),
        ] {
            let (name0, addr0, fp0) = seed;
            let mut k = KnownHosts {
                hosts: vec![KnownHost {
                    name: name0.into(),
                    addr: addr0.into(),
                    fp_hex: fp0.into(),
                    mac: learned.clone(),
                    ..Default::default()
                }],
            };
            let edit = HostEdit {
                name: name.map(str::to_string),
                addr: Some(addr.into()),
                macs: fp.is_empty().then(|| vec!["01:02:03:04:05:06".into()]),
                fp: Some(fp.into()),
                ..Default::default()
            };
            assert_eq!(k.add(&edit).unwrap(), want, "{seed:?} + {addr} {fp}");
            let got: Vec<_> = k
                .hosts
                .iter()
                .map(|h| (h.name.as_str(), h.addr.as_str(), h.fp_hex.as_str()))
                .collect();
            assert_eq!(got, after, "{seed:?} + {addr} {fp}");
            assert_eq!(k.hosts[0].mac, learned, "{seed:?} + {addr} {fp}");
        }
    }

    fn failed(addr: &str, port: &str, macs: &str) -> Option<HostField> {
        HostEdit::parse(addr, port, macs).err().map(|e| e.field)
    }

    #[test]
    fn typed_fields_become_one_store_edit() {
        let edit = HostEdit::parse(" desk.lan ", "", "AA-BB-CC-DD-EE-FF").unwrap();
        assert_eq!(edit.addr.as_deref(), Some("desk.lan"));
        assert_eq!(edit.port, Some(9777));
        assert_eq!(edit.macs, Some(vec!["aa:bb:cc:dd:ee:ff".to_string()]));
        assert_eq!(edit.name, None);
        // A pasted host:port wins over the port field; an empty MAC field clears.
        let edit = HostEdit::parse("192.168.1.20:9800", "9777", "").unwrap();
        assert_eq!(
            (edit.addr.as_deref(), edit.port),
            (Some("192.168.1.20"), Some(9800))
        );
        assert_eq!(edit.macs, Some(Vec::new()));
        // A bare IPv6 keeps its colons.
        let edit = HostEdit::parse("::1", "9777", "").unwrap();
        assert_eq!((edit.addr.as_deref(), edit.port), (Some("::1"), Some(9777)));
    }

    /// The console's form stores an address as the dialogs do: bare, a pasted port taken off.
    #[test]
    fn a_console_entry_is_stored_bare() {
        let typed = |addr: &str| {
            let edit = HostEdit::typed("Desk".into(), addr.into(), 9777);
            (edit.addr.unwrap(), edit.port.unwrap())
        };
        assert_eq!(typed("[200:abcd::1]"), ("200:abcd::1".into(), 9777));
        assert_eq!(typed("[200:abcd::1]:9800"), ("200:abcd::1".into(), 9800));
        assert_eq!(typed("200:abcd::1"), ("200:abcd::1".into(), 9777));
        assert_eq!(typed(" desk.lan:9800 "), ("desk.lan".into(), 9800));
        // What reads as no host stays as typed, for the form to refuse.
        assert_eq!(typed("[::1"), ("[::1".into(), 9777));
    }

    #[test]
    fn a_refused_value_names_its_field() {
        assert_eq!(failed("  ", "9777", ""), Some(HostField::Addr));
        assert_eq!(failed("desk", "0", ""), Some(HostField::Port));
        assert_eq!(failed("desk", "70000", ""), Some(HostField::Port));
        assert_eq!(failed("desk", "port", ""), Some(HostField::Port));
        assert_eq!(failed("desk", "9777", "aa:bb"), Some(HostField::Macs));
    }

    /// A host as `clients/shared/address-vectors.json` writes one. A `pick` host has no `fp`
    /// and is paired.
    pub(crate) fn vector_host(v: &serde_json::Value) -> KnownHost {
        let addrs = |k: &str| v[k].as_array().into_iter().flatten();
        KnownHost {
            addr: v["addr"].as_str().unwrap().into(),
            port: v["port"].as_u64().unwrap() as u16,
            fp_hex: v["fp"].as_str().unwrap_or("ab12").into(),
            keep_addr: v["keep"].as_bool().unwrap_or(false),
            added_addrs: addrs("added")
                .map(|a| AddedAddr {
                    addr: a["addr"].as_str().unwrap().into(),
                    port: a["port"].as_u64().unwrap() as u16,
                })
                .collect(),
            prev_addrs: addrs("left")
                .map(|a| a.as_str().unwrap().to_string())
                .collect(),
            ..Default::default()
        }
    }

    /// A card as the vector file expects one back.
    fn vector_card(h: &KnownHost, with_fp: bool) -> serde_json::Value {
        let added: Vec<_> = (h.added_addrs.iter())
            .map(|a| serde_json::json!({ "addr": a.addr, "port": a.port }))
            .collect();
        let mut card = serde_json::json!({
            "addr": h.addr, "port": h.port, "added": added, "left": h.prev_addrs,
        });
        if with_fp {
            card["fp"] = h.fp_hex.clone().into();
        }
        card
    }

    fn vector_store(v: &serde_json::Value) -> KnownHosts {
        KnownHosts {
            hosts: v.as_array().unwrap().iter().map(vector_host).collect(),
        }
    }

    fn vector_cards(known: &KnownHosts) -> serde_json::Value {
        (known.hosts.iter().map(|h| vector_card(h, true))).collect()
    }

    pub(crate) fn address_vectors(section: &str, at_least: usize) -> Vec<serde_json::Value> {
        let raw = include_str!("../../../../../clients/shared/address-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
        let cases = file[section].as_array().expect("the section").clone();
        assert!(cases.len() >= at_least, "the vector file is the contract");
        cases
    }

    /// Moving a host, giving it an address and editing its address, from the shared vector
    /// file.
    #[test]
    fn shared_address_vectors_agree_on_one_host() {
        let at = |v: &serde_json::Value| {
            let port = v["port"].as_u64().unwrap() as u16;
            (v["addr"].as_str().unwrap().to_string(), port)
        };
        for case in address_vectors("move", 5) {
            let mut h = vector_host(&case["host"]);
            let (addr, port) = at(&case["to"]);
            h.move_to(&addr, port);
            assert_eq!(vector_card(&h, false), case["expect"], "{}", case["name"]);
        }
        for case in address_vectors("give", 4) {
            let mut h = vector_host(&case["host"]);
            let (addr, port) = at(&case["give"]);
            h.add_addr(&addr, port);
            assert_eq!(vector_card(&h, false), case["expect"], "{}", case["name"]);
        }
        for case in address_vectors("edit", 4) {
            let mut h = vector_host(&case["host"]);
            let (addr, port) = at(&case["to"]);
            h.apply_edit(&HostEdit::typed(String::new(), addr, port));
            assert_eq!(vector_card(&h, false), case["expect"], "{}", case["name"]);
        }
        for case in address_vectors("list", 3) {
            let rows: Vec<_> = (vector_host(&case["host"]).addr_rows().iter())
                .map(|r| {
                    serde_json::json!({
                        "text": r.text(), "addr": r.addr, "port": r.port,
                        "in_use": r.in_use, "added": r.added,
                    })
                })
                .collect();
            assert_eq!(
                serde_json::Value::from(rows),
                case["expect"],
                "{}",
                case["name"]
            );
        }
        let mut h = vector_host(&address_vectors("list", 3)[0]["host"]);
        assert!(h.remove_addr("100.64.0.7", 9777) && !h.remove_addr("10.0.0.9", 9777));
        assert_eq!(
            h.addr_rows().len(),
            3,
            "only an address the player gave is removed"
        );
        // A typed address: a paired host keeps it and stays, one with no pin moves there.
        assert!(h.give_addr("100.64.0.9", None) && h.addr == "192.168.1.50");
        assert!(h.is_added("100.64.0.9", 9777));
        h.fp_hex.clear();
        assert!(h.give_addr("192.168.1.60", Some(9778)));
        assert_eq!((h.addr.as_str(), h.port), ("192.168.1.60", 9778));
        assert!(!h.prev_addrs.contains(&"192.168.1.50".to_string()));
    }

    /// One sweep's answers: the paired host moves to where it answered, and the card typed at
    /// its VPN address, which answered as its certificate, folds into it.
    #[test]
    fn a_sweep_settles_a_move_and_a_fold_in_one_pass() {
        let fp = "ab".repeat(32);
        let host = |addr: &str, fp_hex: &str| KnownHost {
            addr: addr.into(),
            port: 9777,
            fp_hex: fp_hex.into(),
            ..Default::default()
        };
        let asked = vec![host("192.168.1.9", &fp), host("100.64.0.7", "")];
        let mut known = KnownHosts {
            hosts: asked.clone(),
        };
        let at = |addr: &str| Some((addr.to_string(), 9777));
        let found = [
            Answered {
                at: at("192.168.1.20"),
                who: None,
            },
            Answered {
                at: at("100.64.0.7"),
                who: Some(fp.clone()),
            },
        ];
        assert_eq!(known.settle(&asked, &found), (vec![true, false], true));
        assert_eq!(known.hosts.len(), 1);
        assert_eq!(known.hosts[0].addr, "192.168.1.20");
        assert_eq!(known.hosts[0].prev_addrs, ["192.168.1.9"]);
        assert!(known.hosts[0].is_added("100.64.0.7", 9777));
        // The host is silent everywhere but the typed card's address: it moves there.
        let mut known = KnownHosts {
            hosts: asked.clone(),
        };
        let found = [Answered::default(), found[1].clone()];
        assert_eq!(known.settle(&asked, &found), (vec![true, false], true));
        assert_eq!(known.hosts[0].addr, "100.64.0.7");
    }

    /// A typed address, a card with no pin that answers and a pairing, from the shared vector
    /// file: each ends in one card per host.
    #[test]
    fn shared_address_vectors_agree_on_the_store() {
        let at = |case: &serde_json::Value, k: &str| {
            let port = case[k]["port"].as_u64().unwrap() as u16;
            (case[k]["addr"].as_str().unwrap().to_string(), port)
        };
        for case in address_vectors("typed", 7) {
            let mut known = vector_store(&case["saved"]);
            let (addr, port) = at(&case, "typed");
            let answered = case["answered"].as_str().filter(|fp| !fp.is_empty());
            let did = known.add_answering(&HostEdit::typed(String::new(), addr, port), answered);
            let joined = matches!(did, Ok(TypedAdd::Joined { .. }));
            assert_eq!(joined, case["joined"], "{}", case["name"]);
            assert_eq!(vector_cards(&known), case["expect"], "{}", case["name"]);
        }
        for case in address_vectors("fold", 3) {
            let mut known = vector_store(&case["saved"]);
            let (addr, port) = at(&case, "at");
            let move_there = !case["host_up"].as_bool().unwrap();
            known.fold_answered(case["answered"].as_str().unwrap(), &addr, port, move_there);
            assert_eq!(vector_cards(&known), case["expect"], "{}", case["name"]);
        }
        for case in address_vectors("pair", 4) {
            let mut known = vector_store(&case["saved"]);
            let (addr, port) = at(&case, "at");
            let pin = case["pin"].as_str().unwrap();
            known.upsert_trusted(trusted_entry("", &addr, port, pin, true, &[]));
            assert_eq!(vector_cards(&known), case["expect"], "{}", case["name"]);
        }
    }
}
