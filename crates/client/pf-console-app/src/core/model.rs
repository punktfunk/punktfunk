//! Plain domain data. No I/O — persistence lives in `crate::services`.
use serde::{Deserialize, Serialize};

use pf_client_core::presets::StreamPreset;
use punktfunk_core::client::PqPin;
use punktfunk_core::quic::Codec;

/// Stream connection target.
#[derive(Clone)]
pub struct ConnectTarget {
    pub host: String,
    pub port: u16,
    /// The pinned host fingerprint, the host's name. Always present: the pin *is* the pair
    /// state, and every launch path bails on an unpaired host before building one of these.
    pub fingerprint: [u8; 32],
    /// The ML-DSA-87 pin the host is held to: its record's, or its advert's when it has no
    /// record. A dial that changes it updates this.
    pub pq: Option<PqPin>,
    /// Library entry id to launch, or `None` for desktop.
    pub launch: Option<String>,
    /// The host profile to play as; `None` lets the host choose.
    pub profile: Option<String>,
    /// The dial takes the profile over. A redial of a lost link clears it.
    pub take_over: bool,
    /// What the host set for the launched game: its size, rate, HDR and pad.
    pub overrides: Option<pf_client_core::library::GameOverrides>,
}

/// One saved host: the record every punktfunk client stores (`trust::KnownHost`, flattened
/// into the same object) plus what only a console keeps: its power behaviour. Reads of the
/// shared fields go through `Deref`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KnownHost {
    #[serde(flatten)]
    pub shared: pf_client_core::trust::KnownHost,
    /// Wake this host when it is picked and found asleep.
    pub wol_auto: bool,
    /// What to do to this host when the app exits, off by default. It sits under `wol_auto` in
    /// Host power settings: the two are the same switch pointing opposite ways.
    pub exit_action: ExitAction,
}

impl std::ops::Deref for KnownHost {
    type Target = pf_client_core::trust::KnownHost;
    fn deref(&self) -> &Self::Target {
        &self.shared
    }
}

impl std::ops::DerefMut for KnownHost {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.shared
    }
}

/// The shared record derives no `PartialEq`; the store's writer compares documents, and the
/// serialized form is the one comparison that cannot miss a field. Bytes, not a `Value` tree: the
/// record's only map is a `BTreeMap`, so its encoding is deterministic.
impl PartialEq for KnownHost {
    fn eq(&self, other: &Self) -> bool {
        serde_json::to_vec(self).ok() == serde_json::to_vec(other).ok()
    }
}

/// What to do to a host when the app exits: nothing, or one of the host's power actions
/// (`services::power`, host-side from `punktfunk-core` 0.33.0), which need the pairing's Host
/// power grant. Defaults to [`Self::None`]: a client that quietly powered a machine down would be
/// worse than one that never offered to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitAction {
    #[default]
    None,
    Sleep,
    Shutdown,
}

impl ExitAction {
    /// The host action id to invoke, or `None` when there is nothing to do.
    pub fn action_id(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Sleep => Some("power.sleep"),
            Self::Shutdown => Some("power.shutdown"),
        }
    }
}

/// Pin ID for the "Desktop" card — a `game_presets` key like any game id.
pub const DESKTOP_PIN_ID: &str = "__desktop__";

impl KnownHost {
    /// Paired means a pinned certificate: the fingerprint IS the pair state.
    pub fn is_paired(&self) -> bool {
        !self.fp_hex.is_empty()
    }

    /// The pinned certificate fingerprint, decoded from the stored hex.
    pub fn fingerprint(&self) -> Option<[u8; 32]> {
        pf_client_core::trust::parse_hex32(&self.fp_hex)
    }

    /// Pins `fp` as the host's certificate: the record is paired from here on.
    pub fn set_fingerprint(&mut self, fp: [u8; 32]) {
        self.fp_hex = pf_client_core::trust::hex(&fp);
        self.paired = true;
    }

    /// Whether this record is the host named `name`: the pinned P-256 fingerprint matches
    /// ([`pf_client_core::trust::same_pin`]).
    pub fn is_named(&self, name: &[u8; 32]) -> bool {
        let name = pf_client_core::trust::hex(name);
        pf_client_core::trust::same_pin(&self.fp_hex, &name) == Some(true)
    }

    /// This game's bound profile id, if it has one (the shared `game_presets`).
    pub fn game_profile(&self, id: &str) -> Option<&str> {
        self.shared.preset_for_game(id)
    }
}

/// Saves a host this console just paired with, by the shared store's rule
/// (`trust::KnownHosts::upsert_trusted`): the record holding its pin is refreshed and moves to
/// its address unless the player kept that, an unpinned placeholder there is retired into it,
/// and a record with another pin stays, as a dual-boot box's other system does. The record
/// takes `new`'s ML-DSA-87 pin, `None` included: a pairing starts it over, as
/// `trust::save_paired` does. `wol_auto` and the exit action stay with their record; a new one
/// takes the retired placeholder's.
///
/// Returns the record when the console held nothing of this host, so the caller can seed what a
/// first sighting gets ([`seed_new_host_profiles`]). `None` when the pin was saved already, or
/// a placeholder at the address (typed, or unpaired) was retired into the pairing.
pub fn upsert_paired(hosts: &mut Vec<KnownHost>, mut new: KnownHost) -> Option<&mut KnownHost> {
    use pf_client_core::trust::same_pin;
    let pin = new.fp_hex.clone();
    // A console's pairing carries the host's advertised name, never one the player typed: a
    // record the player named keeps that name.
    let named = |h: &&KnownHost| !h.name.is_empty() && h.name != h.addr;
    if let Some(h) = hosts
        .iter()
        .filter(named)
        .find(|h| same_pin(&h.fp_hex, &pin) == Some(true))
    {
        new.shared.name.clone_from(&h.name);
    }
    let pq = new.pq();
    let placeholder = hosts
        .iter()
        .find(|h| h.addr == new.addr && h.port == new.port && h.fp_hex.is_empty());
    let known = placeholder.is_some()
        || hosts
            .iter()
            .any(|h| same_pin(&h.fp_hex, &pin) == Some(true));
    let fresh = placeholder.map_or((new.wol_auto, new.exit_action), |h| {
        (h.wol_auto, h.exit_action)
    });
    with_shared(hosts, fresh, |shared| shared.upsert_trusted(new.shared));
    let paired = hosts
        .iter_mut()
        .filter(|h| same_pin(&h.fp_hex, &pin) == Some(true));
    paired.for_each(|h| h.set_pq(pq));
    if known {
        return None;
    }
    hosts
        .iter_mut()
        .find(|h| same_pin(&h.fp_hex, &pin) == Some(true))
}

/// Runs `f` on the shared records of `hosts`, the list every punktfunk client stores, and
/// wraps what `f` leaves. `wol_auto` and the exit action stay with their record, by id. A
/// record `f` made takes `fresh`, and one `f` folded into another is gone.
pub fn with_shared<R>(
    hosts: &mut Vec<KnownHost>,
    fresh: (bool, ExitAction),
    f: impl FnOnce(&mut pf_client_core::trust::KnownHosts) -> R,
) -> R {
    for h in hosts.iter_mut().filter(|h| h.id.is_none()) {
        h.id = Some(pf_client_core::presets::new_record_uuid());
    }
    let console: std::collections::HashMap<String, (bool, ExitAction)> = hosts
        .iter()
        .filter_map(|h| Some((h.id.clone()?, (h.wol_auto, h.exit_action))))
        .collect();
    let mut shared = pf_client_core::trust::KnownHosts {
        hosts: hosts.drain(..).map(|h| h.shared).collect(),
    };
    let out = f(&mut shared);
    hosts.extend(shared.hosts.into_iter().map(|shared| {
        let (wol_auto, exit_action) = shared
            .id
            .as_ref()
            .and_then(|id| console.get(id))
            .copied()
            .unwrap_or(fresh);
        KnownHost {
            shared,
            wol_auto,
            exit_action,
        }
    }));
    out
}

impl KnownHost {
    /// Takes in another record of this host: its addresses, and its bindings where this record
    /// has none.
    fn absorb(&mut self, twin: Self) {
        let Self {
            shared: t,
            wol_auto,
            exit_action,
        } = twin;
        for addr in std::iter::once(t.addr).chain(t.prev_addrs) {
            if addr != self.addr && !self.prev_addrs.contains(&addr) {
                self.prev_addrs.push(addr);
            }
        }
        self.prev_addrs
            .truncate(pf_client_core::trust::PREV_ADDRS_MAX);
        for given in &t.added_addrs {
            self.add_addr(&given.addr, given.port);
        }
        if self.mac.is_empty() {
            self.mac = t.mac;
        }
        if self.os.is_empty() {
            self.os = t.os;
        }
        self.mgmt_port = self.mgmt_port.or(t.mgmt_port);
        self.preset_id = self.preset_id.take().or(t.preset_id);
        self.profile = self.profile.take().or(t.profile);
        for id in t.pinned_presets {
            if !self.pinned_presets.contains(&id) {
                self.pinned_presets.push(id);
            }
        }
        for (game, preset) in t.game_presets {
            self.game_presets.entry(game).or_insert(preset);
        }
        self.wol_auto |= wol_auto;
        if self.exit_action == ExitAction::None {
            self.exit_action = exit_action;
        }
    }
}

fn unique_profile_name(catalog: &[StreamPreset], wanted: &str) -> String {
    let taken = |name: &str| catalog.iter().any(|p| p.name == name);
    if !taken(wanted) {
        return wanted.to_string();
    }
    (2..)
        .map(|n| format!("{wanted} {n}"))
        .find(|name| !taken(name))
        .expect("an unbounded counter finds a free name")
}

const DESKTOP_PROFILE_NAME: &str = "Desktop";

/// Seeds a new host with a Desktop profile pinning absolute pointer mode (while the global
/// default stays capture). Unlike a resolver rule, this pin is visible in Settings and mutable,
/// so users see what's overriding the default and can adjust it.
///
/// Takes the record [`upsert_paired`] reports as new, so existing installs keep their state.
/// Idempotent: a host with an existing Desktop binding is left alone.
pub fn seed_new_host_profiles(host: &mut KnownHost, profiles: &mut Vec<StreamPreset>) {
    if host.game_profile(DESKTOP_PIN_ID).is_some() {
        return;
    }
    let mut profile = StreamPreset::new(unique_profile_name(profiles, DESKTOP_PROFILE_NAME));
    profile.overrides.mouse_mode = Some(
        pf_client_core::trust::MouseMode::Desktop
            .as_name()
            .to_string(),
    );
    let id = profile.id.clone();
    profiles.push(profile);
    host.bind_game_preset(DESKTOP_PIN_ID, Some(&id));
}

/// Codec preference selectable in Settings — a *preference*, not a demand. The host
/// resolves the session codec from the client's advertised set via its own precedence
/// ladder (HEVC > AV1 > H.264), honouring the preference only when its encoder can
/// actually produce it — so "H264" on a host that can't encode H.264 still gets HEVC
/// rather than no session. Which picks a device offers is [`crate::core::caps::VideoCaps::codec_prefs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodecPref {
    /// No preference — the host's precedence ladder decides (HEVC in practice).
    #[default]
    Auto,
    /// The intra-only wavelet codec, decoded on the GPU. Wired LAN only; never picked by
    /// the host on its own, so choosing it here is what asks for it.
    #[serde(rename = "pyrowave")]
    PyroWave,
    H264,
    Hevc,
    /// Only ever the explicit pick: the ladder ranks HEVC first.
    Av1,
}

/// The pick that names exactly this codec.
impl From<Codec> for CodecPref {
    fn from(codec: Codec) -> CodecPref {
        match codec {
            Codec::H264 => CodecPref::H264,
            Codec::H265 => CodecPref::Hevc,
            Codec::Av1 => CodecPref::Av1,
            Codec::PyroWave => CodecPref::PyroWave,
        }
    }
}

impl CodecPref {
    /// The codec this pick names. `None` for automatic.
    pub fn codec(self) -> Option<Codec> {
        match self {
            CodecPref::Auto => None,
            CodecPref::PyroWave => Some(Codec::PyroWave),
            CodecPref::H264 => Some(Codec::H264),
            CodecPref::Hevc => Some(Codec::H265),
            CodecPref::Av1 => Some(Codec::Av1),
        }
    }

    /// Can stream 10-bit, so HDR too. Automatic defers to the negotiated codec.
    pub fn allows_ten_bit(self) -> bool {
        self != Self::H264
    }
}

/// Which controller the host should present to the game, selectable in Settings.
///
/// This is the *virtual* pad the host builds, not what the user is holding — the host
/// translates. It matters beyond glyphs: a game only emits adaptive-trigger effects when it
/// sees a `DualSense`, so [`GamepadType::DualSense`] is what gives a pad's triggers anything to
/// replay. The host resolves the choice against what its platform can actually build (the
/// `PlayStation` and Switch backends need Linux UHID) and falls back on its own if not, so an
/// unbuildable pick degrades to a working session rather than none.
///
/// A deliberate subset of `punktfunk_core::config::GamepadPref`: the Steam Controller/Deck
/// backends exist for clients running *on* that hardware, which a console is not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GamepadType {
    /// Mirror the pad in hand, resolved per session, so the stored preference stays "match my
    /// pad" rather than freezing to whatever was plugged in once.
    #[default]
    Auto,
    /// The host's Xbox pad. The alias keeps a settings file written when this client also
    /// offered a separate Xbox 360 pick loadable: the two differed only in the virtual pad's
    /// name.
    #[serde(alias = "xbox360")]
    XboxOne,
    DualShock4,
    /// Adaptive triggers, lightbar, touchpad, motion.
    DualSense,
    /// `DualSense` plus the two back buttons and two Fn buttons.
    DualSenseEdge,
    SwitchPro,
    /// Two Joy-Cons as one pad: SL and SR on the paddles, a gyro in each half.
    JoyConPair,
}

impl GamepadType {
    /// The wire preference sent in the handshake, which becomes the session-default pad kind —
    /// and the name the shared settings document stores, and what the console shell picks its
    /// button-glyph legend by.
    pub fn to_core(self) -> punktfunk_core::config::GamepadPref {
        use punktfunk_core::config::GamepadPref as P;
        match self {
            Self::Auto => P::Auto,
            Self::XboxOne => P::XboxOne,
            Self::DualShock4 => P::DualShock4,
            Self::DualSense => P::DualSense,
            Self::DualSenseEdge => P::DualSenseEdge,
            Self::SwitchPro => P::SwitchPro,
            Self::JoyConPair => P::JoyConPair,
        }
    }

    /// The inverse of [`Self::to_core`]. `None` for a kind no console has a row for (a Steam
    /// Deck's pad, say), so the caller keeps its default rather than showing a control it
    /// cannot honour.
    pub fn from_core(pref: punktfunk_core::config::GamepadPref) -> Option<Self> {
        use punktfunk_core::config::GamepadPref as P;
        Some(match pref {
            P::Auto => Self::Auto,
            P::XboxOne => Self::XboxOne,
            P::DualShock4 => Self::DualShock4,
            P::DualSense => Self::DualSense,
            P::DualSenseEdge => Self::DualSenseEdge,
            P::SwitchPro => Self::SwitchPro,
            P::JoyConPair => Self::JoyConPair,
            P::Xbox360
            | P::SteamController
            | P::SteamDeck
            | P::SteamController2
            | P::SteamController2Puck
            | P::XboxElite
            | P::EightBitDoUltimate2
            | P::EightBitDoPro2
            | P::EightBitDoPro3
            | P::HoripadSteam
            | P::Switch2Pro
            | P::Switch2GameCube
            | P::RazerKishiV2
            | P::RazerKishiV3
            | P::RazerKishiV3Pro
            | P::RazerKishiUltra => return None,
        })
    }

    /// Whether a host pad of this kind can emit `DualSense` HID feedback (adaptive triggers,
    /// lightbar). The Edge is a `DualSense` plus extra buttons, so it carries the same effects.
    pub fn is_dualsense(self) -> bool {
        matches!(self, Self::DualSense | Self::DualSenseEdge)
    }

    /// The dial's Controller type step: the shared order (`overlay_actions::next_pad_type`),
    /// skipping the kinds a console offers no row for.
    pub fn next_on_dial(self) -> Self {
        let mut pref = self.to_core();
        loop {
            pref = pf_client_core::overlay_actions::next_pad_type(pref);
            if let Some(next) = Self::from_core(pref) {
                return next;
            }
        }
    }
}

/// Everything a console persists, as one document — `settings.json`, written by
/// `services::store::StateWriter`.
///
/// One file rather than one per concern: separate files can disagree after a mid-write power
/// cut, which on a console is the normal way to turn it off. Only the credentials (the
/// `client-*.pem` pairs) stay outside, so a settings document that fails to parse can fall
/// back to defaults without silently discarding the identity every host has pinned.
///
/// Each client keeps a field of its own here, and every client reads them all: a field holding
/// nothing is not written, so a document stays the bytes its own client wrote.
///
/// `PartialEq` is load-bearing: `services::store::StateWriter` skips writing an unchanged
/// snapshot.
///
/// `Default` is spelled out rather than derived: a fresh install starts from the client's
/// installed document ([`crate::core::settings::default_document`]), not the bare shared one,
/// and `#[serde(default)]` fills a missing field from it too — one source of defaults for both.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Persisted {
    pub settings: pf_client_core::trust::Settings,
    pub known_hosts: Vec<KnownHost>,
    /// The Switch's last active host, so relaunching lands back on its library. `(host, port)`,
    /// not an index: `known_hosts` order isn't stable across a forget/re-add.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_host: Option<(String, u16)>,
    /// webOS's row key (`shared::host_key`) of the host the last stream was launched on: the
    /// menu opens on its shelf and its exit action runs on quit. A key, not `addr:port`: both
    /// OS installs of a dual-boot box share an address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_host_key: Option<String>,
    /// The app version that last wrote this document. `None` means it was written before
    /// versioning existed — the only signal a future migration gets about which shape it is
    /// reading. `store::load` stamps it on first sight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The settings-profile catalog: named bundles of sparse overrides, the model punktfunk's
    /// other clients keep in `client-profiles.json`. Here it rides the one document a console
    /// writes, for the reason everything else does — one file, one writer, no merge.
    ///
    /// A game's settings ARE a profile (the shared `game_presets`), which is what lets the
    /// shared shell list them and bind one to a title. A console with no desktop app beside it
    /// can still fill this: opening a game's settings and changing a row creates the profile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<StreamPreset>,
    /// Whether `store::shared::migrate_mouse_mode` has run on this document. It runs once, so a
    /// Capture or a seed-shaped profile the player picks afterwards stays.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mouse_mode_migrated: bool,
}

impl Persisted {
    /// The record of the host named `name`, its P-256 fingerprint.
    pub fn named(&self, name: &[u8; 32]) -> Option<&KnownHost> {
        self.known_hosts.iter().find(|h| h.is_named(name))
    }

    /// What the record of the host named `name` holds of its ML-DSA-87 pin.
    pub fn pq_of(&self, name: &[u8; 32]) -> Option<PqPin> {
        self.named(name).and_then(|h| h.pq())
    }

    /// Folds host records that pin one certificate into the first of them, so the host is one
    /// card with one key. Switch builds that keyed records by address saved one per address.
    /// The others' addresses join its `prev_addrs`, their bindings fill only what it lacks, and
    /// a default host or selection naming one of them moves to it.
    /// Returns whether any record folded.
    pub fn fold_twin_hosts(&mut self) -> bool {
        let hosts = &mut self.known_hosts;
        let before = hosts.len();
        let mut i = 0;
        while i < hosts.len() {
            let mut j = i + 1;
            while j < hosts.len() {
                let same = pf_client_core::trust::same_pin(&hosts[i].fp_hex, &hosts[j].fp_hex);
                if same != Some(true) {
                    j += 1;
                    continue;
                }
                let twin = hosts.remove(j);
                if twin.id.is_some() && self.settings.default_host == twin.id {
                    self.settings.default_host.clone_from(&hosts[i].id);
                }
                if self.selected_host == Some((twin.addr.clone(), twin.port)) {
                    self.selected_host = Some((hosts[i].addr.clone(), hosts[i].port));
                }
                hosts[i].absorb(twin);
            }
            i += 1;
        }
        hosts.len() != before
    }

    /// Moves a client that opened on the last selected host's library to the shared start rule,
    /// once. The paired record `selected_host` or `last_host_key` names becomes the default host
    /// with Start in on Library where there is no default host, and Start in goes to Library
    /// where that record is the default host already and Start in was never set. A default host
    /// the player picked stays. Both fields are cleared. Returns whether the document changed.
    pub fn adopt_last_host_as_default(&mut self) -> bool {
        let selected = self.selected_host.take();
        let key = self.last_host_key.take();
        if selected.is_none() && key.is_none() {
            return false;
        }
        let at = |h: &&KnownHost| {
            selected
                .as_ref()
                .is_some_and(|(a, p)| h.addr == *a && h.port == *p)
        };
        let keyed = |h: &&KnownHost| {
            key.as_deref()
                .is_some_and(|k| pf_client_core::trust::same_pin(&h.fp_hex, k) == Some(true))
        };
        let paired = || self.known_hosts.iter().filter(|h| h.is_paired());
        let last = paired().find(at).or_else(|| paired().find(keyed));
        let Some(id) = last.and_then(|h| h.id.clone()) else {
            return true;
        };
        let library = pf_client_core::start::StartIn::Library.as_str();
        let settings = &mut self.settings;
        if settings.default_host.is_none() {
            settings.default_host = Some(id);
            settings.start_in = library.into();
        } else if settings.default_host.as_deref() == Some(id.as_str())
            && settings.start_in.is_empty()
        {
            settings.start_in = library.into();
        }
        true
    }

    /// Holds `pin` as the ML-DSA-87 pin of the host named `name`, on every record that names it.
    /// Returns whether a record changed.
    pub fn keep_pq_pin(&mut self, name: &[u8; 32], pin: Option<PqPin>) -> bool {
        let mut changed = false;
        for host in self.known_hosts.iter_mut().filter(|h| h.is_named(name)) {
            changed |= host.pq() != pin;
            host.set_pq(pin);
        }
        changed
    }
}

impl Default for Persisted {
    fn default() -> Self {
        Self {
            settings: crate::core::settings::default_document(),
            known_hosts: Vec::new(),
            selected_host: None,
            last_host_key: None,
            version: None,
            profiles: Vec::new(),
            mouse_mode_migrated: false,
        }
    }
}

/// Cover-art paths for a title (host-relative, fetched via mTLS). Covers prefer
/// `portrait` then `header` then `hero`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Artwork {
    pub portrait: Option<String>,
    pub hero: Option<String>,
    pub header: Option<String>,
}

/// One title in the host's unified library. `id` is store-qualified (`steam:<appid>`,
/// `custom:<id>`) and doubles as the launch handle `session::connect`'s `launch`
/// parameter takes — the host resolves the actual launch spec itself from `id`.
#[derive(Clone, Debug, Deserialize)]
pub struct GameEntry {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub art: Artwork,
    /// Packaged brand mark token, such as `steam`, for art-less launcher cards.
    #[serde(default)]
    pub icon: Option<String>,
    /// The host's display string for the game's platform, such as `PC` or `PS2`.
    #[serde(default)]
    pub platform: Option<String>,
    /// What the host set for this game, applied at the connect that launches it.
    #[serde(default)]
    pub overrides: Option<pf_client_core::library::GameOverrides>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dial steps the shared order over the kinds a console offers; a Settings-only kind
    /// steps back.
    #[test]
    fn the_dial_steps_the_types_this_client_offers() {
        let mut seen = vec![GamepadType::Auto];
        let mut kind = GamepadType::Auto.next_on_dial();
        while kind != GamepadType::Auto {
            seen.push(kind);
            kind = kind.next_on_dial();
        }
        assert_eq!(
            seen,
            [
                GamepadType::Auto,
                GamepadType::XboxOne,
                GamepadType::DualSense,
                GamepadType::DualShock4
            ]
        );
        assert_eq!(GamepadType::SwitchPro.next_on_dial(), GamepadType::Auto);
    }

    /// The saved record is the shared one plus a console's fields, in one flat object: what the
    /// shell reads is what is stored, and the pin round-trips through its hex.
    #[test]
    fn host_record_is_the_shared_record_flattened() {
        let mut h = KnownHost {
            shared: pf_client_core::trust::KnownHost {
                name: "desk".into(),
                addr: "10.0.0.2".into(),
                port: 47_989,
                ..Default::default()
            },
            wol_auto: true,
            ..Default::default()
        };
        h.set_fingerprint([0x5a; 32]);
        h.bind_game_preset("doom", Some("p1"));
        let json = serde_json::to_value(&h).unwrap();
        assert_eq!(json["addr"], "10.0.0.2");
        assert_eq!(json["fp_hex"], "5a".repeat(32));
        assert_eq!(json["wol_auto"], true);
        assert_eq!(json["game_presets"]["doom"], "p1");
        assert!(json.get("shared").is_none(), "flattened, not nested");
        let back: KnownHost = serde_json::from_value(json).unwrap();
        assert_eq!(back, h);
        assert!(back.is_paired());
        assert_eq!(back.fingerprint(), Some([0x5a; 32]));

        // Pairing it again keeps the id, the bindings and the console's own fields.
        let mut hosts = vec![h.clone()];
        let mut again = KnownHost::default();
        (again.addr, again.port) = ("10.0.0.2".into(), 47_989);
        again.set_fingerprint([0x5a; 32]);
        assert!(upsert_paired(&mut hosts, again).is_none(), "not new");
        assert_eq!(hosts.len(), 1);
        assert!(hosts[0].is_paired() && hosts[0].wol_auto);
        assert_eq!(hosts[0].id, h.id);
        assert_eq!(hosts[0].game_profile("doom"), Some("p1"));
    }

    /// Pairing a host again keeps the name the player gave its record; a record still named
    /// after its address takes the host's own name.
    #[test]
    fn a_re_pair_keeps_the_name_the_player_gave() {
        let mut hosts = vec![paired_at("10.0.0.2", 1), paired_at("10.0.0.3", 2)];
        hosts[0].shared.name = "Desk".into();
        hosts[1].shared.name = "10.0.0.3".into();
        for (fp, addr) in [(1, "10.0.0.2"), (2, "10.0.0.3")] {
            let mut again = paired_at(addr, fp);
            again.shared.name = "DESKTOP-7Q2".into();
            upsert_paired(&mut hosts, again);
        }
        assert_eq!(hosts[0].name, "Desk");
        assert_eq!(hosts[1].name, "DESKTOP-7Q2");
    }

    fn paired_at(addr: &str, fp: u8) -> KnownHost {
        let mut h = KnownHost::default();
        (h.addr, h.port) = (addr.into(), 47_989);
        h.set_fingerprint([fp; 32]);
        h
    }

    /// A host that moved address keeps one record; the other system of a dual-boot box at one
    /// address gets its own; a typed placeholder at the address is retired into the pairing,
    /// which keeps its switches and seeds nothing.
    #[test]
    fn a_pairing_is_keyed_by_the_host_pin() {
        let mut hosts = vec![paired_at("10.0.0.2", 1)];
        hosts[0].exit_action = ExitAction::Sleep;
        assert!(upsert_paired(&mut hosts, paired_at("10.0.0.7", 1)).is_none());
        assert_eq!(hosts.len(), 1, "moved, not duplicated");
        assert_eq!(
            (hosts[0].addr.as_str(), hosts[0].exit_action),
            ("10.0.0.7", ExitAction::Sleep)
        );

        assert!(
            upsert_paired(&mut hosts, paired_at("10.0.0.7", 2)).is_some(),
            "a new pin"
        );
        assert_eq!(hosts.len(), 2, "the sibling keeps its record");

        let mut typed = KnownHost::default();
        (typed.addr, typed.port, typed.wol_auto) = ("10.0.0.9".into(), 47_989, true);
        typed.name = "Attic".into();
        hosts.push(typed);
        assert!(
            upsert_paired(&mut hosts, paired_at("10.0.0.9", 3)).is_none(),
            "a placeholder is no new host"
        );
        assert_eq!(hosts.len(), 3, "the placeholder is retired");
        assert!(hosts
            .iter()
            .any(|h| h.name == "Attic" && h.is_paired() && h.wol_auto));
    }

    /// A paired host typed at its VPN address, where its certificate answers: the address
    /// goes onto its record, which stays where it is and keeps its exit action. A sweep that
    /// finds it only there moves it.
    #[test]
    fn a_typed_address_of_a_saved_host_joins_its_record() {
        use pf_client_core::trust::{Answered, HostEdit, TypedAdd};
        let mut hosts = vec![paired_at("10.0.0.2", 1)];
        hosts[0].exit_action = ExitAction::Sleep;
        let (pin, port) = (hosts[0].fp_hex.clone(), hosts[0].port);
        let fresh = (false, ExitAction::None);
        let edit = HostEdit::typed(String::new(), "100.64.0.7".into(), port);
        let added = with_shared(&mut hosts, fresh, |known| {
            known.add_answering(&edit, Some(&pin))
        });
        assert!(matches!(added, Ok(TypedAdd::Joined { .. })));
        assert_eq!(hosts.len(), 1, "no second card");
        assert_eq!(
            (hosts[0].addr.as_str(), hosts[0].exit_action),
            ("10.0.0.2", ExitAction::Sleep)
        );
        assert!(hosts[0].is_added("100.64.0.7", port));

        let asked = vec![hosts[0].shared.clone()];
        let found = [Answered {
            at: Some(("100.64.0.7".into(), port)),
            who: None,
        }];
        let (up, changed) = with_shared(&mut hosts, fresh, |known| known.settle(&asked, &found));
        assert_eq!((up, changed), (vec![true], true));
        assert_eq!(
            (hosts[0].addr.as_str(), hosts[0].exit_action),
            ("100.64.0.7", ExitAction::Sleep)
        );
    }

    /// A sweep moves a saved host to where its certificate answered, unless the player kept its
    /// address. A pairing elsewhere leaves a kept address too.
    #[test]
    fn a_kept_address_stays_when_the_host_answers_elsewhere() {
        use pf_client_core::trust::Answered;
        let mut hosts = vec![paired_at("10.0.0.2", 1)];
        hosts[0].keep_addr = true;
        let asked = vec![hosts[0].shared.clone()];
        let found = [Answered {
            at: Some(("10.0.0.7".into(), 47_989)),
            who: None,
        }];
        let fresh = (false, ExitAction::None);
        let (up, changed) = with_shared(&mut hosts, fresh, |known| known.settle(&asked, &found));
        assert_eq!((up, changed), (vec![true], false));
        assert_eq!(hosts[0].addr, "10.0.0.2", "a kept address stays");
        upsert_paired(&mut hosts, paired_at("10.0.0.7", 1));
        assert_eq!((hosts.len(), hosts[0].addr.as_str()), (1, "10.0.0.2"));
    }

    /// The host a console last opened on becomes its default host with Start in on Library,
    /// once; a default host the player picked stays.
    #[test]
    fn the_last_selected_host_becomes_the_default_once() {
        let mut desk = paired_at("192.168.1.2", 0x5a);
        desk.id = Some("desk".into());
        let mut den = paired_at("192.168.1.3", 0x11);
        den.id = Some("den".into());
        let mut state = Persisted {
            selected_host: Some(("192.168.1.3".into(), 47_989)),
            known_hosts: vec![desk, den],
            ..Persisted::default()
        };
        let mut picked = state.clone();
        assert!(state.adopt_last_host_as_default());
        assert_eq!(state.settings.default_host.as_deref(), Some("den"));
        assert_eq!(state.settings.start_in, "library");
        assert_eq!(state.selected_host, None);
        assert!(!state.adopt_last_host_as_default(), "once");

        picked.settings.default_host = Some("desk".into());
        assert!(picked.adopt_last_host_as_default());
        assert_eq!(picked.settings.default_host.as_deref(), Some("desk"));
        assert_eq!(picked.settings.start_in, "", "the player's own pick stays");

        let mut tv = Persisted {
            last_host_key: Some(state.known_hosts[0].fp_hex.clone()),
            known_hosts: state.known_hosts.clone(),
            ..Persisted::default()
        };
        assert!(tv.adopt_last_host_as_default());
        assert_eq!(tv.settings.default_host.as_deref(), Some("desk"));
    }

    /// The LAN and Tailscale records an older build saved fold into the first: one card, both
    /// addresses, the second record's bindings where the first had none, and the default host
    /// and selection that named the second now name the first.
    #[test]
    fn twin_records_fold_into_the_first() {
        let mut ht = paired_at("192.168.1.2", 0x5a);
        ht.bind_game_preset("doom", Some("p1"));
        let mut tl = paired_at("100.64.0.2", 0x5a);
        tl.fp_hex.make_ascii_uppercase();
        tl.bind_game_preset("doom", Some("p2"));
        tl.bind_game_preset("quake", Some("p3"));
        tl.mac = vec!["aa:bb:cc:dd:ee:ff".into()];
        tl.wol_auto = true;
        tl.id = Some("tl".into());
        ht.id = Some("ht".into());
        let other = paired_at("192.168.1.3", 0x11);
        let mut state = Persisted {
            selected_host: Some(("100.64.0.2".into(), 47_989)),
            known_hosts: vec![ht.clone(), other, tl.clone()],
            ..Persisted::default()
        };
        state.settings.default_host.clone_from(&tl.id);

        assert!(state.fold_twin_hosts());
        let hosts = &state.known_hosts;
        assert_eq!(hosts.len(), 2);
        assert_eq!(state.settings.default_host, ht.id);
        assert_eq!(state.selected_host, Some(("192.168.1.2".into(), 47_989)));
        let h = &hosts[0];
        assert_eq!(h.addr, "192.168.1.2");
        assert_eq!(h.prev_addrs, ["100.64.0.2"]);
        assert_eq!(
            (h.game_profile("doom"), h.game_profile("quake")),
            (Some("p1"), Some("p3"))
        );
        assert_eq!(h.mac, ["aa:bb:cc:dd:ee:ff"]);
        assert!(h.wol_auto);
        assert_eq!(
            hosts[1].addr, "192.168.1.3",
            "another certificate stays its own host"
        );
        assert!(!state.fold_twin_hosts(), "nothing left to fold");
    }

    /// A pairing writes the ML-DSA-87 pin it answered and clears an old one when it answered
    /// none. Unpairing drops both pins.
    #[test]
    fn a_pairing_starts_the_ml_dsa_pin_over() {
        let at = |pq: Option<PqPin>| {
            let mut h = paired_at("10.0.0.2", 0x5a);
            h.set_pq(pq);
            h
        };
        let mut state = Persisted {
            known_hosts: vec![at(Some(PqPin::Confirmed([1; 32])))],
            ..Persisted::default()
        };
        let second = Some(PqPin::Pending([2; 32]));
        upsert_paired(&mut state.known_hosts, at(second));
        assert_eq!(
            state.known_hosts[0].pq(),
            second,
            "the pairing writes its own"
        );
        upsert_paired(&mut state.known_hosts, at(None));
        assert_eq!(
            state.known_hosts[0].pq(),
            None,
            "one without a pin clears it"
        );
        state.keep_pq_pin(&[0x5a; 32], second);

        let host = &mut state.known_hosts[0];
        host.unpair();
        assert!(!host.is_paired());
        assert_eq!((host.pq(), host.pq_confirmed), (None, false));
    }

    /// A pin lands on every record its name matches, in either hex case, and nowhere else.
    #[test]
    fn a_kept_pin_lands_on_the_named_records() {
        let mut state = Persisted {
            known_hosts: vec![
                paired_at("10.0.0.2", 0x11),
                paired_at("10.0.0.3", 0xab),
                paired_at("10.0.0.4", 0xab),
            ],
            ..Persisted::default()
        };
        state.known_hosts[1].fp_hex.make_ascii_uppercase();
        let pin = Some(PqPin::Pending([9; 32]));
        assert!(state.keep_pq_pin(&[0xab; 32], pin));
        let held = |state: &Persisted| state.known_hosts.iter().map(|h| h.pq()).collect::<Vec<_>>();
        assert_eq!(held(&state), [None, pin, pin]);
        assert_eq!(state.pq_of(&[0xab; 32]), pin);
        assert!(state.named(&[0x22; 32]).is_none());
        assert!(!state.keep_pq_pin(&[0xab; 32], pin), "unchanged");
        assert!(state.keep_pq_pin(&[0xab; 32], None));
        assert_eq!(held(&state), [None, None, None]);
        assert!(!state.keep_pq_pin(&[0x22; 32], pin), "no record names it");
    }
}
