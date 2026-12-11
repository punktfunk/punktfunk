//! Edits of the document the commands and the workers' answers make: saved hosts, their
//! bindings, and the profile catalog. Each goes through [`ConsoleStore::edit`], one writer for
//! the whole document.
//!
//! [`ConsoleStore::edit`]: crate::services::store::console::ConsoleStore::edit
use pf_client_core::trust::{self, same_pin, HostEdit, TypedAdd};
use punktfunk_core::client::PairedHost;

use super::workers::PairOutcome;
use super::Service;
use crate::core::model::KnownHost;
use crate::services::discovery::DiscoveredHost;
use crate::services::store::{self, shared, ExitAction};

impl Service {
    /// Point one title at a catalog profile, or clear it. Refuses an id the catalog does not
    /// hold: the record must never name a profile nothing resolves, and the shell can only
    /// offer ids it was handed, so one that misses means the two went out of step.
    pub(super) fn bind_game_preset(&self, key: &str, game: &str, profile_id: Option<&str>) {
        self.store.edit(|state| {
            if let Some(id) = profile_id {
                if !state.profiles.iter().any(|p| p.id == id) {
                    tracing::warn!(%id, "console: bind to a profile this document does not hold");
                    return false;
                }
            }
            let Some(i) = shared::find_known(&state.known_hosts, key) else {
                tracing::warn!(%key, "console: profile bind for an unknown host");
                return false;
            };
            let host = &mut state.known_hosts[i];
            if host.game_profile(game) == profile_id {
                return false;
            }
            host.bind_game_preset(game, profile_id);
            true
        });
    }

    /// The host's default binding, through the shared edit; the carousel re-reads on a change.
    pub(super) fn bind_host_profile(&self, key: &str, profile_id: Option<String>) {
        self.store
            .edit(|state| shared::bind_host_profile(state, key, profile_id));
    }

    /// A pinned card on or off, through the shared edit; the carousel re-reads on a change.
    pub(super) fn set_pin(&self, key: &str, profile_id: String, pin: bool) {
        self.store
            .edit(|state| shared::set_pin(state, key, profile_id, pin));
    }

    /// The host profile this console plays as on a saved host.
    pub(super) fn set_profile(
        &self,
        key: &str,
        profile: Option<pf_client_core::profiles::ProfilePick>,
    ) {
        self.store.edit(|state| {
            let Some(i) = shared::find_known(&state.known_hosts, key) else {
                tracing::warn!(%key, "console: profile pick for an unknown host");
                return false;
            };
            let host = &mut state.known_hosts[i];
            if host.profile == profile {
                return false;
            }
            host.profile = profile;
            true
        });
    }

    /// Drop both pinned certificates and keep the record: the next connect asks for a PIN
    /// again, and the row's key changes with its fingerprint.
    pub(super) fn unpair_host(&self, key: &str) {
        self.store.edit(|state| {
            let Some(i) = shared::find_known(&state.known_hosts, key) else {
                tracing::warn!(%key, "console: unpair for an unknown host");
                return false;
            };
            state.known_hosts[i].unpair();
            // An unpaired host opens no library, so it is no default either.
            let id = state.known_hosts[i].id.clone();
            pf_client_core::start::clear_default(&mut state.settings, id.as_deref());
            true
        });
    }

    /// Create or replace one profile in the document; the shell reads its catalog from there.
    pub(super) fn save_preset(&self, id: String, name: String, overrides: serde_json::Value) {
        let overrides = serde_json::from_value(overrides).unwrap_or_default();
        self.store.edit(|state| {
            match state.profiles.iter_mut().find(|p| p.id == id) {
                Some(p) => {
                    p.name = name;
                    p.overrides = overrides;
                }
                None => {
                    let mut p = pf_client_core::presets::StreamPreset::new(name);
                    p.id = id;
                    p.overrides = overrides;
                    state.profiles.push(p);
                }
            }
            true
        });
    }

    /// Drop one profile through the shared edit; the carousel re-reads on a change.
    pub(super) fn delete_preset(&self, id: &str) {
        self.store.edit(|state| shared::delete_profile(state, id));
    }

    /// Stamps now as the last connect to the host named `name`, on each of its records: the host
    /// list orders by it when the player sorts by Last connected.
    pub fn connected(&self, name: [u8; 32]) {
        self.store
            .edit(|state| store::touch_last_used(&mut state.known_hosts, name));
    }

    /// Save the ML-DSA-87 pins the speed tests sent back.
    pub(super) fn keep_pq_pins(&mut self) {
        for (name, pin) in self.pq_kept.try_iter() {
            self.store.edit(|state| state.keep_pq_pin(&name, Some(pin)));
        }
    }

    /// Save a host this console just paired with, returning its row key. Every record of the
    /// host keeps the ML-DSA-87 pin the pairing returned, or none: a pairing starts it over. A
    /// host new to this console gets a Desktop profile card, unless this console already plays
    /// every host in Desktop mouse mode.
    pub(super) fn remember_paired(&mut self, outcome: PairOutcome, paired: PairedHost) -> String {
        let key = shared::host_key(&trust::hex(&paired.host), &outcome.addr, outcome.port);
        let seeds = crate::core::settings::default_document().mouse_mode
            != pf_client_core::trust::MouseMode::Desktop.as_name();
        self.store.edit(|state| {
            // Bindings and collections stay with the record holding this pin, or ride over from
            // a placeholder at the address: `upsert_paired` carries them.
            let mut record = KnownHost {
                shared: pf_client_core::trust::KnownHost {
                    name: outcome.name,
                    addr: outcome.addr,
                    port: outcome.port,
                    mgmt_port: outcome.mgmt_port,
                    mac: outcome.mac,
                    os: outcome.os,
                    ..Default::default()
                },
                ..KnownHost::default()
            };
            record.set_fingerprint(paired.host);
            record.set_pq(paired.pq);
            if let Some(fresh) = store::upsert_paired(&mut state.known_hosts, record) {
                if seeds {
                    store::seed_new_host_profiles(fresh, &mut state.profiles);
                }
            }
            true
        });
        // It answered a handshake a moment ago, so the pip should not wait for the next sweep.
        self.last_sweep = None;
        key
    }

    /// Saves each typed address a worker has asked about by the shared store's rule
    /// (`trust::KnownHosts::add_answering`): a saved host that answers there gets the address
    /// on its card and pairs no second time.
    pub(super) fn drain_typed(&mut self) {
        let asked: Vec<_> = self.typed.try_iter().collect();
        for (edit, who) in asked {
            let mut joined = None;
            self.store.edit(|state| {
                let added = store::with_shared(&mut state.known_hosts, FRESH, |known| {
                    known.add_answering(&edit, who.as_deref())
                });
                match added {
                    Ok(TypedAdd::Joined { name, changed }) => {
                        joined = Some(name);
                        changed
                    }
                    Ok(TypedAdd::Saved(_)) => true,
                    Err(e) => {
                        tracing::warn!(error = %e, "console: typed host not saved");
                        false
                    }
                }
            });
            if let Some(name) = joined {
                self.notice(pf_l10n::client::hosts_address_joined(&name));
            }
            self.last_sweep = None;
        }
    }

    pub(super) fn update_host(&mut self, key: &str, name: String, addr: String, port: u16) {
        let (addr, port) = typed(addr, port);
        let edited = self.store.edit(|state| {
            let Some(i) = shared::find_known(&state.known_hosts, key) else {
                return false;
            };
            // Edited in place rather than removed and re-added: the fingerprint, the learned
            // MAC and every per-game override hang off this record, and re-adding would
            // silently unpair a host somebody only renamed.
            let h = &mut state.known_hosts[i];
            h.name = if name.trim().is_empty() {
                addr.clone()
            } else {
                name
            };
            // A person's edit: the new address is theirs, in place of the one edited.
            h.apply_edit(&HostEdit {
                addr: Some(addr),
                port: Some(port),
                ..Default::default()
            });
            true
        });
        if edited {
            // The address may have moved, and its covers are keyed by it.
            self.last_sweep = None;
            self.store
                .with(|s| crate::services::art::reconcile_host_caches(&s.known_hosts));
        } else {
            tracing::warn!("console: edit for an unknown host ({key}) — ignoring");
        }
    }

    /// One edit of a saved host's Addresses list, by `f`, which says whether the record changed.
    pub(super) fn edit_addresses(&mut self, key: &str, f: impl FnOnce(&mut KnownHost) -> bool) {
        let edited = self.store.edit(|state| {
            shared::find_known(&state.known_hosts, key)
                .is_some_and(|i| f(&mut state.known_hosts[i]))
        });
        if edited {
            // The host may answer at another address now, and its covers are keyed by it.
            self.last_sweep = None;
            self.store
                .with(|s| crate::services::art::reconcile_host_caches(&s.known_hosts));
        }
    }

    /// Saves `mgmt` as a paired host's management port, as its advert would have: a scripted run
    /// where mDNS does not reach (a container) names it instead.
    pub fn set_mgmt_port(&self, addr: &str, port: Option<u16>, mgmt: u16) {
        self.store.edit(|state| {
            let Some(h) = state
                .known_hosts
                .iter_mut()
                .find(|h| h.addr == addr && port.is_none_or(|p| h.port == p) && h.is_paired())
            else {
                return false;
            };
            let changed = h.shared.mgmt_port != Some(mgmt);
            h.shared.mgmt_port = Some(mgmt);
            changed
        });
    }

    pub(super) fn forget_host(&mut self, key: &str) {
        let mut gone: Option<KnownHost> = None;
        self.store.edit(|state| {
            let Some(i) = shared::find_known(&state.known_hosts, key) else {
                return false;
            };
            let removed = state.known_hosts.remove(i);
            // A host the list no longer shows must not stay the default, nor the one the
            // console enters on.
            pf_client_core::start::clear_default(&mut state.settings, removed.id.as_deref());
            let at = (removed.addr.clone(), removed.port);
            state.selected_host.take_if(|selected| *selected == at);
            let removed_key = shared::known_host_key(&removed);
            state.last_host_key.take_if(|k| *k == removed_key);
            gone = Some(removed);
            true
        });
        let Some(gone) = gone else {
            tracing::warn!("console: forget for an unknown host ({key}) — ignoring");
            return;
        };
        tracing::info!(
            "console: forgot {} ({}:{})",
            gone.name,
            gone.addr,
            gone.port
        );
        // Its covers are keyed by host and would otherwise outlive the record. The cache walk
        // runs on the reconcile's own thread, off the render loop.
        self.store
            .with(|s| crate::services::art::reconcile_host_caches(&s.known_hosts));
        // It may still be advertising, in which case it comes straight back as a discovered
        // row — unsaved and unpaired, which is the honest state.
        self.last_sweep = None;
    }

    /// Writes what the finished sweep found by the shared store's rule
    /// (`trust::KnownHosts::settle`): a host moves to where it answered unless it keeps its
    /// address, and a card typed at an address a saved host answers folds into that host's
    /// card. The selected host's address follows it.
    pub(super) fn settle_sweep(&mut self) {
        let (asked, found): (Vec<_>, Vec<_>) = std::mem::take(&mut self.swept).into_iter().unzip();
        let changed = self.store.edit(|state| {
            let selected = state.selected_host.as_ref().and_then(|(addr, port)| {
                state
                    .known_hosts
                    .iter()
                    .find(|h| h.addr == *addr && h.port == *port && h.is_paired())
                    .map(|h| h.fp_hex.clone())
            });
            let changed = store::with_shared(&mut state.known_hosts, FRESH, |known| {
                known.settle(&asked, &found).1
            });
            if let Some(h) = selected.and_then(|fp| {
                let named = |h: &&KnownHost| same_pin(&h.fp_hex, &fp) == Some(true);
                state.known_hosts.iter().find(named)
            }) {
                state.selected_host = Some((h.addr.clone(), h.port));
            }
            changed
        });
        if changed {
            // A card went or a host moved: the pips are for the list as it was.
            self.last_sweep = None;
        }
    }
}

/// Copies what an advert carries onto the saved record of its host; `true` if anything changed.
/// It teaches a wake MAC but never replaces one: anything on the LAN can claim a host's address.
pub(super) fn learn_advert(h: &mut KnownHost, d: &DiscoveredHost) -> bool {
    let mut changed = false;
    if h.mac.is_empty() && !d.mac.is_empty() {
        h.mac.clone_from(&d.mac);
        changed = true;
    }
    if !d.os.is_empty() && h.os != d.os {
        h.os.clone_from(&d.os);
        changed = true;
    }
    if d.mgmt_port.is_some_and(|p| p != 0) && h.mgmt_port != d.mgmt_port {
        h.mgmt_port = d.mgmt_port;
        changed = true;
    }
    changed
}

/// A form's address as the store keeps it: bare, a pasted port in place of the field's.
pub(super) fn typed(addr: String, port: u16) -> (String, u16) {
    let edit = HostEdit::typed(String::new(), addr, port);
    (edit.addr.unwrap_or_default(), edit.port.unwrap_or(port))
}

/// What a record the shared store makes starts with of this console's own: the defaults.
const FRESH: (bool, ExitAction) = (false, ExitAction::None);
