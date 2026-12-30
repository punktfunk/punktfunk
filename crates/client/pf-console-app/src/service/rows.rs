//! The rows the shell reads: the saved hosts with their live state, their pinned profile
//! cards, the hosts only advertised, and a library in the shell's terms.
use pf_client_core::host_list::same_host;
use pf_client_core::trust;
use pf_console_ui::{HostAction, HostRow, LibraryGame};

use super::Service;
use crate::core::model::{GameEntry, KnownHost};
use crate::services::discovery::DiscoveredHost;
use crate::services::library::DEFAULT_MGMT_PORT;
use crate::services::power::PowerRights;
use crate::services::store::{shared, ExitAction};

impl Service {
    /// The adverts heard within [`crate::services::discovery::ADVERT_FOR`].
    pub(super) fn adverts(&self) -> impl Iterator<Item = &DiscoveredHost> {
        self.discovered.iter().map(|(d, _)| d)
    }

    /// The ML-DSA-87 fingerprint advertised beside `fp_hex`, while that host is on the network.
    pub fn advertised_pq(&self, fp_hex: &str) -> Option<[u8; 32]> {
        let named = |d: &&DiscoveredHost| trust::same_pin(&d.fp_hex, fp_hex) == Some(true);
        trust::parse_hex32(&self.adverts().find(named)?.pq_hex)
    }

    /// The home carousel: saved hosts in the order they were added, which the shell sorts by
    /// the player's pick, each followed by its pinned profile cards, then discovered ones. A
    /// pinned card shares its host's live state; its key rides the profile id behind a NUL, as
    /// the desktop's does.
    // Inputs: persisted hosts/profiles, adverts, reachability, rights, screens.
    // Store revision and rows_dirty gate updates; game arrivals affect no row fields.
    pub(super) fn rows(&self) -> Vec<HostRow> {
        let state = self.store.snapshot();
        let catalog = pf_client_core::presets::PresetsFile {
            version: pf_client_core::presets::PRESETS_VERSION,
            presets: state.profiles.clone(),
        };
        let hosts: Vec<(HostRow, Vec<HostRow>)> = state
            .known_hosts
            .iter()
            .map(|h| {
                let mut row = self.saved_row(h);
                row.bound_preset = h
                    .preset_id
                    .as_deref()
                    .and_then(|id| catalog.find_by_id(id))
                    .map(chip);
                let pins = h
                    .resolved_pins(&catalog)
                    .into_iter()
                    .map(|p| HostRow {
                        key: format!("{}\0{}", row.key, p.id),
                        pin: Some(chip(p)),
                        bound_preset: None,
                        ..row.clone()
                    })
                    .collect();
                (row, pins)
            })
            .collect();
        let mut saved: Vec<HostRow> = hosts
            .into_iter()
            .flat_map(|(row, pins)| std::iter::once(row).chain(pins))
            .collect();
        let mut extra: Vec<HostRow> = self
            .adverts()
            .filter(|d| !state.known_hosts.iter().any(|h| same_host(h, d)))
            .map(discovered_row)
            .collect();
        extra.sort_by(|a, b| a.name.cmp(&b.name));
        saved.extend(extra);
        saved
    }

    /// The row of the paired host named `name`: where the menu re-enters after its stream.
    pub fn row_named(&self, name: [u8; 32]) -> Option<HostRow> {
        let state = self.store.snapshot();
        let known = state.named(&name)?;
        known.is_paired().then(|| self.saved_row(known))
    }

    /// The row of the paired host at `i` in the document: where Start in opens.
    pub fn saved_row_at(&self, i: usize) -> Option<HostRow> {
        let state = self.store.snapshot();
        let known = state.known_hosts.get(i)?;
        known.is_paired().then(|| self.saved_row(known))
    }

    /// The row for a paired host by address, for a scripted run. `port` `None` takes the first.
    pub fn row_for(&self, addr: &str, port: Option<u16>) -> Option<HostRow> {
        let state = self.store.snapshot();
        let known = state
            .known_hosts
            .iter()
            .find(|h| h.addr == addr && port.is_none_or(|p| h.port == p) && h.is_paired())?;
        Some(self.saved_row(known))
    }

    /// The row of the paired host the document last had selected, by the address a Switch
    /// saves or the key a TV saves: what the console enters on.
    pub fn selected_row(&self) -> Option<HostRow> {
        let state = self.store.snapshot();
        let by_addr = state.selected_host.as_ref().and_then(|(addr, port)| {
            state
                .known_hosts
                .iter()
                .find(|h| h.addr == *addr && h.port == *port && h.is_paired())
        });
        let by_key = || {
            let i = shared::find_known(&state.known_hosts, state.last_host_key.as_deref()?)?;
            Some(&state.known_hosts[i]).filter(|h| h.is_paired())
        };
        Some(self.saved_row(by_addr.or_else(by_key)?))
    }

    pub(super) fn saved_row(&self, h: &KnownHost) -> HostRow {
        let key = shared::known_host_key(h);
        let advert = self.adverts().find(|d| same_host(h, d));
        let invite_ended = h.invite.as_ref().map(|i| i.ended);
        // A join goes through the invite server, so an answer on this network says nothing.
        let online = invite_ended.is_none()
            && (advert.is_some() || self.reachable.get(&key).copied().unwrap_or(false));
        let unasked = invite_ended.is_none() && !online && !self.reachable.contains_key(&key);
        HostRow {
            // The store record's own id, which is what the shell's default host names.
            id: h.id.clone(),
            name: if h.name.is_empty() {
                h.addr.clone()
            } else {
                h.name.clone()
            },
            addr: h.addr.clone(),
            port: h.port,
            fp_hex: h.fp_hex.clone(),
            paired: h.is_paired(),
            saved: true,
            online,
            unasked,
            invite_ended,
            // The live advert first, then what was saved from an earlier one: reading only the
            // advert is how a host on a moved management port loses its library the moment
            // mDNS goes quiet.
            mgmt_port: advert
                .and_then(|d| d.mgmt_port)
                .or(h.mgmt_port)
                .unwrap_or(DEFAULT_MGMT_PORT),
            can_wake: !online && !unasked && invite_ended.is_none() && !h.mac.is_empty(),
            // OK on a sleeping host wakes it only while Auto-wake is on.
            auto_wake_off: !self.store.with(|s| s.settings.auto_wake),
            // This client has no per-host clipboard flag; see `ConsoleCmd::SetClipboard`.
            clipboard_sync: false,
            keep_addr: h.keep_addr,
            addrs: h.addr_rows(),
            last_used: h.last_used,
            os: advert
                .filter(|d| !d.os.is_empty())
                .map_or_else(|| h.os.clone(), |d| d.os.clone()),
            actions: self
                .rights
                .get(&key)
                .copied()
                .map(power_rows)
                .unwrap_or_default(),
            pin: None,
            bound_preset: None,
            // Title id → profile id, straight off the record: the bind screen only compares
            // these against the catalog it was handed, and a dangling one resolves to nothing
            // there exactly as it does at launch.
            game_presets: h.game_presets.clone(),
            profile: h.profile.clone(),
            running: String::new(),
            resume: None,
            // The host's last answer for this device. Only a paired host can be asked.
            screens: self
                .screens
                .get(&key)
                .filter(|_| h.is_paired())
                .and_then(|(_, t)| t.clone()),
            // No host runs on this console, so every row streams.
            local: false,
            key,
        }
    }

    /// Whether this host answered its last check. Unknown counts as down: a host that has never
    /// been probed must not cost the exit budget on a connection that cannot complete.
    pub fn is_online(&self, h: &KnownHost) -> bool {
        self.adverts().any(|d| same_host(h, d))
            || self
                .reachable
                .get(&shared::known_host_key(h))
                .copied()
                .unwrap_or(false)
    }
}

/// A catalog profile as the shell's chip.
fn chip(p: &pf_client_core::presets::StreamPreset) -> pf_console_ui::PresetChip {
    pf_console_ui::PresetChip {
        id: p.id.clone(),
        name: p.name.clone(),
        accent: p.accent.clone(),
        // Speed test uses this; a pinned profile is the layer its host streams at,
        // so the shell must not write the global default instead.
        bitrate_kbps: p.overrides.bitrate_kbps,
        host_screen: p.overrides.host_screen.clone(),
    }
}

/// The two power rows this client renders, from the rights the host reported.
///
/// Built locally rather than passed through from the host's own `/api/v1/actions`, because
/// `services::power` trims that reply to the two flags it acts on — this client has never
/// rendered a host-named action generically, and inventing labels it did not read would be
/// worse than naming the two it does understand.
pub(super) fn power_rows(rights: PowerRights) -> Vec<HostAction> {
    [
        (ExitAction::Sleep, pf_l10n::host::host_power_sleep(), false),
        (
            ExitAction::Shutdown,
            pf_l10n::host::host_power_shutdown(),
            true,
        ),
    ]
    .into_iter()
    .filter_map(|(action, label, danger)| {
        let id = action.action_id()?;
        rights.allows(action).then(|| HostAction {
            id: id.to_string(),
            label: label.to_string(),
            danger,
            available: true,
            unavailable_reason: String::new(),
        })
    })
    .collect()
}

/// The row for a host answering mDNS that this console has not saved.
fn discovered_row(d: &DiscoveredHost) -> HostRow {
    HostRow {
        key: shared::host_key("", &d.addr, d.port),
        // Nothing saved to point at, so the shell hides "Make default host".
        id: None,
        name: d.name.clone(),
        addr: d.addr.clone(),
        port: d.port,
        // The advert's: it is what Request access pins while the host decides.
        fp_hex: d.fp_hex.clone(),
        paired: false,
        saved: false,
        // It is answering mDNS right now, which is the whole of what "online" claims.
        online: true,
        unasked: false,
        invite_ended: None,
        mgmt_port: d.mgmt_port.unwrap_or(DEFAULT_MGMT_PORT),
        can_wake: false,
        auto_wake_off: false,
        clipboard_sync: false,
        keep_addr: false,
        addrs: Vec::new(),
        last_used: None,
        os: d.os.clone(),
        // Unpaired: there is nothing it would let this console do to it.
        actions: Vec::new(),
        pin: None,
        bound_preset: None,
        game_presets: Default::default(),
        profile: None,
        // Needs `/api/v1/status`, which this client does not ask — the same reason
        // `LibraryGame::running` is false here. Empty renders as no line.
        running: String::new(),
        resume: None,
        screens: None,
        local: false,
    }
}

/// The wire catalog in the shell's terms.
///
/// This client's `GameEntry` is thinner than the desktop's: it has no launcher role, which is
/// reported as unknown rather than guessed. `store` comes off the id, which is store-qualified
/// by contract (see [`shared::store_of`]).
pub(super) fn to_model(games: &[GameEntry]) -> Vec<LibraryGame> {
    games
        .iter()
        .map(|g| LibraryGame {
            id: g.id.clone(),
            title: g.title.clone(),
            store: shared::store_of(&g.id).to_string(),
            launcher: false,
            icon: g.icon.clone().unwrap_or_default(),
            platform: g.platform.clone(),
            stats: None,
            // Catalog detail the desktop's `GameEntry` carries and this client's does not, so
            // it is reported absent rather than guessed — the same rule as `launcher` above.
            developer: None,
            year: None,
            genres: Vec::new(),
            description: None,
            players: None,
            art: Default::default(),
            age_ratings: Vec::new(),
            // Host state, and this client never asks for it — see `ConsoleCmd::RefreshRunning`.
            running: false,
            endable: false,
            resumable: false,
            // Plugin installs ride on the desktop's catalog; this one lists installed titles.
            install: None,
            overrides: g.overrides.clone(),
        })
        .collect()
}
