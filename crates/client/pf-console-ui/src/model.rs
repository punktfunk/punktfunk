//! Shared console snapshot and command bus, sibling of [`crate::library::LibraryShared`].
//! Service threads (discovery, probing, pairing, waking, persistence) write snapshots;
//! the shell reads them per frame by generation stamp. Anything that touches the
//! network or disk rides a [`ConsoleCmd`] — the overlay never blocks. A result that answers
//! a command carries that command's [`RequestKey`].

use crate::library::LibraryGame;
use punktfunk_core::quic::v2::msg::ProfileUnlock;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// The request a shared result answers: the host it went to and an epoch no other request
/// shares. A producer copies `req` from the command onto each result; the console drops a
/// result whose key is not the one it waits on. Epoch 0 is no request: work a producer
/// started on its own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestKey {
    /// The host's fingerprint, or `addr:port` for a pairing.
    pub host: String,
    pub epoch: u64,
}

impl RequestKey {
    pub(crate) fn new(host: &str) -> RequestKey {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        RequestKey {
            host: host.to_string(),
            epoch: NEXT.fetch_add(1, Ordering::Relaxed),
        }
    }
}

/// Resolved catalog entry. The service thread opens the presets file; the shell never
/// does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresetChip {
    pub id: String,
    pub name: String,
    /// `#RRGGBB`.
    pub accent: Option<String>,
    /// Bitrate this preset pins, if it pins one; `None` inherits the global. Only the
    /// speed test reads it, to name the layer the tested host actually resolves bitrate
    /// from. A producer that predates the field leaves it `None`, which reads as
    /// "inherits" — the safe half, since that is where the console writes.
    #[serde(default)]
    pub bitrate_kbps: Option<u32>,
    /// The host screen this preset pins (`SettingsOverlay::host_screen`); `None` leaves it to
    /// the host card. The card's Screen section and line show it ([`HostRow::screen_preset`]).
    #[serde(default)]
    pub host_screen: Option<String>,
}

/// Home carousel row, fully resolved by the service thread. The shell renders it
/// verbatim.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HostRow {
    /// Fingerprint when pinned, else `addr:port` — cursor identity across snapshot churn.
    pub key: String,
    /// The store record's stable id (`KnownHost::id`), which names the host in use.
    /// `None` on a merely discovered row; `serde(default)` for a producer that omits it.
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub addr: String,
    pub port: u16,
    /// Lowercase hex fingerprint; empty = not pinned.
    pub fp_hex: String,
    pub paired: bool,
    /// In the known-hosts store, not merely discovered.
    pub saved: bool,
    /// mDNS advert or last probe succeeded.
    pub online: bool,
    /// Nobody knows yet whether the host answers: it has not been asked since the app started. Such
    /// a row is not `online` and has no `can_wake`, and nothing says that its host is away. A producer
    /// that leaves it out has asked every host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unasked: bool,
    /// Joined through an invite, and whether that invite ended. Such a host has no online state
    /// and answers no request. `None`, which a producer may leave out: no invite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite_ended: Option<bool>,
    /// Management API port (mDNS TXT or store).
    pub mgmt_port: u16,
    /// Offline with a stored MAC: the menu's Wake is offered.
    pub can_wake: bool,
    /// Auto-wake is off (`Settings::auto_wake`): OK on a sleeping host dials and sends no
    /// packet, and its card promises no wake. The menu's Wake stays. A producer that omits
    /// the field wakes on OK.
    #[serde(default)]
    pub auto_wake_off: bool,
    /// Per-host clipboard share while streaming (`KnownHost::clipboard_sync`).
    #[serde(default)]
    pub clipboard_sync: bool,
    /// Dial and probe the saved address alone (`KnownHost::keep_addr`).
    #[serde(default)]
    pub keep_addr: bool,
    /// Every address of a saved host (`KnownHost::addr_rows`), the one in use first. The edit
    /// form lists them. For a host whose producer omits the field, the form keeps its Address
    /// and Port fields.
    #[serde(default)]
    pub addrs: Vec<pf_client_core::trust::AddrRow>,
    /// Last successful connect, UNIX seconds.
    pub last_used: Option<u64>,
    /// OS-identity chain: live advert preferred, else stored. Empty = unknown.
    pub os: String,
    /// Host-reported extras (`design/host-actions.md`): sleep, restart, shut down.
    /// Empty when the host is unreachable or the route does not exist.
    #[serde(default)]
    pub actions: Vec<HostAction>,
    /// Pinned-preset shortcut after the host's primary tile, sharing its live state.
    /// `None` = this row is the primary tile.
    pub pin: Option<PresetChip>,
    /// Default preset (`KnownHost::preset_id`). Always `None` on a pinned row — that
    /// preset is `pin`.
    pub bound_preset: Option<PresetChip>,
    /// What this host has up right now (`GET /api/v1/status`), as a title to show.
    /// Empty = nothing running, unpaired, unreachable, or a host too old to ask —
    /// every one of which the tile renders the same way: no line.
    ///
    /// Host state, never store state: `serde(default)` so a producer predating the
    /// field still parses, and it is never persisted, which is what stops a carousel
    /// coming back claiming a game is up because it was up last night.
    #[serde(default)]
    pub running: String,
    /// The game up here that this device launched: the card menu's Resume. Host state, as
    /// [`Self::running`]. `None` while another device's game runs.
    #[serde(default)]
    pub resume: Option<pf_client_core::library::ResumeGame>,
    /// Library title id → preset id (`KnownHost::game_presets`), for the bind screen's
    /// checkmark. Ids, not chips: the shell only compares them, and a title's binding
    /// outranks `bound_preset` at launch, which the host resolves.
    #[serde(default)]
    pub game_presets: BTreeMap<String, String>,
    /// The pick saved for this host (`KnownHost::profile`). The console shows and sends it
    /// only while `remember` is set ([`Self::remembered`]); otherwise a connect asks.
    #[serde(default)]
    pub profile: Option<pf_client_core::profiles::ProfilePick>,
    /// The screens this host offers this device and its pick (`GET /api/v1/display/targets`).
    /// `None` until the host answers, and from a host without the route: then there is no
    /// Screen section.
    #[serde(default)]
    pub screens: Option<pf_client_core::display_targets::Targets>,
    /// This device's own host ([`pf_client_core::trust::local`]): its titles start on this
    /// screen with no stream, and no stream verb is offered. A producer that never sets it
    /// streams every host, as before.
    #[serde(default)]
    pub local: bool,
}

#[cfg(test)]
impl HostRow {
    /// A paired, saved, online host at `10.0.0.9:9777` pinned as `key`. Tests override what
    /// they are about.
    pub(crate) fn fixture(key: &str, name: &str) -> HostRow {
        HostRow {
            key: key.into(),
            fp_hex: key.into(),
            name: name.into(),
            addr: "10.0.0.9".into(),
            port: 9777,
            mgmt_port: 47990,
            paired: true,
            saved: true,
            online: true,
            ..Default::default()
        }
    }
}

impl HostRow {
    /// The host answers this device's requests: its games, profiles and screens
    /// ([`pf_client_core::trust::KnownHost::answers`]).
    pub fn answers(&self) -> bool {
        self.paired && self.invite_ended.is_none()
    }

    /// The host was asked and did not answer. This device's own is always here.
    pub(crate) fn away(&self) -> bool {
        !self.online && !self.unasked && !self.local
    }

    /// OK on this card wakes its host before it connects: the host sleeps, has a MAC, and
    /// Auto-wake is on.
    pub fn wakes_on_ok(&self) -> bool {
        self.away() && self.can_wake && !self.auto_wake_off
    }

    /// The host half of [`Self::key`]: commands, bindings and the store address the host,
    /// never a pinned card's composite key.
    pub fn host_key(&self) -> &str {
        self.key.split('\0').next().unwrap_or(&self.key)
    }

    /// The profile the player asked this device to remember here: the card's face, and
    /// the one a connect plays as without asking.
    pub fn remembered(&self) -> Option<&pf_client_core::profiles::ProfilePick> {
        self.profile.as_ref().filter(|p| p.remember)
    }

    /// The preset OK on this card connects with, a pinned card's own or the host's default,
    /// when it pins the host screen.
    pub(crate) fn screen_preset(&self) -> Option<pf_client_core::display_targets::BoundPreset<'_>> {
        let chip = self.pin.as_ref().or(self.bound_preset.as_ref())?;
        Some(pf_client_core::display_targets::BoundPreset {
            name: &chip.name,
            host_screen: chip.host_screen.as_deref()?,
        })
    }
}

/// A pinned card's row key: the host's key, then the preset id past a NUL, which no
/// fingerprint or `addr:port` holds. Apple and Android build the same string, pinned by
/// `pinned_key` in `clients/shared/console-vectors.json`.
pub fn pinned_key(host: &str, preset: &str) -> String {
    format!("{host}\0{preset}")
}

/// One host-offered action, resolved from `GET /api/v1/actions`
/// (`design/host-actions.md`). `label` is already chosen: this client's wording for a
/// known id, else the host's title, so a new host action renders without a console
/// release.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostAction {
    /// Invoke argument (`power.sleep`).
    pub id: String,
    pub label: String,
    /// Confirm twice: the action drops host state (restart, shut down).
    pub danger: bool,
    /// Host can run it now. `false` still shows the row, disabled — do not hide it.
    pub available: bool,
    #[serde(default)]
    pub unavailable_reason: String,
}

/// What the device under this console can do to itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceVerb {
    Sleep,
    Restart,
    ShutDown,
}

impl DeviceVerb {
    pub fn label(self) -> &'static str {
        match self {
            DeviceVerb::Sleep => pf_l10n::console::console_power_sleep(),
            DeviceVerb::Restart => pf_l10n::console::console_power_restart(),
            DeviceVerb::ShutDown => pf_l10n::console::console_power_shutdown(),
        }
    }
}

/// One row of the device's own power menu.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceAction {
    pub verb: DeviceVerb,
    /// Why the system does not allow it, in the player's words. The row still shows, disabled.
    pub refused: Option<String>,
}

/// Pairing ceremony state. One at a time: the ceremony is modal.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub enum PairPhase {
    #[default]
    Idle,
    /// SPAKE2 in flight; can run ~90 s if the PIN is retried.
    Busy,
    Failed(String),
    /// Paired and persisted. `key` is the host's refreshed row.
    Paired {
        key: String,
    },
}

/// A pairing phase and the `Pair` or `RequestAccess` it answers. Only the Pair screen that
/// sent `req` shows it.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct PairStatus {
    pub req: RequestKey,
    pub phase: PairPhase,
}

/// A wake-and-wait in progress (one at a time). The service thread re-sends magic
/// packets and probes; the shell renders the card and acts on `online`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WakeStatus {
    /// The `Wake` this answers. See [`ConsoleShared::set_wake`].
    pub req: RequestKey,
    pub key: String,
    pub name: String,
    /// Seconds since the wake started.
    pub seconds: u32,
    pub timed_out: bool,
    /// Probe answered. The shell launches if `then_connect`.
    pub online: bool,
    /// Connect once awake, versus a bare wake.
    pub then_connect: bool,
}

/// This device as a controller for a host, with no picture (one at a time). The service
/// thread dials and holds the pad session while this stands; the shell draws its takeover
/// and drops it to leave.
#[derive(Clone, Debug, PartialEq)]
pub struct PadSessionStatus {
    /// The [`ConsoleCmd::PadSession`] this answers.
    pub req: RequestKey,
    pub name: String,
    pub phase: PadSessionPhase,
    /// Whether the host's sound also plays on this device. `None` until the service offers it
    /// ([`ConsoleShared::offer_pad_session_sound`]).
    pub sound: Option<bool>,
}

/// Where a pad session is: it dials, the host asks its operator, then the controllers play.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PadSessionPhase {
    Connecting,
    AwaitingApproval,
    /// `leave` says how a controller leaves, in one line. `None` when no shortcut does.
    Live {
        leave: Option<String>,
    },
}

/// A network speed test in progress (one at a time). The service thread connects, asks the
/// host to burst, and reports; the shell renders the takeover and applies the answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeedStatus {
    /// [`HostRow::key`] of the tested host — the shell re-reads the row to name the layer
    /// Apply writes to, rather than trusting a copy taken when the test started.
    pub key: String,
    pub name: String,
    pub phase: SpeedPhase,
    /// The burst's live throughput as it arrived: seconds since measuring began, kbps.
    #[serde(default)]
    pub trace: Vec<(f32, u32)>,
    #[serde(skip)]
    pub trace_start: Option<std::time::Instant>,
}

impl SpeedStatus {
    pub fn new(key: String, name: String) -> SpeedStatus {
        SpeedStatus {
            key,
            name,
            phase: SpeedPhase::Connecting,
            trace: Vec::new(),
            trace_start: None,
        }
    }
}

/// Where a speed test is: it connects, it measures, then it has an answer or a reason.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SpeedPhase {
    Connecting,
    Measuring,
    /// A mid-burst report of the live throughput. The status stays `Measuring` and the
    /// value joins its trace, stamped on arrival: drivers poll at their own pace.
    Progress {
        kbps: u32,
    },
    Failed(String),
    /// `throughput_kbps` is what the link carries; `wall` says the ramp found its limit
    /// rather than a floor. `recommended_kbps` keeps headroom under it for FEC and for the
    /// loss a real stream meets — [`pf_client_core::speed::recommended_kbps`], so every client
    /// recommends the same kilobit.
    Done {
        throughput_kbps: u32,
        /// Defaults, like `clean` and `findings`: a driver that only measured speed sends
        /// the two figures it always sent.
        #[serde(default)]
        wall: bool,
        /// The round under the ceiling; `None` toward a host without a ramp, which gets no
        /// loss line — a blast's loss is the blast's.
        #[serde(default)]
        clean: Option<CleanRound>,
        recommended_kbps: u32,
        /// What the network check found; empty from a driver that only measured speed.
        #[serde(default)]
        findings: Vec<FindingRow>,
    },
}

/// One round at a rate the link holds: the loss figure a speed test shows.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CleanRound {
    pub rate_kbps: u32,
    pub loss_pct: f32,
    /// Spread of the inter-arrival gap, µs.
    pub jitter_us: u32,
}

/// One finding of the network check, by id ([`punktfunk_core::client::health::FindingId`]
/// as a byte); the words are [`crate::shell`]'s.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FindingRow {
    pub id: u8,
    pub severity: u8,
    pub numbers: [u32; 3],
}

/// What every console of the process reads: written once, by whichever console's handle.
#[derive(Default)]
struct Common {
    hosts: Vec<HostRow>,
    hosts_gen: u64,
    /// What the host bundles, for the Licences screen. Kept once sent.
    licenses: Option<Arc<Vec<LicenseSection>>>,
    /// Keyboards, mice and the like: listed on the Controllers tab, never sent as a pad.
    other_devices: Vec<OtherDevice>,
    /// What the adapter reports while the Add card searches.
    bluetooth: BluetoothView,
    /// This app's Bluetooth access is refused, so the Steam Controller switch reveals nothing.
    bluetooth_off: bool,
    /// Empty where the device's power is not this console's to offer.
    device_actions: Vec<DeviceAction>,
}

/// One console's answers, each taken by that console alone.
#[derive(Default)]
struct ConsoleState {
    pair: PairStatus,
    wake: Option<WakeStatus>,
    speed: Option<SpeedStatus>,
    pad_session: Option<PadSessionStatus>,
    /// One-shot toast. The shell `take`s it on the next sync — unlike [`PairPhase`]
    /// there is no modal state, so a take-once string is the whole protocol.
    notice: Option<String>,
    /// Whether the host took or refused what the waiting notice answers, where it answers one.
    answered: Option<bool>,
    /// The host's sentence for the held launch it did not start, taken on the next sync.
    launch_refused: Option<String>,
    /// The stream under the console has its first picture, taken on the next sync.
    first_picture: bool,
    /// The answer to the last [`ConsoleCmd::LaunchLocal`], taken on the next sync.
    local_launch: Option<pf_client_core::library::LocalLaunch>,
    /// This device's code, from a host whose identity loads after the console is built.
    device_code: Option<String>,
    /// The latest controller reading while the input test is on.
    pad_test: Option<PadTestState>,
    /// Answers to [`ConsoleCmd::FetchProfiles`] by fingerprint, each taken once.
    profiles: BTreeMap<String, ProfilesAnswer>,
    /// The last [`ConsoleCmd::WakeProfile`] that did not start its seat: host, profile, why.
    seat_wake: Option<(String, String, SeatWake)>,
    /// Answers to [`ConsoleCmd::FetchAvatar`] by URL, each taken once.
    avatars: Vec<(String, Arc<[u8]>)>,
    /// The profile unlock the last `Launch` carries, until its dial takes it.
    unlock: Option<ProfileUnlock>,
    /// Answers to [`ConsoleCmd::FetchHidden`] by fingerprint and profile, each taken once.
    hidden: Vec<(String, String, HiddenAnswer)>,
    /// Answers to [`ConsoleCmd::SetHidden`], in order.
    hide_answers: Vec<HideAnswer>,
    /// This console's session streams: its host list is off screen.
    streaming: bool,
    /// This app's updater, as it last changed, taken on the next sync.
    update: Option<AppUpdate>,
}

/// This app's own update, for the About rows, the home tile and the update screen. Only a
/// host with an updater sends one ([`ConsoleShared::set_update`]); without it none of them
/// shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppUpdate {
    /// The "Check for updates" switch.
    pub auto_check: bool,
    /// An administrator turned checks off: the switch is greyed.
    pub check_locked: bool,
    pub phase: UpdatePhase,
    /// The newer version a check found.
    pub offer: Option<UpdateOffer>,
    /// The home tile shows the offer: not set aside with Later.
    pub notice: bool,
}

/// Where a check or an install stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    /// A check by hand that could not tell; the phrase says why.
    CheckFailed(String),
    /// Percent downloaded, while the installer reports it.
    Installing(Option<u8>),
    Ended(UpdateEnd),
}

/// How an install ended without restarting the app.
#[derive(Clone, Debug, PartialEq)]
pub enum UpdateEnd {
    /// Installed; the app did not restart onto it.
    Installed,
    RestartComputer,
    NotYetAvailable,
    /// This device can't install it here: the person runs this command.
    Command(String),
    /// The phrase says why.
    Failed(String),
}

/// A newer version, and how this device gets it.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateOffer {
    pub version: String,
    /// What changed, as plain lines.
    pub notes: Vec<String>,
    pub how: UpdateHow,
    /// Installing also restarts this computer's host.
    pub restarts_host: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UpdateHow {
    /// The app installs it.
    Install,
    /// The person runs this command.
    Command(String),
    /// The person downloads it from this page.
    Download(String),
    /// Whoever installed the app updates it.
    Elsewhere,
}

/// What the person asked of the updater ([`ConsoleCmd::AppUpdate`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateAsk {
    Check,
    Install,
    /// Hide the home tile for the version on offer.
    Later,
    /// The "Check for updates" switch.
    AutoCheck(bool),
}

/// What a host answered [`ConsoleCmd::FetchHidden`] with.
#[derive(Clone, Serialize, Deserialize)]
pub enum HiddenAnswer {
    Listed(Vec<LibraryGame>),
    /// The phrase says why.
    Failed(String),
}

/// What a [`ConsoleCmd::SetHidden`] came to, echoing the command's host, profile and title.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HideAnswer {
    pub fp_hex: String,
    pub profile: String,
    pub app_id: String,
    pub hidden: bool,
    /// The host took it: the title leaves that shelf, or joins it.
    pub done: bool,
    /// The line to show ([`pf_client_core::hide::Outcome::notice`]).
    pub notice: String,
}

/// What a host answered [`ConsoleCmd::FetchProfiles`] with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ProfilesAnswer {
    Listed(Vec<pf_client_core::profiles::ListedProfile>),
    /// The box has no profiles: a 404, or a host too old to ask.
    NoProfiles,
    /// The host didn't answer; the phrase says why.
    Failed(String),
}

/// Why a [`ConsoleCmd::WakeProfile`] did not start its seat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SeatWake {
    /// The host refuses this device another profile's seat.
    Refused,
    /// The wake failed; the phrase says why.
    Failed(String),
}

/// One reading of the controller under test. `held` names buttons by Xbox position: `A` `B`
/// `X` `Y` `LB` `RB` `LT` `RT` `Back` `Start` `Guide` `LS` `RS` `Up` `Down` `Left` `Right`,
/// then `Misc` `C`, the rear `L4` `R4` `L5` `R5`, and trackpad clicks: `Touchpad` (a Valve pad's
/// right pad) and `LPad` (its left). `axes` are `LX` `LY` `RX` `RY` (−1…1, +y down) and `LT`
/// `RT` (0…1); a touched trackpad adds `<pad>X` `<pad>Y` (−1…1, +y down), absent untouched.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PadTestState {
    #[serde(default)]
    pub held: Vec<String>,
    #[serde(default)]
    pub axes: Vec<(String, f32)>,
    /// The pad read, as its wire byte, when the pads push shows it as another kind (a Mac's
    /// GameController twin of a Steam Controller 2) or not at all. Absent: the driving pad.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pref: Option<u8>,
    /// A controller that drives this console holds B while the test reads another one: the
    /// hold ends the test as the tested controller's B does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub leave: bool,
}

impl PadTestState {
    /// The names in `held` of the wire's held `buttons`. `C` is a Switch 2 pad's own button.
    pub fn held_names(buttons: u32) -> Vec<String> {
        use punktfunk_core::input::gamepad as wire;
        const NAMES: [(u32, &str); 22] = [
            (wire::BTN_A, "A"),
            (wire::BTN_B, "B"),
            (wire::BTN_X, "X"),
            (wire::BTN_Y, "Y"),
            (wire::BTN_LB, "LB"),
            (wire::BTN_RB, "RB"),
            (wire::BTN_BACK, "Back"),
            (wire::BTN_START, "Start"),
            (wire::BTN_GUIDE, "Guide"),
            (wire::BTN_LS_CLICK, "LS"),
            (wire::BTN_RS_CLICK, "RS"),
            (wire::BTN_DPAD_UP, "Up"),
            (wire::BTN_DPAD_DOWN, "Down"),
            (wire::BTN_DPAD_LEFT, "Left"),
            (wire::BTN_DPAD_RIGHT, "Right"),
            (wire::BTN_TOUCHPAD, "Touchpad"),
            (wire::BTN_MISC1, "Misc"),
            (wire::BTN_MISC2, "C"),
            (wire::BTN_PADDLE1, "R4"),
            (wire::BTN_PADDLE2, "L4"),
            (wire::BTN_PADDLE3, "R5"),
            (wire::BTN_PADDLE4, "L5"),
        ];
        (NAMES.iter())
            .filter(|(bit, _)| buttons & bit != 0)
            .map(|(_, name)| (*name).to_string())
            .collect()
    }
}

/// An input device that is not a controller: `kind` is `keyboard`, `mouse` or `other`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OtherDevice {
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub detail: String,
}

/// What the session's Bluetooth reports to the Add card. Only a session that pairs here sets
/// it ([`crate::screens::Pairs::Here`]).
#[derive(Clone, Debug, PartialEq)]
pub struct BluetoothView {
    pub adapter: BtAdapter,
    /// The controllers the search has seen, in pairing mode.
    pub found: Vec<FoundPad>,
    /// The newest pair, and how far it got.
    pub pair: Option<(String, BtStep)>,
}

impl Default for BluetoothView {
    /// Before the adapter has been read: on, and nothing found.
    fn default() -> BluetoothView {
        BluetoothView {
            adapter: BtAdapter::On,
            found: Vec::new(),
            pair: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BtAdapter {
    /// No adapter, or no Bluetooth service on the system.
    NoAdapter,
    /// Switched off; `power_on` switches it on.
    Off,
    On,
    /// The sandbox does not let the app reach Bluetooth.
    Blocked,
    /// On, and searching for controllers.
    Searching,
}

/// A controller in pairing mode. `id` is an opaque token: a command names the controller by it,
/// and it never carries the controller's address.
#[derive(Clone, Debug, PartialEq)]
pub struct FoundPad {
    pub id: String,
    pub name: String,
    /// The kind it draws as, from its pair family.
    pub pref: punktfunk_core::config::GamepadPref,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BtStep {
    Pairing,
    Connecting,
    Done,
    Failed,
}

/// One block of a host's bundled licences: a heading, then its text as the file has it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LicenseSection {
    pub heading: String,
    pub text: String,
}

/// One console's model. Service threads write; the shell polls per frame. Cheap locks; no GPU
/// data. The hosts, the licences and what the input devices and the Bluetooth adapter report
/// are the process's, shared with every console from [`Self::another`]. Every answer to a
/// command (a pairing, a wake, a speed test, a notice, an unlock) is this console's alone.
#[derive(Clone, Default)]
pub struct ConsoleShared {
    own: Arc<Mutex<ConsoleState>>,
    common: Arc<Mutex<Common>>,
}

impl ConsoleShared {
    /// Another console in this process: the same hosts, devices and licences, none of this
    /// console's answers.
    pub(crate) fn another(&self) -> ConsoleShared {
        ConsoleShared {
            own: Arc::default(),
            common: self.common.clone(),
        }
    }

    /// This console's session streams, from its first frame until it ends or fails. A
    /// service leaves the hosts alone while every console streams: each list is off screen.
    pub fn streaming(&self) -> bool {
        self.own.lock().unwrap().streaming
    }

    pub(crate) fn set_streaming(&self, on: bool) {
        self.own.lock().unwrap().streaming = on;
    }

    pub fn set_hosts(&self, hosts: Vec<HostRow>) {
        let mut s = self.common.lock().unwrap();
        if s.hosts != hosts {
            s.hosts = hosts;
            s.hosts_gen += 1;
        }
    }

    pub(crate) fn hosts_gen(&self) -> u64 {
        self.common.lock().unwrap().hosts_gen
    }

    pub(crate) fn hosts_snapshot(&self) -> (Vec<HostRow>, u64) {
        let s = self.common.lock().unwrap();
        (s.hosts.clone(), s.hosts_gen)
    }

    pub fn set_pad_test(&self, state: PadTestState) {
        self.own.lock().unwrap().pad_test = Some(state);
    }

    /// The reading the input test has not drawn yet, taken.
    pub fn take_pad_test(&self) -> Option<PadTestState> {
        self.own.lock().unwrap().pad_test.take()
    }

    pub fn set_other_devices(&self, devices: Vec<OtherDevice>) {
        self.common.lock().unwrap().other_devices = devices;
    }

    pub(crate) fn other_devices(&self) -> Vec<OtherDevice> {
        self.common.lock().unwrap().other_devices.clone()
    }

    /// One of them is a keyboard.
    pub(crate) fn keyboard(&self) -> bool {
        let common = self.common.lock().unwrap();
        common.other_devices.iter().any(|d| d.kind == "keyboard")
    }

    pub fn set_bluetooth(&self, view: BluetoothView) {
        self.common.lock().unwrap().bluetooth = view;
    }

    pub(crate) fn bluetooth(&self) -> BluetoothView {
        self.common.lock().unwrap().bluetooth.clone()
    }

    pub(crate) fn bluetooth_adapter(&self) -> BtAdapter {
        self.common.lock().unwrap().bluetooth.adapter
    }

    pub fn set_bluetooth_off(&self, off: bool) {
        self.common.lock().unwrap().bluetooth_off = off;
    }

    pub(crate) fn bluetooth_off(&self) -> bool {
        self.common.lock().unwrap().bluetooth_off
    }

    /// What the device itself can do, in the order of the rows. With any, Back at the root opens
    /// the power menu in place of the exit question.
    pub fn set_device_actions(&self, actions: Vec<DeviceAction>) {
        self.common.lock().unwrap().device_actions = actions;
    }

    pub(crate) fn device_actions(&self) -> Vec<DeviceAction> {
        self.common.lock().unwrap().device_actions.clone()
    }

    pub fn set_licenses(&self, sections: Vec<LicenseSection>) {
        self.common.lock().unwrap().licenses = Some(Arc::new(sections));
    }

    pub(crate) fn licenses(&self) -> Option<Arc<Vec<LicenseSection>>> {
        self.common.lock().unwrap().licenses.clone()
    }

    pub fn set_pair(&self, status: PairStatus) {
        self.own.lock().unwrap().pair = status;
    }

    /// This console's pairing phase and the request it answers.
    pub fn pair(&self) -> PairStatus {
        self.own.lock().unwrap().pair.clone()
    }

    /// The answer to the last pairing, once: its phase is `Idle` from now on.
    pub(crate) fn take_pair_answer(&self) -> Option<PairStatus> {
        let pair = &mut self.own.lock().unwrap().pair;
        if matches!(pair.phase, PairPhase::Idle | PairPhase::Busy) {
            return None;
        }
        let req = pair.req.clone();
        let phase = std::mem::take(&mut pair.phase);
        Some(PairStatus { req, phase })
    }

    /// A producer's wake status, or `None` when its wake ended. A status lands on its own
    /// request's card, or with no card up only at epoch 0, so a cancelled wake's late tick
    /// cannot reopen a card the player closed.
    pub fn set_wake(&self, wake: Option<WakeStatus>) {
        let mut s = self.own.lock().unwrap();
        let lands = match (&s.wake, &wake) {
            (_, None) => true,
            (Some(card), Some(w)) => card.req == w.req,
            (None, Some(w)) => w.req.epoch == 0,
        };
        if lands {
            s.wake = wake;
        }
    }

    /// The shell's own card: raised as it sends a `Wake`, dropped on Back or once online.
    pub(crate) fn put_wake(&self, card: Option<WakeStatus>) {
        self.own.lock().unwrap().wake = card;
    }

    /// This console's wake card, while one is up.
    pub fn wake(&self) -> Option<WakeStatus> {
        self.own.lock().unwrap().wake.clone()
    }

    /// The wake card, unless it is the one in `seen`.
    pub(crate) fn wake_unless(&self, seen: &Option<WakeStatus>) -> Option<Option<WakeStatus>> {
        let s = self.own.lock().unwrap();
        (s.wake != *seen).then(|| s.wake.clone())
    }

    /// The speed test, unless it stands as in `seen`.
    pub(crate) fn speed_unless(&self, seen: &Option<SpeedStatus>) -> Option<Option<SpeedStatus>> {
        let s = self.own.lock().unwrap();
        (s.speed != *seen).then(|| s.speed.clone())
    }

    /// `None` closes the takeover. The shell also clears it when the player dismisses, so
    /// a service thread that reports a late phase must not resurrect a closed test — see
    /// [`Self::advance_speed`].
    pub fn set_speed(&self, speed: Option<SpeedStatus>) {
        self.own.lock().unwrap().speed = speed;
    }

    /// Report a new phase for the test on `key`. A no-op once the shell has cleared the slot,
    /// and a no-op for a different host: the burst outlives a dismiss, so its result must
    /// neither reopen the takeover nor land under the name of a test started since. A
    /// `Progress` after the answer is a straggler and changes nothing.
    pub fn advance_speed(&self, key: &str, phase: SpeedPhase) {
        let mut s = self.own.lock().unwrap();
        let Some(sp) = s.speed.as_mut().filter(|sp| sp.key == key) else {
            return;
        };
        match phase {
            SpeedPhase::Progress { kbps } => {
                if matches!(sp.phase, SpeedPhase::Failed(_) | SpeedPhase::Done { .. }) {
                    return;
                }
                let start = *sp.trace_start.get_or_insert_with(std::time::Instant::now);
                sp.trace.push((start.elapsed().as_secs_f32(), kbps));
                sp.phase = SpeedPhase::Measuring;
            }
            phase => {
                if phase == SpeedPhase::Measuring {
                    sp.trace_start.get_or_insert_with(std::time::Instant::now);
                }
                sp.phase = phase;
            }
        }
    }

    pub(crate) fn speed(&self) -> Option<SpeedStatus> {
        self.own.lock().unwrap().speed.clone()
    }

    /// The pad session's takeover, unless it stands as in `seen`.
    pub(crate) fn pad_session_unless(
        &self,
        seen: &Option<PadSessionStatus>,
    ) -> Option<Option<PadSessionStatus>> {
        let s = self.own.lock().unwrap();
        (s.pad_session != *seen).then(|| s.pad_session.clone())
    }

    /// The shell's own card: raised as it sends a `PadSession`, dropped when the person leaves.
    pub(crate) fn put_pad_session(&self, card: Option<PadSessionStatus>) {
        self.own.lock().unwrap().pad_session = card;
    }

    /// Whether the takeover of `req` stands. The service holds its pad session while it does,
    /// and ends it once the person left or asked for another.
    pub fn pad_session_wanted(&self, req: &RequestKey) -> bool {
        let s = self.own.lock().unwrap();
        s.pad_session.as_ref().is_some_and(|p| p.req == *req)
    }

    /// The pad session of `req` moved to `phase`. A no-op once its takeover is gone.
    pub fn advance_pad_session(&self, req: &RequestKey, phase: PadSessionPhase) {
        let mut s = self.own.lock().unwrap();
        if let Some(p) = s.pad_session.as_mut().filter(|p| p.req == *req) {
            p.phase = phase;
        }
    }

    /// The service can play the host's sound here during the pad session of `req`. Its card then
    /// offers that, off at first.
    pub fn offer_pad_session_sound(&self, req: &RequestKey) {
        let mut s = self.own.lock().unwrap();
        if let Some(p) = s.pad_session.as_mut().filter(|p| p.req == *req) {
            p.sound = Some(false);
        }
    }

    /// Whether the person has the host's sound on in the pad session of `req`. The service that
    /// offered it polls this and follows.
    pub fn pad_session_sound(&self, req: &RequestKey) -> bool {
        let s = self.own.lock().unwrap();
        let of = s.pad_session.as_ref().filter(|p| p.req == *req);
        of.and_then(|p| p.sound).unwrap_or(false)
    }

    /// The person's press on the card: what the sound is after it, `None` while none is offered.
    pub(crate) fn flip_pad_session_sound(&self) -> Option<bool> {
        let mut s = self.own.lock().unwrap();
        let on = s.pad_session.as_mut()?.sound.as_mut()?;
        *on = !*on;
        Some(*on)
    }

    /// The service's pad session of `req` is over: its takeover goes.
    pub fn end_pad_session(&self, req: &RequestKey) {
        let mut s = self.own.lock().unwrap();
        if s.pad_session.as_ref().is_some_and(|p| p.req == *req) {
            s.pad_session = None;
        }
    }

    /// The answer for the host pinned as `fp_hex`. A newer one replaces an untaken older one.
    pub fn set_profiles(&self, fp_hex: &str, answer: ProfilesAnswer) {
        let mut s = self.own.lock().unwrap();
        s.profiles.insert(fp_hex.to_string(), answer);
    }

    pub(crate) fn take_profiles(&self, fp_hex: &str) -> Option<ProfilesAnswer> {
        self.own.lock().unwrap().profiles.remove(fp_hex)
    }

    /// The answers of the hosts whose fingerprint is `wanted`, taken.
    pub(crate) fn take_wanted_profiles(
        &self,
        wanted: impl Fn(&str) -> bool,
    ) -> Vec<(String, ProfilesAnswer)> {
        let held = &mut self.own.lock().unwrap().profiles;
        let fps: Vec<String> = held.keys().filter(|fp| wanted(fp)).cloned().collect();
        let take = |fp: String| held.remove(&fp).map(|answer| (fp, answer));
        fps.into_iter().filter_map(take).collect()
    }

    /// The wake of profile `id`'s seat on the host pinned as `fp_hex` did not start it. A
    /// started seat sends nothing: the shell's poll sees it come up.
    pub fn set_seat_wake(&self, fp_hex: &str, id: &str, answer: SeatWake) {
        self.own.lock().unwrap().seat_wake = Some((fp_hex.into(), id.into(), answer));
    }

    pub(crate) fn take_seat_wake(&self) -> Option<(String, String, SeatWake)> {
        self.own.lock().unwrap().seat_wake.take()
    }

    /// What `profile` hides on the host pinned as `fp_hex`. A newer one replaces an untaken one.
    pub fn set_hidden_list(&self, fp_hex: &str, profile: &str, answer: HiddenAnswer) {
        let mut s = self.own.lock().unwrap();
        s.hidden
            .retain(|(f, p, _)| (f.as_str(), p.as_str()) != (fp_hex, profile));
        s.hidden.push((fp_hex.into(), profile.into(), answer));
    }

    pub(crate) fn take_hidden_list(&self, fp_hex: &str, profile: &str) -> Option<HiddenAnswer> {
        let mut s = self.own.lock().unwrap();
        let at = (s.hidden.iter()).position(|(f, p, _)| f == fp_hex && p == profile)?;
        Some(s.hidden.remove(at).2)
    }

    pub fn set_hide_answer(&self, answer: HideAnswer) {
        self.own.lock().unwrap().hide_answers.push(answer);
    }

    pub(crate) fn take_hide_answers(&self) -> Vec<HideAnswer> {
        std::mem::take(&mut self.own.lock().unwrap().hide_answers)
    }

    /// The encoded picture at `url`, as [`ConsoleCmd::FetchAvatar`] named it.
    pub fn set_avatar(&self, url: &str, bytes: Vec<u8>) {
        let mut s = self.own.lock().unwrap();
        s.avatars.push((url.to_string(), bytes.into()));
    }

    pub(crate) fn take_avatars(&self) -> Vec<(String, Arc<[u8]>)> {
        std::mem::take(&mut self.own.lock().unwrap().avatars)
    }

    /// One-shot toast. A newer notice replaces an unshown older one.
    pub fn set_notice(&self, text: String) {
        let mut s = self.own.lock().unwrap();
        (s.notice, s.answered) = (Some(text), None);
    }

    /// [`Self::set_notice`] for a host's answer: `done` when it took the ask, else it refused.
    pub fn set_answer(&self, text: String, done: bool) {
        let mut s = self.own.lock().unwrap();
        (s.notice, s.answered) = (Some(text), Some(done));
    }

    /// [`Self::take_notice`], with how it went where the notice is a host's answer.
    pub(crate) fn take_said(&self) -> Option<(String, Option<bool>)> {
        let mut s = self.own.lock().unwrap();
        let answered = s.answered.take();
        s.notice.take().map(|text| (text, answered))
    }

    pub(crate) fn take_notice(&self) -> Option<String> {
        self.own.lock().unwrap().notice.take()
    }

    /// The host did not start the held launch and said why: the hold says this and stops
    /// waiting. With no hold up it is dropped.
    pub fn set_launch_refused(&self, text: String) {
        self.own.lock().unwrap().launch_refused = Some(text);
    }

    pub(crate) fn take_launch_refused(&self) -> Option<String> {
        self.own.lock().unwrap().launch_refused.take()
    }

    /// The stream under the console has its first picture: a launch hold's limits start. Saying
    /// it again changes nothing.
    pub fn set_first_picture(&self) {
        self.own.lock().unwrap().first_picture = true;
    }

    pub(crate) fn take_first_picture(&self) -> bool {
        std::mem::take(&mut self.own.lock().unwrap().first_picture)
    }

    /// What the host said to [`ConsoleCmd::LaunchLocal`]. With no hold up, a refusal is a toast.
    pub fn set_local_launch(&self, answer: pf_client_core::library::LocalLaunch) {
        self.own.lock().unwrap().local_launch = Some(answer);
    }

    pub(crate) fn take_local_launch(&self) -> Option<pf_client_core::library::LocalLaunch> {
        self.own.lock().unwrap().local_launch.take()
    }

    /// The code a wait for approval brought ([`crate::Device::code`]). An empty one clears the last.
    pub fn set_device_code(&self, code: String) {
        self.own.lock().unwrap().device_code = Some(code);
    }

    pub(crate) fn take_device_code(&self) -> Option<String> {
        self.own.lock().unwrap().device_code.take()
    }

    /// This app's updater as it stands now ([`crate::Device::update`]).
    pub fn set_update(&self, update: AppUpdate) {
        self.own.lock().unwrap().update = Some(update);
    }

    pub(crate) fn take_update(&self) -> Option<AppUpdate> {
        self.own.lock().unwrap().update.take()
    }

    /// The unlock the `Launch` just taken carries, for its dial. Only an embedder whose console
    /// prompts ([`crate::shell::ConsoleOptions::prompts_unlock`]) gets one.
    pub fn take_unlock(&self) -> Option<ProfileUnlock> {
        self.own.lock().unwrap().unlock.take()
    }

    /// The next `Launch`'s unlock, replacing (and wiping) any left untaken.
    pub(crate) fn put_unlock(&self, unlock: Option<ProfileUnlock>) {
        self.own.lock().unwrap().unlock = unlock;
    }
}

/// Overlay→binary work. Every variant blocks on network or disk; never on the
/// render path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ConsoleCmd {
    /// Answered on [`crate::LibraryShared`] under `req`. `port` is the stream port: a wake
    /// takes its MACs from the record pinned to `fp_hex`, else the placeholder at `addr:port`.
    FetchLibrary {
        addr: String,
        port: u16,
        mgmt: u16,
        fp_hex: String,
        req: RequestKey,
        /// The profile whose library it is: the one that this console plays as unasked. The sides
        /// of a split screen can differ in it. A bridge has one side, and reads its own record.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
    },
    /// Re-read running titles (`GET /api/v1/status`) without touching the catalog.
    /// Not [`Self::FetchLibrary`]: that sets `Loading` and would replace the shelf
    /// with a spinner.
    RefreshRunning {
        addr: String,
        mgmt: u16,
        fp_hex: String,
    },
    /// SPAKE2 PIN ceremony; on success persist the pin and refresh hosts. Each phase is a
    /// [`PairStatus`] under `req`.
    Pair {
        addr: String,
        port: u16,
        pin: String,
        device_name: String,
        req: RequestKey,
    },
    /// No-PIN pairing: wait for the host's operator to approve this device, pinned to the
    /// advertised `fp_hex`. Reports like [`Self::Pair`]: Busy, then Paired or Failed. Never streams.
    RequestAccess {
        addr: String,
        port: u16,
        fp_hex: String,
        device_name: String,
        req: RequestKey,
    },
    /// Withdraw the [`Self::RequestAccess`] sent under `req`, which still waits. A host that
    /// can closes it: the host's operator is no longer asked, and an approval that still comes
    /// is not saved. A host that can't lets it run on. The Pair screen has closed already.
    CancelPair {
        req: RequestKey,
    },
    /// Upload the log ring to this paired host's management API. Same transport as
    /// [`Self::FetchLibrary`]; the result is a notice toast. For platforms whose own
    /// logs are unreachable.
    SendLogs {
        addr: String,
        mgmt: u16,
        fp_hex: String,
        host_name: String,
    },
    /// Measure the path to this host over the real data plane: connect, ask it to burst,
    /// report goodput and loss. Progress arrives back as [`ConsoleShared::advance_speed`],
    /// not as a notice — the takeover narrates it and holds the Apply button.
    ///
    /// A second connect, not the running stream's: the console offers this out of session,
    /// and a burst down a live stream is something the ABR controller recovers from
    /// (`on_probe_active` asks for a keyframe), not something to invite.
    SpeedTest {
        key: String,
        addr: String,
        port: u16,
        fp_hex: String,
        host_name: String,
    },
    /// Make this device a controller for the host, with no picture: dial a pad session and
    /// hold it until [`Self::LeavePadSession`] names it or another `PadSession` replaces it.
    /// A service that polls reads the same from [`ConsoleShared::pad_session_wanted`]. The
    /// dial's progress comes back as [`ConsoleShared::advance_pad_session`], a refusal as a
    /// notice. Only a shell whose platform has
    /// [`crate::platform::PlatformFacts::pad_session`] sends it.
    PadSession {
        req: RequestKey,
        addr: String,
        port: u16,
        fp_hex: String,
        host_name: String,
        /// As [`Self::FetchLibrary`]'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
    },
    /// The person left the pad session of `req`, or cancelled its dial: close its connection.
    LeavePadSession {
        req: RequestKey,
    },
    /// Save a manually entered host, unpaired, and refresh the rows.
    SaveHost {
        name: String,
        addr: String,
        port: u16,
    },
    /// Rename or re-address a saved host. Fingerprint, pins, and MACs stay — this
    /// edits the row, it does not replace it.
    UpdateHost {
        key: String,
        name: String,
        addr: String,
        port: u16,
    },
    /// Give a saved host one more address (`KnownHost::give_addr`); no `port` is the host's
    /// own. A host with no pin moves there instead. The console sends this command and the
    /// next two only for a host whose row carries [`HostRow::addrs`].
    AddHostAddress {
        key: String,
        addr: String,
        port: Option<u16>,
    },
    /// Drop an address the player gave a saved host (`KnownHost::remove_addr`).
    RemoveHostAddress {
        key: String,
        addr: String,
        port: u16,
    },
    /// Dial a saved host at this one of its addresses from now on (`KnownHost::move_to`).
    UseHostAddress {
        key: String,
        addr: String,
        port: u16,
    },
    /// Drop a saved host. The next connect to that address has no pin, pairing, or
    /// pinned cards.
    ForgetHost {
        key: String,
    },
    /// Each status is a [`WakeStatus`] under `req`.
    Wake {
        key: String,
        then_connect: bool,
        req: RequestKey,
    },
    /// Stop the wake loop. The shell has closed the card already.
    CancelWake,
    Probe,
    /// Pin or unpin a preset card on a saved host (`KnownHost::pinned_presets`).
    /// `key` is the host row. Presentation only: does not touch the default binding
    /// or the preset. Idempotent.
    SetPin {
        key: String,
        preset_id: String,
        pin: bool,
    },
    /// List the profiles on this paired host (`GET /api/v1/profiles/enumerate`). The answer
    /// arrives as [`ConsoleShared::set_profiles`]. Only a host whose options say
    /// [`crate::ConsoleOptions::profiles`] receives one.
    FetchProfiles {
        addr: String,
        mgmt: u16,
        fp_hex: String,
    },
    /// Read the picture a profile names (`ListedProfile::avatar`, host-relative). The bytes
    /// arrive as [`ConsoleShared::set_avatar`]; a read that fails sends nothing and the
    /// initials stay. Only a host that receives [`Self::FetchProfiles`] receives one.
    FetchAvatar {
        addr: String,
        mgmt: u16,
        fp_hex: String,
        url: String,
    },
    /// Start profile `id`'s stopped seat (`POST /api/v1/profiles/{id}/wake`). A seat that does
    /// not start answers as [`ConsoleShared::set_seat_wake`]; one that does answers nothing, and
    /// the shell polls [`Self::FetchProfiles`] until it is `ready`.
    WakeProfile {
        addr: String,
        mgmt: u16,
        fp_hex: String,
        id: String,
    },
    /// Save the profile this device plays as on a saved host (`KnownHost::profile`).
    /// `None` clears it. `key` as in [`Self::SetPin`]. Idempotent.
    SetProfile {
        key: String,
        #[serde(default)]
        profile: Option<pf_client_core::profiles::ProfilePick>,
    },
    /// Bind or clear a preset. `game` names a library title
    /// (`KnownHost::game_presets`); `None` binds the host's own default
    /// (`KnownHost::preset_id`). [`Self::SetPin`] is presentation; this is the
    /// binding. `preset_id: None` clears. Idempotent.
    BindPreset {
        key: String,
        #[serde(default)]
        game: Option<String>,
        preset_id: Option<String>,
    },
    /// Per-host clipboard share while streaming (`KnownHost::clipboard_sync`).
    /// Never global.
    SetClipboard {
        key: String,
        on: bool,
    },
    /// Per-host: dial and probe the saved address alone (`KnownHost::keep_addr`).
    SetKeepAddress {
        key: String,
        on: bool,
    },
    /// Forget a saved host's identity and keep the record: its pin and paired flag clear, so
    /// the next connect asks for a PIN again. `key` as in [`Self::ForgetHost`].
    UnpairHost {
        key: String,
    },
    /// Create or replace one preset. `overrides` is a [`SettingsOverlay`] in the shared
    /// presets file's spelling; the host persists it and pushes its catalog back.
    ///
    /// [`SettingsOverlay`]: pf_client_core::presets::SettingsOverlay
    SavePreset {
        id: String,
        name: String,
        overrides: serde_json::Value,
    },
    /// Remove one preset; a host bound or pinned to it falls back as a dangling id does.
    DeletePreset {
        id: String,
    },
    /// The input test is on screen (`true`) or gone. While on, the host sends
    /// [`PadTestState`]s and keeps the pad out of menu moves, so every button can be tried.
    /// `pad` is the controller under test, as its `PadInfo::id`; `None` reads whichever
    /// controller drives the console.
    PadTest {
        on: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pad: Option<String>,
    },
    /// The Licences screen opened: send this host's [`LicenseSection`]s.
    LoadLicenses,
    /// The answer to a [`crate::screens::prompt::Prompt`]: the row picked, or `None` for
    /// Back. Only a host that raised the prompt receives one.
    PromptAnswer {
        id: String,
        choice: Option<usize>,
    },
    /// Platform-only pad work. `action` is [`crate::screens::players::PadAction::id`], or
    /// `step`, `identify`, `forget` or `turn_off`, which name their controller by `pad`. `pair`
    /// names a [`FoundPad`] by `pad`; `scan` (renewed every 2 s), `scan_stop` and `power_on`
    /// name none. `pad_key` is the `PadInfo::key` of an entry in [`crate::screens::Ctx::pads`],
    /// empty when the pad list cannot name the device. One command, not one per button: the
    /// host's answer is always "do it, report as a notice", and a command per grant would span
    /// three crates.
    PadAction {
        action: String,
        pad_key: String,
        /// The controller's `PadInfo::id`, or a found one's token; empty for a grant.
        #[serde(default)]
        pad: String,
        /// `step`'s player number.
        #[serde(default)]
        to: Option<u8>,
    },
    /// Invoke a host action (`design/host-actions.md`). Same lane as [`Self::SendLogs`].
    /// Parameterised by `action_id` like [`Self::PadAction`]: a command per verb would
    /// span three crates. Outcome is a notice toast.
    HostAction {
        addr: String,
        mgmt: u16,
        fp_hex: String,
        host_name: String,
        /// Stable id (`power.sleep`).
        action_id: String,
        /// Resolved label for the toast — the service thread must not re-derive wording
        /// the screen already settled.
        label: String,
    },
    /// Write a Screen row's pick on the host (`PUT /api/v1/display/clients/{fp}`). Same lane as
    /// [`Self::HostAction`]; a refusal is a notice, and the new pick arrives on the host row.
    SetScreen {
        addr: String,
        mgmt: u16,
        fp_hex: String,
        screen: pf_client_core::display_targets::DisplayTarget,
        /// A role's topology. A bridge that ignores it still sends a valid screen-only write.
        topology: Option<String>,
        /// The row's word, for the notice.
        label: String,
        /// The split side's profile the write names ([`pf_client_core::sides::seat_profile`]).
        /// The shell fills it as it sends; a bridge never does.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
    },
    /// End a title this device launched (`POST /api/v1/game/end`). The outcome is a
    /// notice ([`pf_client_core::library::GameEnd::notice`]), then a running refresh.
    EndGame {
        addr: String,
        mgmt: u16,
        fp_hex: String,
        app_id: String,
        title: String,
        /// As [`Self::SetScreen`]'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
    },
    /// Ask this device's own host to start `app_id` on its own screen
    /// ([`pf_client_core::library::launch_local`]); no session opens. The answer arrives as
    /// [`ConsoleShared::set_local_launch`]. Never crosses a bridge: no bridged row is local.
    #[serde(skip)]
    LaunchLocal {
        mgmt: u16,
        port: u16,
        fp_hex: String,
        app_id: String,
    },
    /// A check, an install, Later or the switch, for this app's updater; what it did arrives
    /// as [`ConsoleShared::set_update`]. Never crosses a bridge: only the desktop session
    /// sends a [`crate::Device::update`].
    #[serde(skip)]
    AppUpdate(UpdateAsk),
    /// Sleep, restart or shut down the device this console runs on, after asking `also_host` to
    /// sleep where there is one. Never crosses a bridge: only the desktop session publishes
    /// [`ConsoleShared::set_device_actions`].
    #[serde(skip)]
    DevicePower {
        verb: DeviceVerb,
        also_host: Option<Box<HostRow>>,
    },
    /// Start, resume, pause or remove a title's download (`/api/v1/library/install/{id}`).
    /// The outcome is a notice ([`pf_client_core::library::InstallOutcome::notice`]), then a
    /// running refresh.
    Install {
        addr: String,
        mgmt: u16,
        fp_hex: String,
        app_id: String,
        title: String,
        action: pf_client_core::library::InstallAction,
    },
    /// Hide (`hidden`) or show title `app_id` for `profile`, this device being its person
    /// ([`pf_client_core::hide::set_hidden`]). Answered as [`ConsoleShared::set_hide_answer`],
    /// whose notice names `title` and the profile's `name`. Only a host whose device says
    /// [`crate::Device::hides`] receives one.
    SetHidden {
        addr: String,
        mgmt: u16,
        fp_hex: String,
        profile: String,
        name: String,
        app_id: String,
        title: String,
        hidden: bool,
    },
    /// The titles `profile` hides ([`pf_client_core::hide::fetch_hidden`]), answered as
    /// [`ConsoleShared::set_hidden_list`]; their posters arrive as a shelf's do.
    FetchHidden {
        addr: String,
        mgmt: u16,
        fp_hex: String,
        profile: String,
    },
}

impl ConsoleCmd {
    /// `host`'s catalog, under a fresh key.
    pub(crate) fn fetch_library(host: &HostRow) -> ConsoleCmd {
        ConsoleCmd::FetchLibrary {
            addr: host.addr.clone(),
            port: host.port,
            mgmt: host.mgmt_port,
            fp_hex: host.fp_hex.clone(),
            req: RequestKey::new(&host.fp_hex),
            profile: host.remembered().map(|p| p.id.clone()),
        }
    }

    /// Make this device a controller for `host`, under a fresh key.
    pub(crate) fn pad_session(host: &HostRow) -> ConsoleCmd {
        ConsoleCmd::PadSession {
            req: RequestKey::new(&host.fp_hex),
            addr: host.addr.clone(),
            port: host.port,
            fp_hex: host.fp_hex.clone(),
            host_name: host.name.clone(),
            profile: host.remembered().map(|p| p.id.clone()),
        }
    }

    /// Wake the host on row `key`, under a fresh key.
    pub(crate) fn wake(key: &str, then_connect: bool) -> ConsoleCmd {
        ConsoleCmd::Wake {
            key: key.to_string(),
            then_connect,
            req: RequestKey::new(key),
        }
    }
}

/// Overlay→binary command queue, one handle per console. The consoles of a process share one
/// queue, and each command carries the console that sent it: [`Self::drain`] takes only this
/// handle's. Same locking as the shared models. Drain cadence is not latency-critical: every
/// effect arrives via a model snapshot. A binary that waits for work blocks in [`Self::wait`].
#[derive(Clone, Default)]
pub struct ConsoleBus {
    bus: Arc<Bus>,
    /// The console this handle sends for and drains.
    console: u32,
}

#[derive(Default)]
struct Bus {
    /// The commands not yet drained, each with its console, and whether a
    /// [`ConsoleBus::nudge`] came since the last wait.
    queued: Mutex<(VecDeque<(u32, ConsoleCmd)>, bool)>,
    arrived: std::sync::Condvar,
    /// The last console handed out; the first is 0.
    consoles: std::sync::atomic::AtomicU32,
}

impl ConsoleBus {
    /// Another console's handle on this queue.
    pub(crate) fn another(&self) -> ConsoleBus {
        ConsoleBus {
            bus: self.bus.clone(),
            console: self.bus.consoles.fetch_add(1, Ordering::Relaxed) + 1,
        }
    }

    /// Queue a command from this console. The binary may seed one too (direct-entry library
    /// fetch) — same lane, same handler.
    pub fn send(&self, cmd: ConsoleCmd) {
        self.bus
            .queued
            .lock()
            .unwrap()
            .0
            .push_back((self.console, cmd));
        self.bus.arrived.notify_all();
    }

    /// This console's commands, in order.
    pub fn drain(&self) -> Vec<ConsoleCmd> {
        take_own(&mut self.bus.queued.lock().unwrap().0, self.console)
    }

    /// End a [`Self::wait`] with no command: something the binary reads changed.
    pub fn nudge(&self) {
        self.bus.queued.lock().unwrap().1 = true;
        self.bus.arrived.notify_all();
    }

    /// [`Self::drain`] once any console's command or a nudge comes, or `timeout` passes. A
    /// binary that serves several consoles drains the others' handles after it.
    pub fn wait(&self, timeout: std::time::Duration) -> Vec<ConsoleCmd> {
        let queued = self.bus.queued.lock().unwrap();
        let idle = |q: &mut (VecDeque<(u32, ConsoleCmd)>, bool)| q.0.is_empty() && !q.1;
        let (mut queued, _) = (self.bus.arrived)
            .wait_timeout_while(queued, timeout, idle)
            .unwrap();
        queued.1 = false;
        take_own(&mut queued.0, self.console)
    }
}

/// The commands `console` sent, out of `queue` in order; the others' stay.
fn take_own(queue: &mut VecDeque<(u32, ConsoleCmd)>, console: u32) -> Vec<ConsoleCmd> {
    let (own, rest): (VecDeque<_>, VecDeque<_>) =
        (std::mem::take(queue).into_iter()).partition(|(from, _)| *from == console);
    *queue = rest;
    own.into_iter().map(|(_, cmd)| cmd).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wait ends on a command or a nudge, and otherwise when its time is up.
    #[test]
    fn a_bus_wait_ends_on_a_command_or_a_nudge() {
        use std::time::{Duration, Instant};
        let bus = ConsoleBus::default();
        let started = Instant::now();
        assert!(bus.wait(Duration::from_millis(20)).is_empty());
        assert!(started.elapsed() >= Duration::from_millis(20));
        let sender = bus.clone();
        let t = std::thread::spawn(move || sender.send(ConsoleCmd::LoadLicenses));
        assert_eq!(bus.wait(Duration::from_secs(30)).len(), 1);
        t.join().unwrap();
        let nudger = bus.clone();
        let started = Instant::now();
        let t = std::thread::spawn(move || nudger.nudge());
        assert!(bus.wait(Duration::from_secs(30)).is_empty());
        assert!(started.elapsed() < Duration::from_secs(30));
        t.join().unwrap();
    }

    fn tower() -> HostRow {
        HostRow {
            addr: "10.0.0.2".into(),
            online: false,
            ..HostRow::fixture("aa", "Tower")
        }
    }

    /// A library fetch names its host by pin and by `addr:port`, the stream port, not the
    /// management one: a wake resolves the record by both.
    #[test]
    fn a_library_fetch_carries_the_stream_port() {
        let host = HostRow {
            port: 9800,
            mgmt_port: 47991,
            ..tower()
        };
        let ConsoleCmd::FetchLibrary {
            addr,
            port,
            mgmt,
            fp_hex,
            ..
        } = ConsoleCmd::fetch_library(&host)
        else {
            panic!("fetch_library builds a FetchLibrary");
        };
        assert_eq!(
            (addr.as_str(), port, mgmt, fp_hex.as_str()),
            ("10.0.0.2", 9800, 47991, "aa")
        );
    }

    #[test]
    fn pinned_keys_match_the_shared_vectors() {
        let raw = include_str!("../../../../clients/shared/console-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).unwrap();
        let cases = file["pinned_key"].as_array().expect("pinned_key cases");
        assert!(!cases.is_empty());
        for c in cases {
            let s = |k: &str| c[k].as_str().unwrap_or_else(|| panic!("{k} missing"));
            let key = pinned_key(s("host"), s("preset"));
            assert_eq!(key, s("key"));
            let card = HostRow { key, ..tower() };
            assert_eq!(card.host_key(), s("host"));
        }
        assert_eq!(
            tower().host_key(),
            "aa",
            "a primary row's key is its host key"
        );
    }

    #[test]
    fn hosts_generation_bumps_only_on_change() {
        let shared = ConsoleShared::default();
        let row = tower();
        shared.set_hosts(vec![row.clone()]);
        let g1 = shared.hosts_gen();
        shared.set_hosts(vec![row.clone()]);
        assert_eq!(shared.hosts_gen(), g1, "identical snapshot doesn't churn");
        shared.set_hosts(vec![HostRow {
            online: true,
            ..row
        }]);
        assert_eq!(shared.hosts_gen(), g1 + 1);
    }

    /// OK wakes a sleeping host that can be woken, unless Auto-wake is off. The menu's Wake
    /// reads `can_wake` alone, so it is offered either way.
    #[test]
    fn ok_wakes_only_with_auto_wake_on() {
        let asleep = HostRow {
            online: false,
            can_wake: true,
            ..HostRow::fixture("aa", "Tower")
        };
        assert!(asleep.wakes_on_ok());
        let off = HostRow {
            auto_wake_off: true,
            ..asleep.clone()
        };
        assert!(!off.wakes_on_ok() && off.can_wake, "the menu's Wake stays");
        let awake = HostRow {
            online: true,
            ..asleep.clone()
        };
        assert!(!awake.wakes_on_ok());
        let no_mac = HostRow {
            can_wake: false,
            ..asleep
        };
        assert!(!no_mac.wakes_on_ok());
    }

    /// A status lands on its own request's card. Once the card is closed a late tick stays
    /// out; only a producer's own wake (epoch 0) opens one.
    #[test]
    fn a_wake_status_lands_only_on_its_own_card() {
        let shared = ConsoleShared::default();
        let at = |req: &RequestKey, seconds| WakeStatus {
            req: req.clone(),
            key: "aa".into(),
            name: "Tower".into(),
            seconds,
            timed_out: false,
            online: false,
            then_connect: false,
        };
        let (mine, gone) = (RequestKey::new("aa"), RequestKey::new("aa"));
        shared.put_wake(Some(at(&mine, 0)));
        shared.set_wake(Some(at(&gone, 9)));
        assert_eq!(
            shared.wake().map(|w| w.seconds),
            Some(0),
            "another wake's tick"
        );
        shared.set_wake(Some(at(&mine, 2)));
        assert_eq!(shared.wake().map(|w| w.seconds), Some(2));
        shared.put_wake(None);
        shared.set_wake(Some(at(&mine, 3)));
        assert_eq!(shared.wake(), None, "a closed card stays closed");
        shared.set_wake(Some(at(&RequestKey::default(), 1)));
        assert_eq!(
            shared.wake().map(|w| w.seconds),
            Some(1),
            "the producer's own wake"
        );
    }

    #[test]
    fn bus_drains_in_order() {
        let bus = ConsoleBus::default();
        bus.send(ConsoleCmd::Probe);
        bus.send(ConsoleCmd::CancelWake);
        assert_eq!(bus.drain(), vec![ConsoleCmd::Probe, ConsoleCmd::CancelWake]);
        assert!(bus.drain().is_empty());
    }
}
