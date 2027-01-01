//! Virtual-display management policy: create, keep-alive, and arrange.
//!
//! Pure config above the per-compositor [`VirtualDisplay`](super) backends.
//! [`DisplayPolicy`] and named [`Preset`]s persist to
//! `<config>/display-settings.json`; the web console edits them.
//!
//! Precedence matches GPU preference (console > env pin > default): a valid
//! `display-settings.json` wins; if it is absent,
//! [`DisplayPolicyStore::configured`] is `None` and call sites keep their
//! env/default path. The store is re-read on acquire/teardown, so a console
//! write applies on the next connect without a host restart.
//!
//! Evidence: `design/display-management.md`. Tests cover preset expansion,
//! [`DisplayPolicy::effective`], and [`KeepAlive`] linger. The store follows
//! `pf_gpu::GpuPrefStore`: private dir, temp-write + atomic rename, in-memory rollback
//! on a failed write.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

/// Linger after the last client detaches. Tagged on `mode` so the web form
/// and OpenAPI stay `{"mode":"off"}` / `{"mode":"duration","seconds":N}` /
/// `{"mode":"forever"}`. On gamescope's bare spawn this also keeps the
/// nested session and its game.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum KeepAlive {
    // The default: what a host with nothing saved does. A saved document that names no
    // `keep_alive` loads `saved_keep_alive` instead.
    #[default]
    Off,
    /// Linger `seconds` after the last session leaves; a reconnect inside
    /// the window reuses the display.
    Duration {
        /// Linger seconds, clamped to `0..=86400` on write. Longer is
        /// `forever` in practice; unclamped `u32` is ~136 years and a
        /// nonsense `expires_in_ms`.
        seconds: u32,
    },
    /// Until host shutdown or `POST /display/release` (force-releases
    /// `Pinned` like `Lingering`). The `gaming-rig` preset selects this.
    Forever,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Linger {
    Immediate,
    For(Duration),
    /// Never auto-tear-down (`Pinned`).
    Forever,
}

impl KeepAlive {
    pub fn linger(self) -> Linger {
        match self {
            KeepAlive::Off => Linger::Immediate,
            KeepAlive::Duration { seconds } => Linger::For(Duration::from_secs(seconds as u64)),
            KeepAlive::Forever => Linger::Forever,
        }
    }
}

/// Linger once the last session leaves the display of device `fp`. A configured console
/// decides, that device's overlay over the host's `keep_alive`, and outranks `env_ms`
/// (`PUNKTFUNK_MONITOR_LINGER_MS`): a leftover knob never overrides the console.
/// Unconfigured: the knob, else teardown at once. A value that does not parse is unset.
fn resolve_linger(
    configured: Option<&DisplayPolicy>,
    fp: Option<&str>,
    env_ms: Option<&str>,
) -> Linger {
    match configured {
        Some(p) => p.effective_for(fp).keep_alive.linger(),
        None => match env_ms.and_then(|ms| ms.parse().ok()) {
            Some(ms) => Linger::For(Duration::from_millis(ms)),
            None => Linger::Immediate,
        },
    }
}

/// Host topology while managed virtual displays are up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Topology {
    /// Resolved at acquire ([`super::resolve_topology`]): exclusive, or extend under an
    /// explicit `PUNKTFUNK_COMPOSITOR` pin.
    #[default]
    Auto,
    /// Add the virtual display(s); leave physical outputs alone.
    Extend,
    /// Group's primary virtual display becomes OS primary; physicals stay on.
    Primary,
    /// Only managed virtual displays stay enabled; physicals restore on teardown.
    Exclusive,
}

/// Admission when a new client asks for a different mode than the live
/// display. [`super::admission`] runs this before Welcome so `reject` is a
/// handshake error, not a half-built session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModeConflict {
    /// Own virtual display on the same desktop.
    #[default]
    Separate,
    /// Stop existing sessions, reconfigure, serve the new client.
    Steal,
    /// Admit the new client at the live display's mode.
    Join,
    Reject,
}

/// Stable identity so DEs persist per-display config (KDE scaling). Carried
/// as Windows EDID serial + IddCx connector index, KWin per-slot output
/// name, and the host-persisted Mutter scale map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Identity {
    Shared,
    #[default]
    PerClient,
    /// One identity per (client, resolution). Distinct scaling per mode
    /// burns slot ids.
    PerClientMode,
}

/// Arrangement in desktop space. On Linux and Windows the arrangement pass places each display,
/// and `/display/state` reads where it put them. A Mac takes no layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutMode {
    /// Left-to-right in acquire order, top-aligned.
    #[default]
    AutoRow,
    /// Per-identity-slot offsets from [`Layout::positions`].
    Manual,
}

/// Desktop-space offset (top-left origin).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Position {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Layout {
    #[serde(default)]
    pub mode: LayoutMode,
    /// Canonical decimal identity-slot ids (`"1"`..`"15"`) — the exact
    /// string `arrange` looks up. [`DisplayPolicy::sanitized`] maps `"01"`
    /// → `"1"` and drops non-ids; a key that never matches is a pin the
    /// console still shows while every session auto-rows past it.
    #[serde(default)]
    pub positions: BTreeMap<String, Position>,
}

/// How a session that launches a game is served
/// (`design/gamemode-and-dedicated-sessions.md`). Top-level
/// [`DisplayPolicy`] field, not part of [`EffectivePolicy`], so a preset
/// never clobbers it. Linux-only in effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum GameSession {
    /// Launch rides the box's current session (managed Steam, bare spawn,
    /// or the live desktop on KWin/Mutter/wlroots). An app that Steam does
    /// not start never shares a gamescope with Steam ([`crate::OwnGamescope`]).
    Auto,
    /// Own headless gamescope at the client's mode, game only. Degrades to
    /// `auto` when gamescope is missing. The default: KWin 6.8 and Mutter 51 virtual
    /// outputs carry no HDR; the patched gamescope does.
    #[default]
    Dedicated,
}

/// Where a library launch's windows open on the streamed head.
///
/// Default `own`: the player gets the game on an empty workspace instead of
/// the operator's desk. Honoured only by the backends that can place a launch
/// (`claim_workspace`); everywhere else a launch is always `current`.
///
/// [`DisplayPolicy`] field, not part of [`EffectivePolicy`]: a preset never
/// clobbers it. A library entry's own `on_window.workspace` outranks it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkspacePlacement {
    /// An empty workspace on the streamed head, released with the launch.
    #[default]
    Own,
    /// Whatever the head already shows.
    Current,
}

/// What a device streams: a screen of its own, or one of the host's monitors by connector.
/// JSON `"own"` or `{"monitor": "HDMI-A-1"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DisplayTarget {
    /// A virtual display the host creates for this device.
    Own,
    /// A physical head, by connector (`DP-1`, `HDMI-A-2`).
    Monitor(String),
}

impl DisplayTarget {
    /// The connector, when this is a monitor.
    pub fn into_monitor(self) -> Option<String> {
        match self {
            DisplayTarget::Monitor(c) => Some(c),
            DisplayTarget::Own => None,
        }
    }
}

/// Who last wrote a device's pick: its `screen`, its `topology`, or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SetBy {
    /// The device itself, on its own row.
    Device,
    /// The operator, on the web console.
    Console,
}

/// Why a device streams its own screen instead of the monitor it is set to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenReason {
    /// Another device streams that monitor now; its pairing label.
    Taken(String),
    /// The monitor is listed and switched off.
    Off,
    /// The host has no monitor by that name it can stream.
    Missing,
}

/// The screen a session opens, and why it is not the one the device is set to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenPick {
    pub target: DisplayTarget,
    /// `PUNKTFUNK_CAPTURE_MONITOR` fixes the screen for every device.
    pub locked: bool,
    /// Set when `target` fell back to [`DisplayTarget::Own`].
    pub reason: Option<ScreenReason>,
}

/// One release, `capture_monitor` is `screen`'s alias: a document naming only the connector
/// reads as that monitor, and the connector is rewritten from `screen`. Blank names no monitor.
fn alias_screen(
    screen: Option<DisplayTarget>,
    capture_monitor: Option<String>,
) -> (Option<DisplayTarget>, Option<String>) {
    let named = |c: String| Some(c.trim().to_string()).filter(|c| !c.is_empty());
    let screen = match screen {
        Some(DisplayTarget::Monitor(c)) => named(c).map(DisplayTarget::Monitor),
        Some(DisplayTarget::Own) => Some(DisplayTarget::Own),
        None => capture_monitor.and_then(named).map(DisplayTarget::Monitor),
    };
    let mirrored = screen.clone().and_then(DisplayTarget::into_monitor);
    (screen, mirrored)
}

/// Named bundle of the fields below. `Custom` uses the explicit fields;
/// any other preset ignores them and expands ([`DisplayPolicy::effective`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Preset {
    #[default]
    Custom,
    Default,
    /// Headless/couch: displays + game survive disconnects; next client takes over.
    GamingRig,
    /// Physical desktop: never blank real monitors, never linger virtuals.
    SharedDesktop,
    /// One user moving between devices, with fast reattach: a second device takes over.
    Hotdesk,
    /// Multi-monitor: manual arrangement, per-client identity, exclusive.
    Workstation,
    /// `Default` where a second device shares the live screen.
    PlayTogether,
}

/// File + mgmt GET/PUT shape. When [`preset`](Self::preset) is not
/// [`Preset::Custom`], explicit fields are ignored; [`effective`](Self::effective)
/// resolves both to [`EffectivePolicy`].
// Not `Eq`: a per-device overlay carries a scale, and a float has no total equality.
// Nothing compares policies for anything but "did this change", which `PartialEq` answers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DisplayPolicy {
    /// Schema version. Unknown versions load best-effort
    /// ([`DisplayPolicyStore::load_from`] warns) and write pins current.
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub preset: Preset,
    #[serde(default = "saved_keep_alive")]
    pub keep_alive: KeepAlive,
    #[serde(default)]
    pub topology: Topology,
    #[serde(default)]
    pub mode_conflict: ModeConflict,
    #[serde(default)]
    pub identity: Identity,
    #[serde(default)]
    pub layout: Layout,
    /// Simultaneous live virtual displays. Clamped to `1..=16` (connector ceiling).
    #[serde(default = "default_max_displays")]
    pub max_displays: u32,
    /// Game-launch routing. Orthogonal to `preset`; `#[serde(default)]` is
    /// `Dedicated`. A saved file always names its value and keeps it.
    #[serde(default)]
    pub game_session: GameSession,
    /// Default for a launch whose library entry names no `on_window.workspace`.
    /// Orthogonal to `preset`; `#[serde(default)]` is `own`, so an older
    /// `display-settings.json` opts in with the rest.
    #[serde(default)]
    pub launch_workspace: WorkspacePlacement,
    /// Windows: DDC/CI panel off (VCP 0xD6) before Exclusive isolate, on at
    /// restore. Cuts standby auto-input-scan / DP link churn on a dark
    /// physical. Best-effort; no DDC/CI → skip. Orthogonal to `preset`; default off.
    #[serde(default)]
    pub ddc_power_off: bool,
    /// Windows: disable the PnP nodes of the physical monitors the isolate
    /// switched off, for the stream; re-enabled at teardown. Persistent so a
    /// re-HPD stays off. Inactive externals are [`standby_sink_neutralise`]'s.
    /// A crash journal re-enables leftovers. Orthogonal to `preset`; default
    /// on, and a v1 file migrates to on.
    #[serde(default = "yes")]
    pub pnp_disable_monitors: bool,
    /// Windows/AMD: pin connector EDID emulation while streaming
    /// (`pf_win_display::adl_emul`). Locked at first Exclusive isolate
    /// before physicals deactivate (awake sink answers the live-EDID read),
    /// unlocked at last-member teardown, crash-journaled. Inert without
    /// `atiadlxx.dll`. Orthogonal to `preset`; default off.
    #[serde(default)]
    pub edid_lock: bool,
    /// What a device with no `screen` of its own streams; absent is its own screen.
    /// Host-wide, orthogonal to `preset`. `PUNKTFUNK_CAPTURE_MONITOR` overrides it so
    /// `host.env` can pin without a console write undoing it.
    #[serde(default)]
    pub screen: Option<DisplayTarget>,
    /// Deprecated: `screen`'s connector, kept one release for older consoles and SDKs. Read
    /// when `screen` is absent; written from `screen`.
    #[serde(default)]
    #[schema(deprecated)]
    pub capture_monitor: Option<String>,
    /// Connectors that stay lit while streaming, even under `exclusive`
    /// (`design/web-console-overhaul.md` §5.5).
    ///
    /// The shared-desktop case the all-or-nothing topology axis cannot express: the
    /// couch TV streams on the sole screen while the desk monitor stays usable. Only
    /// meaningful under `exclusive` — nothing else turns a monitor off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep_monitors: Vec<String>,
    /// Per-device deviations, keyed by pairing fingerprint — what identity
    /// slots, admission and the device list already key on (never an address:
    /// a dual-boot box keeps its fingerprint and changes its IP).
    ///
    /// Written only through `/display/clients/{fp}`; the host-wide PUT refuses
    /// a non-empty `clients` key, so a stale console cannot round-trip the
    /// whole map back over a change it never saw.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub clients: BTreeMap<String, ClientOverlay>,
}

/// One paired device's deviations from the host policy
/// (`design/web-console-overhaul.md` §6.1).
///
/// Every field is optional and absent means **follow the host**. That is the
/// whole point: a copied policy would silently stop following host changes,
/// while an overlay only pins what the operator actually chose for this
/// device. The TV wants take-over and keep-forever; the tablet wants its own
/// screen and no linger — one host policy cannot serve both.
///
/// `max_displays` and `layout` are deliberately absent: they are properties of
/// the host's desktop, not of a device connecting to it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ClientOverlay {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_alive: Option<KeepAlive>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topology: Option<Topology>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_conflict: Option<ModeConflict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<Identity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_session: Option<GameSession>,
    /// What this device streams. `own` opts it out of a host-wide monitor; absent follows
    /// the host. The device may write this field and `topology` on its own row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<DisplayTarget>,
    /// Who last wrote `screen` or `topology`. Absent when neither is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_by: Option<SetBy>,
    /// Deprecated: `screen`'s connector, kept one release for older consoles and SDKs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(deprecated)]
    pub capture_monitor: Option<String>,
    /// This device joins the desk: with no stream to join and no screen named for it, it streams
    /// the host's monitor that is on, and it joins a stream of a monitor on that monitor. An
    /// invite that shares the host's screen sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joins_desk: Option<bool>,
    /// Scale this device's first screen starts at, on Mutter and niri. A further screen gets
    /// none. On Mutter a scale set in the desktop for that screen wins over this one: Mutter
    /// mints a fresh EDID serial per session, so the host remembers that scale where Mutter's
    /// `monitors.xml` can't. On niri this one wins over a scale from niri's config. Other
    /// desktops do not read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scale: Option<f64>,
    /// Largest mode this device is granted, `WIDTHxHEIGHT@HZ`. A phone asking for 4K120
    /// on a weak host degrades every other session; the operator caps it once and the
    /// client is told the smaller mode rather than silently given one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_mode: Option<String>,
}

/// `WIDTHxHEIGHT@HZ` → the three numbers. Shared by the cap and its test.
pub fn parse_mode(spec: &str) -> Option<(u32, u32, u32)> {
    let (size, hz) = spec.trim().split_once('@')?;
    let (w, h) = size.split_once(['x', 'X'])?;
    Some((
        w.trim().parse().ok()?,
        h.trim().parse().ok()?,
        hz.trim().parse().ok()?,
    ))
}

impl ClientOverlay {
    /// Nothing pinned — the operator reset every field, so the record can go.
    pub fn is_empty(&self) -> bool {
        *self == ClientOverlay::default()
    }

    /// What follows this device onto a seat: its cap, its scale, what it gets on an occupied
    /// screen ([`on_a_seat`], without an ask), and its display identity where a seat has one to
    /// choose ([`IDENTITY_FOLLOWS_A_SEAT`]). `takeover` is the box's **Allow profile takeover**.
    pub fn seat_part(self, takeover: bool) -> ClientOverlay {
        ClientOverlay {
            max_mode: self.max_mode,
            scale: self.scale,
            mode_conflict: self.mode_conflict.map(|c| on_a_seat(c, false, takeover)),
            identity: self.identity.filter(|_| IDENTITY_FOLLOWS_A_SEAT),
            ..ClientOverlay::default()
        }
    }

    /// The device's own pick: `screen`, with `topology` when it names one, else the row's stays.
    /// A monitor drops the topology. Clearing the screen drops the topology too when the device
    /// chose it, and keeps the console's. `capture_monitor` follows the screen, so the alias
    /// cannot bring back the monitor it replaced.
    pub fn set_device_pick(&mut self, screen: Option<DisplayTarget>, topology: Option<Topology>) {
        match &screen {
            Some(DisplayTarget::Monitor(_)) => self.topology = None,
            Some(DisplayTarget::Own) => self.topology = topology.or(self.topology),
            None if self.set_by == Some(SetBy::Device) => self.topology = None,
            None => {}
        }
        self.set_by = match &screen {
            Some(_) => Some(SetBy::Device),
            None => self.set_by.filter(|_| self.topology.is_some()),
        };
        self.capture_monitor = screen.clone().and_then(DisplayTarget::into_monitor);
        self.screen = screen;
    }

    /// The operator's whole-row write over `stored`: the pick keeps who chose it while its
    /// screen and topology are both unchanged, else the console chose it.
    pub fn console_write(mut self, stored: Option<&ClientOverlay>) -> ClientOverlay {
        self.set_by = match stored {
            Some(s) if s.screen == self.screen && s.topology == self.topology => s.set_by,
            _ => Some(SetBy::Console),
        };
        self
    }

    /// Same clamps a host-wide write gets: an overlay must not be able to
    /// smuggle a linger window a direct PUT would refuse. `capture_monitor` reads as `screen`.
    pub fn sanitized(mut self) -> Self {
        self.keep_alive = self.keep_alive.map(clamp_keep_alive);
        (self.screen, self.capture_monitor) =
            alias_screen(self.screen.take(), self.capture_monitor.take());
        self.set_by = self
            .set_by
            .filter(|_| self.screen.is_some() || self.topology.is_some());
        // The range every desktop actually offers. A 0 or a negative would reach a
        // compositor as a scale and is not a smaller screen, it is a broken one.
        self.scale = self.scale.filter(|s| (0.25..=6.0).contains(s));
        // Stored only if it parses: an unreadable cap would silently grant everything,
        // which is the opposite of what the operator asked for.
        self.max_mode = self
            .max_mode
            .filter(|spec| parse_mode(spec).is_some_and(|(w, h, hz)| w > 0 && h > 0 && hz > 0));
        self
    }
}

/// Schema this host writes. A newer file loads best-effort with a warning; an
/// older one migrates in [`DisplayPolicyStore::parse`]. 2: monitor PnP disable
/// on by default.
const CURRENT_VERSION: u32 = 2;

/// Cap on `KeepAlive::Duration.seconds` (24 h). Longer is `forever`;
/// unclamped `u32` is a deadline the reaper never reaches. `Forever` stays
/// releasable via `POST /display/release`.
const MAX_KEEP_ALIVE_SECS: u32 = 24 * 60 * 60;

/// Highest identity-slot id (`identity` `MAX_ID`). Mirrored: the slot table
/// is private. A key above this can never match and is dropped on write.
const MAX_IDENTITY_SLOT: u32 = 15;

fn one() -> u32 {
    1
}
fn yes() -> bool {
    true
}
fn default_max_displays() -> u32 {
    4
}
/// A saved document that names no `keep_alive` loads 10 s, not the default: a file written by
/// hand, or by a tool that sets one field, is a host that saved settings. 10 s covers a
/// client's own reconnect without leaving a display behind when it walks away.
fn saved_keep_alive() -> KeepAlive {
    KeepAlive::Duration { seconds: 10 }
}

impl Default for DisplayPolicy {
    fn default() -> Self {
        // What a host with nothing saved reports, and the base its first save edits. Its
        // `keep_alive` is off, as such a host tears a display down at once. The `default`
        // preset is the one that keeps it 10 s.
        DisplayPolicy {
            version: CURRENT_VERSION,
            preset: Preset::Custom,
            keep_alive: KeepAlive::default(),
            topology: Topology::Auto,
            mode_conflict: ModeConflict::default(),
            identity: Identity::default(),
            layout: Layout::default(),
            max_displays: 4,
            game_session: GameSession::default(),
            launch_workspace: WorkspacePlacement::default(),
            ddc_power_off: false,
            pnp_disable_monitors: true,
            edid_lock: false,
            screen: None,
            capture_monitor: None,
            keep_monitors: Vec::new(),
            clients: BTreeMap::new(),
        }
    }
}

/// The six axes after preset expansion. What lifecycle/registry read, and
/// what mgmt echoes as in-force.
///
/// Every field is required on the wire. This type is also
/// [`CustomPresetInput::fields`] (`POST/PUT /display/presets`) and a
/// response member three times. `#[serde(default)]` would turn
/// `{"name":"Kiosk","fields":{}}` into a 201 storing six unchosen axes and
/// make all six optional in OpenAPI. Catalog tolerance for older entries
/// lives on the read path only: [`StoredEffectivePolicy`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EffectivePolicy {
    pub keep_alive: KeepAlive,
    pub topology: Topology,
    pub mode_conflict: ModeConflict,
    pub identity: Identity,
    pub layout: Layout,
    pub max_displays: u32,
}

/// Hex form of a peer fingerprint — the key `clients` is stored under, and what
/// the pairing store and the device list already use.
pub fn fp_hex(fp: Option<[u8; 32]>) -> Option<String> {
    fp.map(hex::encode)
}

/// The first session on the desk decides what its monitors do. Once another device holds a
/// screen here, `exclusive` would darken monitors under it, so it becomes `primary`, or `extend`
/// where `primary_real` is false. `holders` are the devices (fingerprint hex) of every live or
/// kept screen and mirrored monitor. `me`'s own screens do not count, and neither does a holder
/// not known (`None`): it may be `me`'s own kept screen under a shared identity. The changed
/// topology and the holder that decided it, else `None`.
pub fn first_session_rule(
    wanted: Topology,
    me: Option<&str>,
    holders: &[Option<String>],
    primary_real: bool,
) -> Option<(Topology, Option<String>)> {
    if wanted != Topology::Exclusive {
        return None;
    }
    let first = holders.iter().flatten().find(|h| Some(h.as_str()) != me)?;
    let kept = if primary_real {
        Topology::Primary
    } else {
        Topology::Extend
    };
    Some((kept, Some(first.clone())))
}

impl DisplayPolicy {
    /// Some device may be admitted onto a live screen: the host's policy or any device's own
    /// says `join`.
    pub fn any_join(&self) -> bool {
        let join = Some(ModeConflict::Join);
        Some(self.effective().mode_conflict) == join
            || self.clients.values().any(|o| o.mode_conflict == join)
    }

    /// This device's overlay, if it has one.
    pub fn overlay_for(&self, fp: Option<&str>) -> Option<&ClientOverlay> {
        self.clients.get(fp?)
    }

    /// Whether this device streams the desk's monitor when nothing else gives it a screen
    /// ([`ClientOverlay::joins_desk`]).
    pub fn joins_desk(&self, fp: Option<&str>) -> bool {
        self.overlay_for(fp)
            .is_some_and(|o| o.joins_desk == Some(true))
    }

    /// Whether this device streams a monitor beside another device: it joins the desk, and it
    /// joins live streams. Every other device has a monitor to itself.
    pub fn shares_monitor(&self, fp: Option<&str>) -> bool {
        self.joins_desk(fp) && self.effective_for(fp).mode_conflict == ModeConflict::Join
    }

    /// The scale the operator set for this device's first screen. Only the screen can make
    /// the `ByScreen` this takes, so no backend reads the operator's scale.
    pub(crate) fn operators_scale(
        &self,
        fp: Option<&str>,
        _: crate::screen::ByScreen,
    ) -> Option<f64> {
        self.overlay_for(fp)?.scale
    }

    /// `host.effective() ⊕ clients[fp]`, field-wise.
    ///
    /// `layout` and `max_displays` stay host-wide — they describe the desktop
    /// every device shares, so letting one device move them would move them
    /// for all of them. A topology the device set itself is left out: only a session that may
    /// choose reads it ([`Self::topology_for`]).
    pub fn effective_for(&self, fp: Option<&str>) -> EffectivePolicy {
        let mut e = self.effective();
        let Some(o) = self.overlay_for(fp) else {
            return e;
        };
        if let Some(v) = o.keep_alive {
            e.keep_alive = v;
        }
        e.topology = self.topology_for(fp, false);
        if let Some(v) = o.mode_conflict {
            e.mode_conflict = v;
        }
        if let Some(v) = o.identity {
            e.identity = v;
        }
        e
    }

    /// Game-launch routing for this device, else the host's.
    pub fn game_session_for(&self, fp: Option<&str>) -> GameSession {
        self.overlay_for(fp)
            .and_then(|o| o.game_session)
            .unwrap_or(self.game_session)
    }

    /// What this device streams: its row's `screen`, else the host's. `Own` on a row is an
    /// answer, so it wins over a host-wide monitor. A screen the device set itself counts only
    /// when it `may_choose` (`GRANT_DISPLAY`). `None` is its own screen.
    pub fn screen_for(&self, fp: Option<&str>, may_choose: bool) -> Option<DisplayTarget> {
        self.overlay_for(fp)
            .filter(|o| may_choose || o.set_by != Some(SetBy::Device))
            .and_then(|o| o.screen.clone())
            .or_else(|| self.screen.clone())
    }

    /// The topology this device's session wants: its row's, else the host's. A topology the
    /// device set itself counts only when it `may_choose` (`GRANT_DISPLAY`). May be `auto`.
    pub fn topology_for(&self, fp: Option<&str>, may_choose: bool) -> Topology {
        self.overlay_for(fp)
            .filter(|o| may_choose || o.set_by != Some(SetBy::Device))
            .and_then(|o| o.topology)
            .unwrap_or(self.effective().topology)
    }

    /// Clamp a requested mode to this device's cap.
    ///
    /// Returns the mode to grant. The size scales down into the cap's box keeping its aspect,
    /// even on both axes; the refresh is capped on its own. A device capped at 1920x1080@60
    /// asking for 2560x1600@120 gets 1728x1080@60, and one asking for 1920x1080@120 keeps its
    /// size and loses only the refresh it cannot have.
    pub fn cap_mode(&self, fp: Option<&str>, want: (u32, u32, u32)) -> (u32, u32, u32) {
        self.cap_mode_or(fp, want, None)
    }

    /// [`Self::cap_mode`], with `fallback` for a device without a cap of its own.
    pub fn cap_mode_or(
        &self,
        fp: Option<&str>,
        want: (u32, u32, u32),
        fallback: Option<&str>,
    ) -> (u32, u32, u32) {
        let Some(cap) = self
            .overlay_for(fp)
            .and_then(|o| o.max_mode.as_deref())
            .or(fallback)
            .and_then(parse_mode)
        else {
            return want;
        };
        let hz = want.2.min(cap.2);
        let s = (f64::from(cap.0) / f64::from(want.0)).min(f64::from(cap.1) / f64::from(want.1));
        if s >= 1.0 {
            return (want.0, want.1, hz);
        }
        // Rounding to even may pass an odd cap by one; the even floor under it holds.
        let fit =
            |v: u32, c: u32| punktfunk_core::game_overrides::even(f64::from(v) * s).min(c & !1);
        (fit(want.0, cap.0), fit(want.1, cap.1), hz)
    }

    pub fn effective(&self) -> EffectivePolicy {
        if let Some(mut e) = preset_fields(self.preset) {
            // A preset fixes the six axes; workstation still honors an
            // explicit positions table (data, not behavior).
            if self.preset == Preset::Workstation && !self.layout.positions.is_empty() {
                e.layout.positions = self.layout.positions.clone();
            }
            e
        } else {
            EffectivePolicy {
                keep_alive: self.keep_alive,
                topology: self.topology,
                mode_conflict: self.mode_conflict,
                identity: self.identity,
                layout: self.layout.clone(),
                max_displays: self.max_displays,
            }
        }
    }

    /// Clamp on write and on load. `max_displays` to `1..=16` (connector
    /// ceiling), linger to `MAX_KEEP_ALIVE_SECS`, layout keys to slot ids, `capture_monitor`
    /// to `screen`'s alias.
    pub fn sanitized(mut self) -> Self {
        self.version = CURRENT_VERSION;
        self.max_displays = self.max_displays.clamp(1, 16);
        self.keep_alive = clamp_keep_alive(self.keep_alive);
        self.layout.positions = canonical_positions(std::mem::take(&mut self.layout.positions));
        // A cleared picker sends `""`; that is "no pin", not a monitor named empty.
        (self.screen, self.capture_monitor) =
            alias_screen(self.screen.take(), self.capture_monitor.take());
        // A connector named twice, or blank, is one the operator cannot have meant.
        self.keep_monitors = std::mem::take(&mut self.keep_monitors)
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        self.clients = std::mem::take(&mut self.clients)
            .into_iter()
            .map(|(fp, o)| (fp.trim().to_ascii_lowercase(), o.sanitized()))
            // An overlay that pins nothing is "follows host", which is what an
            // absent key already means. Keeping it would show a device as
            // configured in the console while changing nothing.
            .filter(|(fp, o)| !fp.is_empty() && !o.is_empty())
            .collect();
        self
    }
}

/// Shared by [`DisplayPolicy::sanitized`] and [`sanitize_preset_fields`] so
/// a custom preset cannot smuggle a window a direct PUT would refuse.
fn clamp_keep_alive(keep_alive: KeepAlive) -> KeepAlive {
    match keep_alive {
        KeepAlive::Duration { seconds } if seconds > MAX_KEEP_ALIVE_SECS => KeepAlive::Duration {
            seconds: MAX_KEEP_ALIVE_SECS,
        },
        other => other,
    }
}

/// Re-key manual layout pins to canonical slot ids; drop what can never match.
///
/// `layout::arrange` looks up `u32::to_string()`, so `"01"` / `"slot1"` /
/// `"99"` round-trip through GET and then silently no-op. Parse here so
/// `"01"` works and junk is logged at write time. A canonical key wins over
/// a duplicate spelling, independent of `BTreeMap` order.
fn canonical_positions(positions: BTreeMap<String, Position>) -> BTreeMap<String, Position> {
    use std::collections::btree_map::Entry;
    let mut out: BTreeMap<String, Position> = BTreeMap::new();
    for (key, pos) in positions {
        let id = key.parse::<u32>().ok().filter(|id| {
            // Slot table only hands out 1..=MAX_ID; a pin outside cannot exist.
            (1..=MAX_IDENTITY_SLOT).contains(id)
        });
        let Some(id) = id else {
            tracing::warn!(
                key = %key,
                "display layout pin keyed by something that is not an identity slot \
                 (1..={MAX_IDENTITY_SLOT}) — dropping it; it could never have been applied"
            );
            continue;
        };
        let canonical = id.to_string();
        let already_canonical = key == canonical;
        match out.entry(canonical) {
            Entry::Vacant(v) => {
                v.insert(pos);
            }
            Entry::Occupied(mut o) if already_canonical => {
                o.insert(pos);
            }
            Entry::Occupied(_) => {}
        }
    }
    out
}

impl DisplayPolicy {
    /// This policy with a **manual** layout at `positions`. `/display/layout`
    /// uses it so arranging stays orthogonal to every other axis.
    ///
    /// Consumes and returns the WHOLE policy rather than rebuilding one from
    /// [`EffectivePolicy`], so a field this function does not name survives.
    pub fn with_manual_layout(mut self, positions: BTreeMap<String, Position>) -> DisplayPolicy {
        // Expand BEFORE switching to `Custom`: on a named preset the struct's
        // own axes are whatever was last written, and `Custom` is what makes
        // the new layout take effect at all.
        let e = self.effective();
        self.version = CURRENT_VERSION;
        self.preset = Preset::Custom;
        self.keep_alive = e.keep_alive;
        self.topology = e.topology;
        self.mode_conflict = e.mode_conflict;
        self.identity = e.identity;
        self.max_displays = e.max_displays;
        self.layout = Layout {
            mode: LayoutMode::Manual,
            positions,
        };
        self
    }
}

/// Named-preset expansion; `None` for [`Preset::Custom`]. The table is
/// `design/display-management.md` §4.3.
pub fn preset_fields(preset: Preset) -> Option<EffectivePolicy> {
    let base = |keep_alive, topology, mode_conflict, identity, layout_mode| EffectivePolicy {
        keep_alive,
        topology,
        mode_conflict,
        identity,
        layout: Layout {
            mode: layout_mode,
            positions: BTreeMap::new(),
        },
        max_displays: 4,
    };
    Some(match preset {
        Preset::Custom => return None,
        Preset::Default => base(
            KeepAlive::Duration { seconds: 10 },
            Topology::Auto,
            ModeConflict::Separate,
            Identity::PerClient,
            LayoutMode::AutoRow,
        ),
        Preset::GamingRig => base(
            KeepAlive::Forever,
            Topology::Exclusive,
            ModeConflict::Steal,
            Identity::PerClient,
            LayoutMode::AutoRow,
        ),
        Preset::SharedDesktop => base(
            KeepAlive::Off,
            Topology::Extend,
            ModeConflict::Separate,
            Identity::PerClient,
            LayoutMode::AutoRow,
        ),
        Preset::Hotdesk => base(
            KeepAlive::Duration { seconds: 300 },
            Topology::Exclusive,
            ModeConflict::Steal,
            Identity::PerClientMode,
            LayoutMode::AutoRow,
        ),
        Preset::Workstation => base(
            KeepAlive::Duration { seconds: 300 },
            Topology::Exclusive,
            ModeConflict::Separate,
            Identity::PerClient,
            LayoutMode::Manual,
        ),
        Preset::PlayTogether => base(
            KeepAlive::Duration { seconds: 10 },
            Topology::Auto,
            ModeConflict::Join,
            Identity::PerClient,
            LayoutMode::AutoRow,
        ),
    })
}

/// Loaded file (or `None` if absent). Same discipline as
/// `pf_gpu::GpuPrefStore`: private dir, temp-write + atomic rename,
/// in-memory rollback if the disk write fails.
pub struct DisplayPolicyStore {
    path: PathBuf,
    /// `Some` only after a valid file load/write — the gate that lets call
    /// sites override env/default behavior.
    cur: Mutex<Option<DisplayPolicy>>,
    /// Serializes the write: serialize → temp-write → rename → publish to
    /// `cur`. Without it two concurrent PUTs can rename in one order and
    /// publish in the other. Held *around* `cur` so `get` never waits on disk.
    write: Mutex<()>,
    /// A seat host's per-device overlays: the box's, never its own file's.
    box_overlays: Option<BoxOverlays>,
    /// A seat that follows the contract: [`seat_contract`] instead of any stored policy.
    contract: bool,
    /// The door: the owner's host's policy as the supervisor copies it, never a file of its own.
    follows: bool,
}

/// The box's display policy on a seat host. The box console writes it; the seat re-reads the
/// box's file when its mtime moves, so a change made there applies to the seat's next connect.
struct BoxOverlays {
    path: PathBuf,
    /// The file's mtime at the last read, and the policy that was there.
    cache: Mutex<(Option<std::time::SystemTime>, DisplayPolicy)>,
}

impl BoxOverlays {
    /// The box's whole policy: its overlays, and the second-device rule a contract seat takes.
    fn current(&self) -> DisplayPolicy {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let stamp = std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok();
        if stamp != cache.0 {
            match std::fs::read(&self.path) {
                Ok(bytes) => {
                    cache.1 = DisplayPolicyStore::parse(&self.path, &bytes).unwrap_or_default();
                    cache.0 = stamp;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    cache.1 = DisplayPolicy::default();
                    cache.0 = stamp;
                }
                // A failed read is not a policy. Keep the last one read and the old stamp,
                // so the next call tries again instead of serving defaults until the next edit.
                Err(e) => tracing::warn!(path = %self.path.display(), error = %e,
                    "the box's display policy could not be read — keeping the last one read"),
            }
        }
        cache.1.clone()
    }
}

impl DisplayPolicyStore {
    /// Missing file ⇒ unconfigured. Corrupt ⇒ copied to `.json.bad`, then per-axis
    /// salvage. Unreadable ⇒ unconfigured + warn (never fail host startup).
    pub fn load_from(path: PathBuf) -> Self {
        let cur = match std::fs::read(&path) {
            Ok(bytes) => {
                // The next save rewrites the file from memory. A document that does not
                // read back as written is the operator's to recover, so keep its bytes.
                if serde_json::from_slice::<DisplayPolicy>(&bytes).is_err() {
                    copy_aside(&path, "display-settings.json");
                }
                Self::parse(&path, &bytes)
            }
            // Exists-but-unreadable (EACCES, EIO) also runs on defaults, but never silently: the
            // warn says the configured policy is not in force.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                tracing::warn!(path = %path.display(),
                    "display-settings.json exists but could not be read ({e}) — this host is \
                     running on built-in defaults, not on its configured policy");
                None
            }
        };
        DisplayPolicyStore {
            path,
            cur: Mutex::new(cur),
            write: Mutex::new(()),
            box_overlays: None,
            contract: false,
            follows: false,
        }
    }

    /// The door's store: the owner's policy at `copy`, re-read when the supervisor's copy
    /// moves. Nothing here writes it; the door passes every write to the owner's host.
    pub fn following(copy: PathBuf) -> Self {
        DisplayPolicyStore {
            path: copy.clone(),
            cur: Mutex::new(None),
            write: Mutex::new(()),
            box_overlays: Some(BoxOverlays {
                path: copy,
                cache: Mutex::new((None, DisplayPolicy::default())),
            }),
            contract: false,
            follows: true,
        }
    }

    /// Per-device overlays come from `box_file` instead of this store's own file.
    fn with_box_overlays(mut self, box_file: Option<PathBuf>) -> Self {
        self.box_overlays = box_file.map(|path| BoxOverlays {
            path,
            cache: Mutex::new((None, DisplayPolicy::default())),
        });
        self
    }

    fn with_contract(mut self, on: bool) -> Self {
        self.contract = on;
        self
    }

    /// A contract seat's store: its own `file`, and the box's policy at `box_file`.
    #[cfg(test)]
    pub(crate) fn contract_seat(file: PathBuf, box_file: PathBuf) -> Self {
        Self::load_from(file)
            .with_box_overlays(Some(box_file))
            .with_contract(true)
    }

    /// The contract with what follows a device from the box ([`ClientOverlay::seat_part`]). The
    /// box's own second-device rule applies to a device with none. Both read as a paired device
    /// that asked nothing gets them; [`Self::conflict_for`] answers one that asked to take over,
    /// and one a friend invite let in.
    fn contract_policy(&self) -> DisplayPolicy {
        let mut policy = seat_contract();
        if let Some(b) = &self.box_overlays {
            let boxed = b.current();
            let takeover = pf_host_config::seat_defaults::takeover();
            policy.mode_conflict = on_a_seat(boxed.effective().mode_conflict, false, takeover);
            policy.clients = boxed
                .clients
                .into_iter()
                .map(|(fp, o)| (fp, o.seat_part(takeover)))
                .filter(|(_, o)| !o.is_empty())
                .collect();
        }
        policy
    }

    /// What device `fp` gets while another device streams the seat it picked: [`on_a_seat`] for
    /// its own second-device rule on the box, else the box's, under the box's **Allow profile
    /// takeover**. `asked` is its hello's `take_over`. For a device a friend invite let in
    /// ([`crate::CAME_BY_INVITE`]) that setting is off, whatever its rule and its ask. The box's
    /// hosts and a seat's own host give the same answer: each reads the box's policy and its
    /// pairing list.
    pub fn seat_rule(&self, fp: Option<&str>, asked: bool) -> ModeConflict {
        let boxed = match &self.box_overlays {
            Some(b) if self.contract => b.current(),
            _ => self.get(),
        };
        let rule = boxed.effective_for(fp).mode_conflict;
        let invited = (crate::CAME_BY_INVITE.get().zip(fp)).is_some_and(|(by, fp)| by(fp));
        let takeover = !invited && pf_host_config::seat_defaults::takeover();
        on_a_seat(rule, asked, takeover)
    }

    /// The second-device rule admission on this host applies to `fp`: a seat's
    /// ([`Self::seat_rule`]), or on any other host the device's own, where `asked` changes
    /// nothing: that host has a second screen to give.
    pub fn conflict_for(&self, fp: Option<&str>, asked: bool) -> ModeConflict {
        match self.contract {
            true => self.seat_rule(fp, asked),
            false => self.get().effective_for(fp).mode_conflict,
        }
    }

    fn with_box_clients(&self, mut policy: DisplayPolicy) -> DisplayPolicy {
        if let Some(b) = &self.box_overlays {
            policy.clients = b.current().clients;
        }
        policy
    }

    /// Parse with salvage. Split from [`Self::load_from`] so recovery is unit-tested.
    ///
    /// Three layers: (1) strict parse for console-written files; (2) version
    /// check: a future document is announced, not silently treated as ours,
    /// and an older one migrates ([`CURRENT_VERSION`]);
    /// (3) per-axis salvage — a member that fails alone is dropped, the rest
    /// survive; the `clients` and `layout.positions` maps lose only the entry
    /// that fails. Dropping one axis is smaller than reverting the whole file.
    ///
    /// Two things salvage must not do:
    ///
    /// * `preset` is the selector, not an axis. Its default is `Custom`, which
    ///   would hand governance to leftover explicit fields (`exclusive` +
    ///   `forever` + `steal`). An unreadable preset name refuses the file.
    /// * Salvaging *nothing* must not report configured. `configured()` is the
    ///   console-has-configured gate; an empty document has a 10 s keep-alive,
    ///   an unconfigured host none.
    ///   Judge "nothing" on the result (dropped something and landed on what `{}`
    ///   loads as), not surviving keys — serde ignores unknowns, and `version`
    ///   names no axis.
    fn parse(path: &std::path::Path, bytes: &[u8]) -> Option<DisplayPolicy> {
        let mut value: serde_json::Value = match serde_json::from_slice(bytes) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(path = %path.display(),
                    "display-settings.json is not valid JSON ({e}) — this host is running on \
                     built-in defaults, not on its configured policy");
                return None;
            }
        };
        let claimed = value
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(CURRENT_VERSION as u64);
        if claimed > CURRENT_VERSION as u64 {
            tracing::warn!(path = %path.display(), claimed, current = CURRENT_VERSION,
                "display-settings.json claims a schema version this host does not know — reading it \
                 best-effort (unknown axes are ignored); the next write pins it back to the current \
                 version");
        }
        // v1 wrote the monitor PnP disable while it was off by default: turn it on once. An
        // operator who turns it off again writes a v2 file, which stays off.
        if claimed < 2 {
            if let Some(o) = value.as_object_mut() {
                o.insert("pnp_disable_monitors".into(), serde_json::Value::Bool(true));
            }
        }
        match serde_json::from_value::<DisplayPolicy>(value.clone()) {
            Ok(p) => Some(p.sanitized()),
            Err(e) => {
                let mut obj = match value {
                    serde_json::Value::Object(o) => o,
                    _ => {
                        tracing::warn!(path = %path.display(),
                            "display-settings.json is not a JSON object ({e}) — this host is running \
                             on built-in defaults, not on its configured policy");
                        return None;
                    }
                };
                // Probe one member at a time: a one-key document parses iff
                // that value is valid. No hand-maintained field list.
                let probe = |key: &str, member: &serde_json::Value| -> bool {
                    let one = serde_json::Value::Object(
                        std::iter::once((key.to_string(), member.clone())).collect(),
                    );
                    serde_json::from_value::<DisplayPolicy>(one).is_ok()
                };
                // Selector is all-or-nothing (see this function's doc).
                if let Some(preset) = obj.get("preset") {
                    if !probe("preset", preset) {
                        tracing::warn!(path = %path.display(), preset = %preset,
                            "display-settings.json names a preset this host does not know — a \
                             preset selects the other settings, so this host is running on \
                             built-in defaults rather than guess at them");
                        return None;
                    }
                }
                salvage_maps(&mut obj, path);
                let before = obj.len();
                obj.retain(|key, member| {
                    let ok = probe(key.as_str(), &*member);
                    if !ok {
                        tracing::warn!(path = %path.display(), field = %key,
                            "display-settings.json carries an unreadable value for this setting — \
                             falling back to its built-in default and keeping the rest of the policy");
                    }
                    ok
                });
                let dropped = before - obj.len();
                match serde_json::from_value::<DisplayPolicy>(serde_json::Value::Object(obj)) {
                    // Dropped everything → not configured. Test the result,
                    // not the key list (unknown members and `version` survive
                    // without teaching us an axis). `Some` would turn a 10 s
                    // linger on.
                    Ok(p) => {
                        let p = p.sanitized();
                        let nothing = serde_json::from_str::<DisplayPolicy>("{}")
                            .map(DisplayPolicy::sanitized);
                        if dropped > 0 && nothing.is_ok_and(|nothing| nothing == p) {
                            tracing::warn!(path = %path.display(),
                                "display-settings.json had no setting this host could read — this \
                                 host is running on built-in defaults, not on its configured policy");
                            return None;
                        }
                        Some(p)
                    }
                    Err(e) => {
                        tracing::warn!(path = %path.display(),
                            "display-settings.json unreadable even per-setting ({e}) — this host is \
                             running on built-in defaults, not on its configured policy");
                        None
                    }
                }
            }
        }
    }

    /// Stored policy, or [`DisplayPolicy::default`] when unconfigured (mgmt GET). A seat that
    /// follows the contract gets the contract.
    pub fn get(&self) -> DisplayPolicy {
        if self.contract {
            return self.contract_policy();
        }
        if self.follows {
            return self.followed().unwrap_or_default();
        }
        self.with_box_clients(self.cur.lock().unwrap().clone().unwrap_or_default())
    }

    /// The owner's policy the door follows, `None` while the supervisor has no copy.
    fn followed(&self) -> Option<DisplayPolicy> {
        let owner = self.box_overlays.as_ref()?;
        std::fs::metadata(&owner.path).ok()?;
        Some(owner.current())
    }

    /// Console-configured policy, or `None` if no file. `None` ⇒ leave
    /// historical env/default behavior, which is what a contract seat keeps for linger and
    /// topology. A seat's identity comes from [`Self::identity_for`].
    pub fn configured(&self) -> Option<DisplayPolicy> {
        if self.contract {
            return None;
        }
        if self.follows {
            return self.followed();
        }
        let policy = self.cur.lock().unwrap().clone()?;
        Some(self.with_box_clients(policy))
    }

    /// A requested mode clamped to this device's cap, else on a contract seat to the box's
    /// highest mode per seat (`seat_max_mode`).
    pub fn cap_mode(&self, fp: Option<&str>, want: (u32, u32, u32)) -> (u32, u32, u32) {
        let seat_cap = self
            .contract
            .then(pf_host_config::seat_defaults::current)
            .flatten()
            .and_then(|d| d.max_mode);
        self.get().cap_mode_or(fp, want, seat_cap.as_deref())
    }

    pub fn configured_effective(&self) -> Option<EffectivePolicy> {
        self.configured().map(|p| p.effective())
    }

    /// The display identity for device `fp`: its own overlay's identity, else the configured
    /// policy's identity. A contract seat takes only the device's own identity from the box
    /// ([`IDENTITY_FOLLOWS_A_SEAT`]), never the box's host-wide one. `None` is the default,
    /// per device.
    pub fn identity_for(&self, fp: Option<&str>) -> Option<Identity> {
        if self.contract {
            if !IDENTITY_FOLLOWS_A_SEAT {
                return None;
            }
            return self
                .contract_policy()
                .overlay_for(fp)
                .and_then(|o| o.identity);
        }
        self.configured().map(|p| p.effective_for(fp).identity)
    }

    /// Linger once the last session leaves the display of device `fp`: this store's
    /// `keep_alive`, else `PUNKTFUNK_MONITOR_LINGER_MS`, else teardown at once. The env read
    /// takes the lock: a release runs beside another session's setup.
    pub fn linger(&self, fp: Option<&str>) -> Linger {
        let env_ms = crate::with_env_lock(|| std::env::var("PUNKTFUNK_MONITOR_LINGER_MS").ok());
        resolve_linger(self.configured().as_ref(), fp, env_ms.as_deref())
    }

    pub fn ddc_power_off(&self) -> bool {
        self.get().ddc_power_off
    }

    /// PnP-disable the monitors the isolate switched off. Default on;
    /// `PUNKTFUNK_STANDBY_SINK_KEEP` vetoes it with every other PnP disable.
    pub fn pnp_disable_monitors(&self) -> bool {
        self.get().pnp_disable_monitors && self.standby_sink_neutralise()
    }

    pub fn edid_lock(&self) -> bool {
        self.get().edid_lock
    }

    /// Host default for a launch's workspace ([`DisplayPolicy::launch_workspace`]).
    pub fn launch_workspace(&self) -> WorkspacePlacement {
        self.get().launch_workspace
    }

    /// Neutralise connected-but-inactive external sinks for the stream.
    /// Default on ([`standby_sink_neutralise`]). Monitors the isolate switched
    /// off are [`Self::pnp_disable_monitors`]'s, not this one's.
    pub fn standby_sink_neutralise(&self) -> bool {
        standby_sink_neutralise(std::env::var("PUNKTFUNK_STANDBY_SINK_KEEP").ok().as_deref())
    }

    /// Persist + adopt. Memory changes only after the disk write; the
    /// whole transaction holds [`Self::write`].
    pub fn set(&self, policy: DisplayPolicy) -> Result<()> {
        self.refuse_on_contract()?;
        let _tx = self.write.lock().unwrap_or_else(|e| e.into_inner());
        self.store(policy)
    }

    /// `edit` the stored policy and persist it, the read inside the same
    /// transaction: a writer that read, edited and then [`Self::set`] lost
    /// whatever another writer saved in between. `edit` returning `false`
    /// writes nothing; so does the result.
    pub fn update(&self, edit: impl FnOnce(&mut DisplayPolicy) -> bool) -> Result<bool> {
        self.refuse_on_contract()?;
        let _tx = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let mut policy = self.get();
        if !edit(&mut policy) {
            return Ok(false);
        }
        self.store(policy)?;
        Ok(true)
    }

    /// Whether this store follows the seat contract, which nothing here can change.
    pub fn follows_contract(&self) -> bool {
        self.contract
    }

    fn refuse_on_contract(&self) -> Result<()> {
        if self.contract {
            anyhow::bail!("a seat's display follows the seat contract");
        }
        if self.follows {
            anyhow::bail!("the door's display policy is the owner's host's");
        }
        Ok(())
    }

    /// The write under [`Self::write`], which the caller holds.
    fn store(&self, policy: DisplayPolicy) -> Result<()> {
        let mut policy = policy.sanitized();
        // A seat's own file never carries the box's overlays it reads.
        if self.box_overlays.is_some() {
            policy.clients.clear();
        }
        pf_paths::replace_secret_file(&self.path, &serde_json::to_vec_pretty(&policy)?)?;
        *self.cur.lock().unwrap() = Some(policy);
        crate::tell_screen_news();
        Ok(())
    }
}

/// Whether a device's own display identity follows it onto a seat. A Windows seat's one display
/// keeps the seat's fixed slot, so its identity would only change the scale's key.
pub const IDENTITY_FOLLOWS_A_SEAT: bool = !cfg!(windows);

/// Process-wide store, loaded once. Same global-accessor shape as
/// `pf_gpu::prefs`: display setup sits deep in capture/vdisplay with no
/// app state threaded through.
pub fn prefs() -> &'static DisplayPolicyStore {
    static STORE: OnceLock<DisplayPolicyStore> = OnceLock::new();
    STORE.get_or_init(|| {
        if pf_paths::seat::role().is_door() {
            if let Some(dir) = pf_paths::seat::box_library_dir() {
                return DisplayPolicyStore::following(dir.join("display-settings.json"));
            }
        }
        let role = pf_paths::seat::role();
        DisplayPolicyStore::load_from(pf_paths::config_dir().join("display-settings.json"))
            .with_box_overlays(box_overlays_file(role, pf_paths::seat::trust_dir()))
            .with_contract(role.follows_contract())
    })
}

/// Where a host reads the box's per-device overlays from: a contract seat, its trust copy. The
/// owner's host keeps them in its own file, which is the box's, so it writes them too.
fn box_overlays_file(role: pf_paths::seat::HostRole, trust: Option<PathBuf>) -> Option<PathBuf> {
    role.follows_contract()
        .then_some(trust?)
        .map(|dir| dir.join("display-settings.json"))
}

/// What a device whose rule is `rule` gets on a seat another device streams: `Join`, `Steal`
/// (the other device's stream ends) or `Reject`, never `Separate`. A seat has one screen, so
/// `Separate` has none to give: that device takes the seat over once its app `asked` the person,
/// and is refused otherwise. With `takeover` off, by the box's **Allow profile takeover** or for a
/// device a friend invite let in, nobody's stream ends. The door decides by this before it
/// redirects, a seat's host for a direct dial.
pub fn on_a_seat(rule: ModeConflict, asked: bool, takeover: bool) -> ModeConflict {
    match rule {
        ModeConflict::Join => ModeConflict::Join,
        ModeConflict::Steal if takeover => ModeConflict::Steal,
        ModeConflict::Separate if takeover && asked => ModeConflict::Steal,
        ModeConflict::Separate | ModeConflict::Steal | ModeConflict::Reject => ModeConflict::Reject,
    }
}

/// A seat's desktop (`design/web-console-structure-2026-10.md` §2.1): one virtual screen, the
/// seat's own. It never mirrors, keeps lit or powers off a real monitor, and never routes a game
/// to a session of its own. A second device shares the occupant's screen, takes it over or is
/// refused, by the box's rule for it ([`on_a_seat`]). Linger, topology and the box's
/// host-wide identity stay at the unconfigured host's defaults ([`DisplayPolicyStore::configured`]
/// is `None`); a device's own identity still follows it onto a seat ([`IDENTITY_FOLLOWS_A_SEAT`]).
pub fn seat_contract() -> DisplayPolicy {
    DisplayPolicy {
        mode_conflict: ModeConflict::Join,
        game_session: GameSession::Auto,
        ddc_power_off: false,
        pnp_disable_monitors: false,
        edid_lock: false,
        screen: None,
        capture_monitor: None,
        keep_monitors: Vec::new(),
        ..DisplayPolicy::default()
    }
}

/// Operator-named bundle of the six axes plus game-session, stored in
/// `<config>/display-presets.json`. Applying one writes a `Custom`
/// [`DisplayPolicy`] via `PUT /display/settings`. Editing the catalog never
/// mutates the running policy; re-apply to adopt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CustomPreset {
    /// Host-assigned, stable for the life of the entry.
    pub id: String,
    pub name: String,
    pub fields: EffectivePolicy,
    /// Unlike a built-in preset, applying a custom preset sets this axis.
    #[serde(default)]
    pub game_session: GameSession,
}

/// Create/replace body. No `id` — the host owns it.
#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct CustomPresetInput {
    pub name: String,
    pub fields: EffectivePolicy,
    #[serde(default)]
    pub game_session: GameSession,
}

fn custom_presets_path() -> PathBuf {
    pf_paths::config_dir().join("display-presets.json")
}

/// Same bounds as [`DisplayPolicy::sanitized`], so a later apply cannot
/// smuggle an out-of-range window past the direct PUT.
fn sanitize_preset_fields(mut fields: EffectivePolicy) -> EffectivePolicy {
    fields.max_displays = fields.max_displays.clamp(1, 16);
    fields.keep_alive = clamp_keep_alive(fields.keep_alive);
    fields.layout.positions = canonical_positions(std::mem::take(&mut fields.layout.positions));
    fields
}

/// Recovered entries plus whether anything was lost. CRUD checks `lossy`
/// before overwrite so a save that would drop entries preserves the original.
struct CatalogRead {
    presets: Vec<CustomPreset>,
    lossy: bool,
}

/// Lenient catalog-read shape: every axis defaulted.
///
/// Persist needs this (older entries, hand-dropped keys). The mgmt API
/// must stay strict: `#[serde(default)]` on [`EffectivePolicy`] would turn
/// `{"name":"Kiosk","fields":{}}` into a 201. Private, `Deserialize`-only,
/// reached only from [`parse_catalog`]. Gain a field when
/// [`EffectivePolicy`] does; the `From` is exhaustive so a forgotten axis
/// is a compile error.
#[derive(Deserialize)]
struct StoredEffectivePolicy {
    #[serde(default = "saved_keep_alive")]
    keep_alive: KeepAlive,
    #[serde(default)]
    topology: Topology,
    #[serde(default)]
    mode_conflict: ModeConflict,
    #[serde(default)]
    identity: Identity,
    #[serde(default)]
    layout: Layout,
    #[serde(default = "default_max_displays")]
    max_displays: u32,
}

impl From<StoredEffectivePolicy> for EffectivePolicy {
    fn from(s: StoredEffectivePolicy) -> Self {
        let StoredEffectivePolicy {
            keep_alive,
            topology,
            mode_conflict,
            identity,
            layout,
            max_displays,
        } = s;
        EffectivePolicy {
            keep_alive,
            topology,
            mode_conflict,
            identity,
            layout,
            max_displays,
        }
    }
}

/// Lenient catalog-read shape. `id`/`name` stay required — without them
/// it is not a preset; the entry-wise skip keeps the rest.
#[derive(Deserialize)]
struct StoredCustomPreset {
    id: String,
    name: String,
    fields: StoredEffectivePolicy,
    #[serde(default)]
    game_session: GameSession,
}

impl From<StoredCustomPreset> for CustomPreset {
    fn from(s: StoredCustomPreset) -> Self {
        CustomPreset {
            id: s.id,
            name: s.name,
            fields: s.fields.into(),
            game_session: s.game_session,
        }
    }
}

/// Copy `path` to `<path>.bad` before a rewrite can lose it. Copy, not rename: the live path
/// keeps serving. Best-effort — failing to preserve must not fail the operator's load or write.
fn copy_aside(path: &std::path::Path, what: &str) {
    let bad = path.with_extension("json.bad");
    match std::fs::copy(path, &bad) {
        Ok(_) => tracing::warn!(path = %bad.display(),
            "{what} did not read back as written; the original was copied aside before this \
             host rewrites it"),
        Err(e) => tracing::warn!(error = %e, path = %bad.display(),
            "unreadable {what} not preserved before the rewrite"),
    }
}

/// The map members of a settings document, salvaged entry by entry before the axis probe:
/// one device's or one pin's bad value must not empty every other's. An unknown layout
/// mode falls to its default; its pins stay.
fn salvage_maps(obj: &mut serde_json::Map<String, serde_json::Value>, path: &std::path::Path) {
    salvage_entries(obj, path, "clients", |v| {
        serde_json::from_value::<ClientOverlay>(v.clone()).is_ok()
    });
    let Some(layout) = obj
        .get_mut("layout")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    if layout
        .get("mode")
        .is_some_and(|m| serde_json::from_value::<LayoutMode>(m.clone()).is_err())
    {
        tracing::warn!(path = %path.display(),
            "display-settings.json carries an unreadable layout mode — falling back to \
             auto-row and keeping the pins");
        layout.remove("mode");
    }
    salvage_entries(layout, path, "positions", |v| {
        serde_json::from_value::<Position>(v.clone()).is_ok()
    });
}

/// Drop the unreadable entries of the map at `key` and keep the rest. `keep` is the
/// per-entry parse. A missing or non-map member is left for the axis probe.
fn salvage_entries(
    obj: &mut serde_json::Map<String, serde_json::Value>,
    path: &std::path::Path,
    key: &str,
    keep: impl Fn(&serde_json::Value) -> bool,
) {
    let Some(entries) = obj.get_mut(key).and_then(serde_json::Value::as_object_mut) else {
        return;
    };
    entries.retain(|name, v| {
        let ok = keep(v);
        if !ok {
            tracing::warn!(path = %path.display(), field = %key, entry = %name,
                "display-settings.json carries an unreadable entry here — dropping just this \
                 one and keeping the rest");
        }
        ok
    });
}

/// Parse **entry-wise**. Pure so recovery is unit-tested.
///
/// Whole-document `from_slice::<Vec<CustomPreset>>` would let one bad entry
/// empty the catalog, and the next create would rename that empty vector over
/// the file. A bad entry costs itself; `lossy` tells the caller the disk
/// still holds more than we understood.
fn parse_catalog(bytes: &[u8]) -> CatalogRead {
    let entries: Vec<serde_json::Value> = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e,
                "display-presets.json is not a JSON array of presets — ignoring the custom-preset \
                 catalog; it is preserved as display-presets.json.bad if anything overwrites it");
            return CatalogRead {
                presets: Vec::new(),
                lossy: true,
            };
        }
    };
    let mut presets = Vec::with_capacity(entries.len());
    let mut lossy = false;
    for (i, entry) in entries.into_iter().enumerate() {
        // Keep id/name for the log even when the body is unreadable —
        // "entry 3" is useless next to a console list of names.
        let named = entry
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("<unnamed>")
            .to_string();
        match serde_json::from_value::<StoredCustomPreset>(entry) {
            Ok(p) => {
                let mut p = CustomPreset::from(p);
                p.fields = sanitize_preset_fields(p.fields);
                presets.push(p);
            }
            Err(e) => {
                lossy = true;
                tracing::warn!(index = i, name = %named, error = %e,
                    "display-presets.json entry is unreadable — skipping just this preset, the rest \
                     of the catalog is kept");
            }
        }
    }
    CatalogRead { presets, lossy }
}

/// `Ok` for absent (empty) and for readable-possibly-lossy. `Err` only when
/// the file exists and the OS refused it — writing back what we could read
/// (nothing) would erase an unreachable catalog.
fn read_catalog() -> Result<CatalogRead> {
    match std::fs::read(custom_presets_path()) {
        Ok(bytes) => Ok(parse_catalog(&bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(CatalogRead {
            presets: Vec::new(),
            lossy: false,
        }),
        Err(e) => Err(e.into()),
    }
}

/// [`copy_aside`] for `display-presets.json` before a non-round-trip save.
fn quarantine_catalog() {
    copy_aside(&custom_presets_path(), "the custom-preset catalog");
}

/// Serializes catalog read → mutate → save. Without it concurrent add +
/// delete each write back what they loaded and one edit vanishes.
static CATALOG_LOCK: Mutex<()> = Mutex::new(());

/// Persist the catalog ([`pf_paths::replace_secret_file`]). Callers hold [`CATALOG_LOCK`].
fn save_custom_presets(presets: &[CustomPreset]) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(presets)?;
    pf_paths::replace_secret_file(&custom_presets_path(), &bytes)?;
    Ok(())
}

/// Load saved custom presets. Absent/unreadable ⇒ empty, non-fatal; the
/// file is left untouched.
pub fn load_custom_presets() -> Vec<CustomPreset> {
    match read_catalog() {
        Ok(c) => c.presets,
        Err(e) => {
            tracing::warn!(error = %e,
                "display-presets.json exists but could not be read — the console will show no custom \
                 presets; the file itself is untouched");
            Vec::new()
        }
    }
}

/// Neutralise a connected-but-inactive external sink while streaming,
/// unless `PUNKTFUNK_STANDBY_SINK_KEEP` is set (any value but `0`/`off`/empty).
///
/// Default-on: standby HPD/DDC on an unused TV stalls the virtual head.
/// Operator displays are out of scope — this selector only sees external
/// physicals in no topology (`monitor_devnode::disable_connected_inactive`).
pub fn standby_sink_neutralise(opt_out: Option<&str>) -> bool {
    !matches!(opt_out, Some(v) if !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("off"))
}

/// 12 hex chars from name + wall-clock nanos + `nonce` (host `library`
/// custom-entry scheme). Name+nanos is not unique: two creates in one tick
/// hash identically, then `update_custom_preset` edits whichever landed first.
fn preset_id(name: &str, nanos: u128, nonce: u64) -> String {
    hex::encode(&Sha256::digest(format!("{name}:{nanos}:{nonce}").as_bytes())[..6])
}

/// First id not already in `presets`, re-rolling nonce against one clock
/// read. 48 bits is collision-free only if something checks; re-reading
/// the clock per attempt is untestable luck.
fn free_preset_id_at(presets: &[CustomPreset], name: &str, nanos: u128) -> String {
    (0u64..)
        .map(|nonce| preset_id(name, nanos, nonce))
        .find(|id| presets.iter().all(|p| &p.id != id))
        .expect("the nonce space is unbounded, so some id is always free")
}

fn free_preset_id(presets: &[CustomPreset], name: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    free_preset_id_at(presets, name, nanos)
}

pub fn add_custom_preset(input: CustomPresetInput) -> Result<CustomPreset> {
    let _tx = CATALOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let catalog = read_catalog()?;
    let mut presets = catalog.presets;
    let preset = CustomPreset {
        id: free_preset_id(&presets, &input.name),
        name: input.name,
        fields: sanitize_preset_fields(input.fields),
        game_session: input.game_session,
    };
    presets.push(preset.clone());
    if catalog.lossy {
        quarantine_catalog();
    }
    save_custom_presets(&presets)?;
    Ok(preset)
}

/// Replace fields; id preserved. `None` ⇒ no such id.
pub fn update_custom_preset(id: &str, input: CustomPresetInput) -> Result<Option<CustomPreset>> {
    let _tx = CATALOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let catalog = read_catalog()?;
    let mut presets = catalog.presets;
    let Some(slot) = presets.iter_mut().find(|p| p.id == id) else {
        return Ok(None);
    };
    slot.name = input.name;
    slot.fields = sanitize_preset_fields(input.fields);
    slot.game_session = input.game_session;
    let updated = slot.clone();
    if catalog.lossy {
        quarantine_catalog();
    }
    save_custom_presets(&presets)?;
    Ok(Some(updated))
}

/// Delete. `false` ⇒ no such id.
pub fn delete_custom_preset(id: &str) -> Result<bool> {
    let _tx = CATALOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let catalog = read_catalog()?;
    let mut presets = catalog.presets;
    let before = presets.len();
    presets.retain(|p| p.id != id);
    if presets.len() == before {
        return Ok(false);
    }
    if catalog.lossy {
        quarantine_catalog();
    }
    save_custom_presets(&presets)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A contract seat reads the box's overlays from its trust copy; the owner's host writes
    /// its own, which become the box's.
    #[test]
    fn only_a_contract_seat_takes_its_overlays_from_the_trust_copy() {
        use pf_paths::seat::{HostRole, SeatRole};
        let trust = Some(PathBuf::from("/trust"));
        assert_eq!(
            box_overlays_file(HostRole::Seat(SeatRole::Contract), trust.clone()),
            Some(PathBuf::from("/trust/display-settings.json"))
        );
        for role in [
            HostRole::Seat(SeatRole::Owner),
            HostRole::Seat(SeatRole::OwnerHeadless),
            HostRole::Plain,
        ] {
            assert_eq!(box_overlays_file(role, trust.clone()), None, "{role:?}");
        }
    }

    #[test]
    fn custom_preset_serde_roundtrips_and_defaults_game_session() {
        let preset = CustomPreset {
            id: "abc123".into(),
            name: "My Rig".into(),
            fields: preset_fields(Preset::GamingRig).unwrap(),
            game_session: GameSession::Dedicated,
        };
        let json = serde_json::to_string(&preset).unwrap();
        assert_eq!(serde_json::from_str::<CustomPreset>(&json).unwrap(), preset);

        // Catalog written before `game_session` still loads (defaults to `Dedicated`).
        let legacy: CustomPreset = serde_json::from_value(serde_json::json!({
            "id": "x",
            "name": "Legacy",
            "fields": serde_json::to_value(preset_fields(Preset::Default).unwrap()).unwrap(),
        }))
        .unwrap();
        assert_eq!(legacy.game_session, GameSession::Dedicated);
    }

    #[test]
    fn sanitize_preset_fields_clamps_max_displays() {
        let mut f = preset_fields(Preset::Default).unwrap();
        f.max_displays = 999;
        assert_eq!(sanitize_preset_fields(f.clone()).max_displays, 16);
        f.max_displays = 0;
        assert_eq!(sanitize_preset_fields(f).max_displays, 1);
    }

    #[test]
    fn keep_alive_serializes_tagged_on_mode() {
        assert_eq!(
            serde_json::to_value(KeepAlive::Duration { seconds: 300 }).unwrap(),
            serde_json::json!({ "mode": "duration", "seconds": 300 })
        );
        assert_eq!(
            serde_json::to_value(KeepAlive::Off).unwrap(),
            serde_json::json!({ "mode": "off" })
        );
        assert_eq!(
            serde_json::to_value(KeepAlive::Forever).unwrap(),
            serde_json::json!({ "mode": "forever" })
        );
        for k in [
            KeepAlive::Off,
            KeepAlive::Duration { seconds: 42 },
            KeepAlive::Forever,
        ] {
            let s = serde_json::to_string(&k).unwrap();
            assert_eq!(serde_json::from_str::<KeepAlive>(&s).unwrap(), k);
        }
    }

    #[test]
    fn keep_alive_linger_resolution() {
        assert_eq!(KeepAlive::Off.linger(), Linger::Immediate);
        assert_eq!(
            KeepAlive::Duration { seconds: 30 }.linger(),
            Linger::For(Duration::from_secs(30))
        );
        assert_eq!(KeepAlive::Forever.linger(), Linger::Forever);
    }

    /// The device overlay decides its own linger; everyone else follows the host,
    /// and a configured host outranks the env knob.
    #[test]
    fn a_device_overlay_decides_its_own_linger() {
        let mut p = DisplayPolicy {
            keep_alive: KeepAlive::Off,
            ..DisplayPolicy::default()
        };
        p.clients.insert(
            "aa11".into(),
            ClientOverlay {
                keep_alive: Some(KeepAlive::Forever),
                ..ClientOverlay::default()
            },
        );
        assert_eq!(
            resolve_linger(Some(&p), Some("aa11"), None),
            Linger::Forever
        );
        assert_eq!(
            resolve_linger(Some(&p), Some("bb22"), Some("60000")),
            Linger::Immediate
        );
        assert_eq!(resolve_linger(Some(&p), None, None), Linger::Immediate);
    }

    /// A knob that does not parse is unset, not zero: zero would be a linger of its own.
    #[test]
    fn an_unconfigured_host_tears_down_at_once_unless_the_env_knob_says() {
        assert_eq!(resolve_linger(None, None, None), Linger::Immediate);
        assert_eq!(
            resolve_linger(None, Some("aa11"), Some("250")),
            Linger::For(Duration::from_millis(250))
        );
        assert_eq!(
            resolve_linger(None, None, Some("0")),
            Linger::For(Duration::ZERO)
        );
        assert_eq!(resolve_linger(None, None, Some("soon")), Linger::Immediate);
    }

    /// A host with nothing saved tears a display down at once, and its policy says so. The
    /// `default` preset is the one that keeps it 10 s.
    #[test]
    fn the_default_policy_keeps_no_display() {
        let e = DisplayPolicy::default().effective();
        assert_eq!(e.keep_alive, KeepAlive::Off);
        assert_eq!(e.topology, Topology::Auto);
        assert_eq!(e.mode_conflict, ModeConflict::Separate);
        assert_eq!(e.identity, Identity::PerClient);
        assert_eq!(e.layout.mode, LayoutMode::AutoRow);
        assert_eq!(
            preset_fields(Preset::Default).unwrap().keep_alive,
            KeepAlive::Duration { seconds: 10 }
        );
    }

    /// Nothing saved: the store reports teardown at once, and saving some other answer writes
    /// no keep-alive. A saved file that names none keeps its 10 s.
    #[test]
    fn a_first_save_writes_no_keep_alive() {
        let dir = std::env::temp_dir().join(format!("pf-disp-first-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("display-settings.json");
        let _ = std::fs::remove_file(&path);

        let store = DisplayPolicyStore::load_from(path.clone());
        assert_eq!(store.get().effective().keep_alive, KeepAlive::Off);
        assert!(store
            .update(|p| {
                p.max_displays = 2;
                true
            })
            .unwrap());
        let reopened = DisplayPolicyStore::load_from(path.clone());
        assert_eq!(reopened.configured().unwrap().keep_alive, KeepAlive::Off);

        std::fs::write(&path, br#"{ "capture_monitor": "DP-2" }"#).unwrap();
        let reopened = DisplayPolicyStore::load_from(path.clone());
        assert_eq!(
            reopened.configured_effective().unwrap().keep_alive,
            KeepAlive::Duration { seconds: 10 }
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn custom_uses_explicit_fields_presets_override_them() {
        let p = DisplayPolicy {
            preset: Preset::Custom,
            keep_alive: KeepAlive::Off,
            topology: Topology::Extend,
            ..DisplayPolicy::default()
        };
        assert_eq!(p.effective().keep_alive, KeepAlive::Off);
        assert_eq!(p.effective().topology, Topology::Extend);

        let p = DisplayPolicy {
            preset: Preset::GamingRig,
            keep_alive: KeepAlive::Off,
            topology: Topology::Extend,
            ..DisplayPolicy::default()
        };
        let e = p.effective();
        assert_eq!(e.keep_alive, KeepAlive::Forever);
        assert_eq!(e.topology, Topology::Exclusive);
        assert_eq!(e.mode_conflict, ModeConflict::Steal);
    }

    #[test]
    fn workstation_preset_keeps_manual_layout_positions() {
        let mut positions = BTreeMap::new();
        positions.insert("1".to_string(), Position { x: 2560, y: 0 });
        let p = DisplayPolicy {
            preset: Preset::Workstation,
            layout: Layout {
                mode: LayoutMode::AutoRow, // workstation forces Manual regardless
                positions,
            },
            ..DisplayPolicy::default()
        };
        let e = p.effective();
        assert_eq!(e.layout.mode, LayoutMode::Manual);
        assert_eq!(
            e.layout.positions.get("1"),
            Some(&Position { x: 2560, y: 0 })
        );
    }

    #[test]
    fn every_preset_expands() {
        for preset in [
            Preset::Default,
            Preset::GamingRig,
            Preset::SharedDesktop,
            Preset::Hotdesk,
            Preset::Workstation,
            Preset::PlayTogether,
        ] {
            assert!(preset_fields(preset).is_some(), "{preset:?} must expand");
        }
        assert!(preset_fields(Preset::Custom).is_none());
        // One person's next device must not be turned away by their last one.
        let hotdesk = preset_fields(Preset::Hotdesk).unwrap();
        assert_eq!(hotdesk.mode_conflict, ModeConflict::Steal);
    }

    #[test]
    fn sanitize_clamps_max_displays_and_pins_version() {
        let p = DisplayPolicy {
            version: 99,
            max_displays: 0,
            ..DisplayPolicy::default()
        }
        .sanitized();
        assert_eq!(p.version, CURRENT_VERSION);
        assert_eq!(p.max_displays, 1);
        let p = DisplayPolicy {
            max_displays: 999,
            ..DisplayPolicy::default()
        }
        .sanitized();
        assert_eq!(p.max_displays, 16);
    }

    #[test]
    fn with_manual_layout_preserves_behavior_and_sets_positions() {
        let stored = DisplayPolicy {
            preset: Preset::Workstation,
            game_session: GameSession::Dedicated,
            ddc_power_off: true,
            pnp_disable_monitors: true,
            edid_lock: true,
            capture_monitor: Some("DP-2".into()),
            ..DisplayPolicy::default()
        };
        let eff = stored.effective();
        let mut positions = BTreeMap::new();
        positions.insert("1".to_string(), Position { x: 0, y: 0 });
        positions.insert("7".to_string(), Position { x: 2560, y: 0 });
        let p = stored.with_manual_layout(positions);
        // Arranging must not clear orthogonal pins (game-session, capture, …).
        assert_eq!(p.game_session, GameSession::Dedicated);
        assert!(p.ddc_power_off);
        assert!(p.pnp_disable_monitors);
        assert!(p.edid_lock);
        assert_eq!(p.capture_monitor.as_deref(), Some("DP-2"));
        assert_eq!(p.preset, Preset::Custom);
        assert_eq!(p.keep_alive, eff.keep_alive);
        assert_eq!(p.topology, eff.topology);
        assert_eq!(p.mode_conflict, eff.mode_conflict);
        assert_eq!(p.identity, eff.identity);
        assert_eq!(p.max_displays, eff.max_displays);
        let e2 = p.effective();
        assert_eq!(e2.layout.mode, LayoutMode::Manual);
        let want = Position { x: 2560, y: 0 };
        assert_eq!(e2.layout.positions.get("7"), Some(&want));
    }

    /// File contract, not PUT. Older hosts' documents load with missing
    /// axes at defaults. The PUT keeps the keys it omits by merging in the
    /// mgmt handler (`a_host_wide_put_keeps_every_key_it_omits`).
    #[test]
    fn serde_defaults_fill_a_partial_document() {
        let p: DisplayPolicy =
            serde_json::from_str(r#"{ "preset": "custom", "max_displays": 2 }"#).unwrap();
        assert_eq!(p.max_displays, 2);
        assert_eq!(p.keep_alive, KeepAlive::Duration { seconds: 10 });
        assert_eq!(p.topology, Topology::Auto);
        assert_eq!(p.version, 1);
        // Files from before these axes: DDC off, monitor PnP disable on.
        assert!(!p.ddc_power_off);
        assert!(p.pnp_disable_monitors);
    }

    /// A v1 file stored the monitor PnP disable off by default; loading turns it on once.
    /// A v2 file that says off stays off.
    #[test]
    fn v1_file_migrates_pnp_disable_on() {
        let path = std::path::Path::new("display-settings.json");
        let v1 = br#"{ "version": 1, "preset": "custom", "pnp_disable_monitors": false }"#;
        let p = DisplayPolicyStore::parse(path, v1).unwrap();
        assert!(p.pnp_disable_monitors);
        assert_eq!(p.version, CURRENT_VERSION);
        let v2 = br#"{ "version": 2, "preset": "custom", "pnp_disable_monitors": false }"#;
        assert!(
            !DisplayPolicyStore::parse(path, v2)
                .unwrap()
                .pnp_disable_monitors
        );
    }

    /// A seat's lookups see the box's device overlays; its own file never stores them.
    #[test]
    fn a_seat_takes_the_box_overlays_and_keeps_them_out_of_its_own_file() {
        let dir = std::env::temp_dir().join(format!("pf-disp-seat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let box_file = dir.join("box.json");
        let mut boxed = DisplayPolicy::default();
        boxed.clients.insert(
            "aa".into(),
            ClientOverlay {
                mode_conflict: Some(ModeConflict::Join),
                ..ClientOverlay::default()
            },
        );
        std::fs::write(&box_file, serde_json::to_vec(&boxed).unwrap()).unwrap();

        let own = dir.join("seat.json");
        let seat = DisplayPolicyStore::load_from(own.clone()).with_box_overlays(Some(box_file));
        // Unconfigured, the seat still answers the box's overlay: admission reads `get()`.
        assert!(seat.configured().is_none());
        assert_eq!(
            seat.get().effective_for(Some("aa")).mode_conflict,
            ModeConflict::Join
        );
        seat.set(DisplayPolicy::default()).unwrap();
        assert!(seat.configured().unwrap().overlay_for(Some("aa")).is_some());
        let stored: DisplayPolicy = serde_json::from_slice(&std::fs::read(&own).unwrap()).unwrap();
        assert!(
            stored.clients.is_empty(),
            "the box's overlays stay the box's"
        );
    }

    /// A device shares a monitor while its row joins the desk and it joins live streams. The
    /// flag alone keeps a row, and stays off a seat, which has no desk.
    #[test]
    fn a_device_shares_a_monitor_only_by_its_own_row() {
        let row = |joins_desk, mode_conflict| ClientOverlay {
            joins_desk,
            mode_conflict,
            ..ClientOverlay::default()
        };
        let (join, separate) = (Some(ModeConflict::Join), Some(ModeConflict::Separate));
        for (row, joins, shares) in [
            (row(Some(true), join), true, true),
            (row(Some(true), separate), true, false),
            (row(Some(false), join), false, false),
            (row(None, join), false, false),
        ] {
            let mut p = DisplayPolicy::default();
            p.clients.insert("aa".into(), row.clone());
            let reads = (p.joins_desk(Some("aa")), p.shares_monitor(Some("aa")));
            assert_eq!(reads, (joins, shares), "{row:?}");
            assert!(!p.joins_desk(Some("bb")) && !p.joins_desk(None));
            assert_eq!(row.seat_part(true).joins_desk, None);
        }
        let flag = row(Some(true), None);
        assert!(!flag.is_empty());
        let stored = serde_json::to_value(&flag).unwrap();
        assert_eq!(stored, serde_json::json!({ "joins_desk": true }));
    }

    /// A contract seat never reads its own file, takes only a device's cap, scale, identity and
    /// second-device rule from the box, refuses every write, and stays unconfigured for linger
    /// and topology.
    #[test]
    fn a_contract_seat_ignores_its_file_and_the_owners_policy() {
        let dir = std::env::temp_dir().join(format!("pf-disp-contract-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let box_file = dir.join("box.json");
        let mut boxed = DisplayPolicy::default();
        boxed.clients.insert(
            "aa".into(),
            ClientOverlay {
                capture_monitor: Some("DP-1".into()),
                topology: Some(Topology::Exclusive),
                max_mode: Some("1920x1080@60".into()),
                ..ClientOverlay::default()
            },
        );
        std::fs::write(&box_file, serde_json::to_vec(&boxed).unwrap()).unwrap();
        let own = dir.join("seat.json");
        let leftover = DisplayPolicy {
            capture_monitor: Some("HDMI-1".into()),
            ddc_power_off: true,
            ..DisplayPolicy::default()
        };
        std::fs::write(&own, serde_json::to_vec(&leftover).unwrap()).unwrap();

        let seat = DisplayPolicyStore::load_from(own)
            .with_box_overlays(Some(box_file))
            .with_contract(true);
        let p = seat.get();
        assert_eq!(p.screen_for(Some("aa"), true), None);
        assert!(!p.ddc_power_off && !p.pnp_disable_monitors && p.keep_monitors.is_empty());
        // The box gives "aa" its own screen, which a seat has none of.
        assert_eq!(
            p.effective_for(Some("aa")).mode_conflict,
            ModeConflict::Reject
        );
        assert_eq!(p.cap_mode(Some("aa"), (3840, 2160, 120)), (1920, 1080, 60));
        assert!(seat.configured().is_none());
        assert!(seat.set(DisplayPolicy::default()).is_err());
        assert!(seat.update(|_| true).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A seat takes each device's own identity from the box, while ignoring the box's host-wide
    /// identity (and preset) so devices without an override keep the seat's default. A Windows
    /// seat keeps its default for every device ([`IDENTITY_FOLLOWS_A_SEAT`]).
    #[test]
    fn a_contract_seat_takes_a_device_s_identity() {
        let dir = std::env::temp_dir().join(format!("pf-disp-identity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let box_file = dir.join("box.json");
        let seat = DisplayPolicyStore::contract_seat(dir.join("seat.json"), box_file.clone());
        assert_eq!(seat.identity_for(Some("aa")), None, "no box file");
        let broken = dir.join("broken.json");
        std::fs::write(&broken, b"not json").unwrap();
        let broken = DisplayPolicyStore::contract_seat(dir.join("seat.json"), broken);
        assert_eq!(
            broken.identity_for(Some("aa")),
            None,
            "nothing in the file parses"
        );

        let mut boxed = DisplayPolicy {
            identity: Identity::PerClientMode,
            ..DisplayPolicy::default()
        };
        boxed.clients.insert(
            "bb".into(),
            ClientOverlay {
                identity: Some(Identity::PerClientMode),
                ..ClientOverlay::default()
            },
        );
        boxed.clients.insert(
            "cc".into(),
            ClientOverlay {
                identity: Some(Identity::Shared),
                ..ClientOverlay::default()
            },
        );
        boxed.clients.insert(
            "dd".into(),
            ClientOverlay {
                max_mode: Some("1920x1080@60".into()),
                ..ClientOverlay::default()
            },
        );
        std::fs::write(&box_file, serde_json::to_vec(&boxed).unwrap()).unwrap();
        let follows = |id| IDENTITY_FOLLOWS_A_SEAT.then_some(id);
        assert_eq!(
            seat.identity_for(Some("aa")),
            None,
            "host-wide identity stays off seats"
        );
        assert_eq!(seat.identity_for(None), None);
        assert_eq!(
            seat.identity_for(Some("dd")),
            None,
            "a device's other settings bring no identity"
        );
        assert_eq!(
            seat.identity_for(Some("bb")),
            follows(Identity::PerClientMode)
        );
        assert_eq!(seat.identity_for(Some("cc")), follows(Identity::Shared));
        if IDENTITY_FOLLOWS_A_SEAT {
            let shown = seat.get();
            assert_eq!(shown.identity, seat_contract().identity);
            assert_eq!(
                shown.overlay_for(Some("bb")).and_then(|o| o.identity),
                Some(Identity::PerClientMode)
            );
            assert_eq!(
                shown.overlay_for(Some("cc")).and_then(|o| o.identity),
                Some(Identity::Shared)
            );
        }
        assert!(
            seat.configured().is_none(),
            "the rest of the contract stays"
        );

        // Even with a built-in preset on the box, only per-device overrides carry over.
        boxed.preset = Preset::Default;
        let preset_file = dir.join("preset.json");
        std::fs::write(&preset_file, serde_json::to_vec(&boxed).unwrap()).unwrap();
        let seat = DisplayPolicyStore::contract_seat(dir.join("seat.json"), preset_file);
        assert_eq!(seat.identity_for(Some("aa")), None);
        assert_eq!(
            seat.identity_for(Some("bb")),
            follows(Identity::PerClientMode)
        );
        assert_eq!(seat.identity_for(Some("cc")), follows(Identity::Shared));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A device's own identity outranks the host's identity.
    #[test]
    fn a_device_s_identity_outranks_the_host_s() {
        let dir = std::env::temp_dir().join(format!("pf-disp-own-id-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = DisplayPolicyStore::load_from(dir.join("display.json"));
        assert_eq!(store.identity_for(Some("aa")), None, "nothing configured");
        let mut policy = DisplayPolicy::default();
        policy.clients.insert(
            "aa".into(),
            ClientOverlay {
                identity: Some(Identity::PerClientMode),
                ..ClientOverlay::default()
            },
        );
        store.set(policy).unwrap();
        assert_eq!(
            store.identity_for(Some("aa")),
            Some(Identity::PerClientMode)
        );
        assert_eq!(store.identity_for(Some("zz")), Some(Identity::PerClient));
        assert_eq!(store.identity_for(None), Some(Identity::PerClient));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Every cell of the second-device table: a seat gives no screen of its own, ends a stream
    /// only for a device that takes over, and ends none with takeover off.
    #[test]
    fn a_second_device_on_a_seat_gets_what_its_rule_says() {
        use ModeConflict::{Join, Reject, Separate, Steal};
        let asked_and_allowed = [(false, true), (true, true), (false, false), (true, false)];
        for (rule, want) in [
            (Join, [Join, Join, Join, Join]),
            (Steal, [Steal, Steal, Reject, Reject]),
            (Separate, [Reject, Steal, Reject, Reject]),
            (Reject, [Reject, Reject, Reject, Reject]),
        ] {
            let got = asked_and_allowed.map(|(asked, takeover)| on_a_seat(rule, asked, takeover));
            assert_eq!(got, want, "{rule:?}");
        }
    }

    /// A device dialing a seat directly gets the door's answer, by its own overlay on the box or
    /// the box's rule. The box's own store never lets an ask change what its host admits.
    #[test]
    fn a_contract_seat_and_the_box_give_a_device_one_answer() {
        let dir = std::env::temp_dir().join(format!("pf-disp-occupied-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let seat_on = |name: &str, boxed: &DisplayPolicy| {
            let box_file = dir.join(name);
            std::fs::write(&box_file, serde_json::to_vec(boxed).unwrap()).unwrap();
            let the_box = DisplayPolicyStore::load_from(box_file.clone());
            (
                DisplayPolicyStore::contract_seat(dir.join("seat.json"), box_file),
                the_box,
            )
        };
        let overlay = |conflict| ClientOverlay {
            mode_conflict: Some(conflict),
            ..ClientOverlay::default()
        };
        let mut boxed = DisplayPolicy::default();
        boxed
            .clients
            .insert("joiner".into(), overlay(ModeConflict::Join));
        boxed
            .clients
            .insert("stealer".into(), overlay(ModeConflict::Steal));
        boxed
            .clients
            .insert("busy".into(), overlay(ModeConflict::Reject));
        use ModeConflict::{Join, Reject, Separate, Steal};
        let answers = |(seat, the_box): &(DisplayPolicyStore, DisplayPolicyStore), fp| {
            let unasked = seat.get().effective_for(Some(fp)).mode_conflict;
            let answers = [false, true].map(|asked| seat.conflict_for(Some(fp), asked));
            assert_eq!(unasked, answers[0], "{fp}: what the seat's policy shows");
            let door = [false, true].map(|asked| the_box.seat_rule(Some(fp), asked));
            assert_eq!(answers, door, "{fp}: the door's answer");
            answers
        };

        let stores = seat_on("separate.json", &boxed);
        assert_eq!(answers(&stores, "joiner"), [Join, Join]);
        assert_eq!(answers(&stores, "stealer"), [Steal, Steal]);
        assert_eq!(answers(&stores, "anyone"), [Reject, Steal]);
        assert_eq!(answers(&stores, "busy"), [Reject, Reject]);
        let on_the_box = [false, true].map(|asked| stores.1.conflict_for(Some("anyone"), asked));
        assert_eq!(on_the_box, [Separate, Separate], "a second screen to give");

        // A friend invite let these in: the seat acts as with takeover off, the box as for anyone.
        let invited = Box::new(|fp: &str| fp.starts_with("friend"));
        assert!(crate::CAME_BY_INVITE.set(invited).is_ok());
        let rules = [
            ("friend", None),
            ("friend-steals", Some(Steal)),
            ("friend-joins", Some(Join)),
        ];
        for (fp, rule) in rules {
            if let Some(rule) = rule {
                boxed.clients.insert(fp.into(), overlay(rule));
            }
        }
        let (seat, the_box) = seat_on("invited.json", &boxed);
        for (fp, rule) in rules {
            let on_a_seat = if rule == Some(Join) { Join } else { Reject };
            for asked in [false, true] {
                assert_eq!(seat.conflict_for(Some(fp), asked), on_a_seat, "{fp}");
                assert_eq!(the_box.seat_rule(Some(fp), asked), on_a_seat, "{fp}");
                let own = the_box.conflict_for(Some(fp), asked);
                assert_eq!(own, rule.unwrap_or(Separate), "{fp}");
            }
        }

        boxed.mode_conflict = ModeConflict::Join;
        let stores = seat_on("join.json", &boxed);
        assert_eq!(answers(&stores, "anyone"), [Join, Join]);
        assert_eq!(answers(&stores, "stealer"), [Steal, Steal]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A device's own cap outranks the seat's; a device without one takes the seat's.
    #[test]
    fn a_seat_cap_fills_in_for_a_device_without_one() {
        let mut p = DisplayPolicy::default();
        p.clients.insert(
            "pad".into(),
            ClientOverlay {
                max_mode: Some("1280x720@60".into()),
                ..ClientOverlay::default()
            },
        );
        let seat = Some("2560x1440@120");
        assert_eq!(
            p.cap_mode_or(Some("pad"), (3840, 2160, 120), seat),
            (1280, 720, 60)
        );
        assert_eq!(
            p.cap_mode_or(Some("tv"), (3840, 2160, 144), seat),
            (2560, 1440, 120)
        );
        assert_eq!(
            p.cap_mode_or(Some("tv"), (3840, 2160, 144), None),
            (3840, 2160, 144)
        );
    }

    /// A cap is a box the requested shape scales into: a 16:10 or 21:9 panel under a 16:9 cap
    /// keeps its own aspect rather than a letterboxed 16:9.
    #[test]
    fn a_mode_cap_keeps_the_requested_aspect() {
        let p = DisplayPolicy::default();
        let cap = |want, spec| p.cap_mode_or(None, want, Some(spec));
        assert_eq!(cap((2560, 1600, 120), "1920x1080@60"), (1728, 1080, 60));
        assert_eq!(cap((3440, 1440, 144), "1920x1080@60"), (1920, 804, 60));
        assert_eq!(cap((1280, 800, 90), "1920x1080@60"), (1280, 800, 60));
        assert_eq!(cap((3840, 2160, 60), "1279x719@60"), (1278, 718, 60));
    }

    #[test]
    fn store_roundtrips_and_gates_on_file_presence() {
        let dir = std::env::temp_dir().join(format!("pf-disp-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("display-settings.json");
        let _ = std::fs::remove_file(&path);

        let store = DisplayPolicyStore::load_from(path.clone());
        assert!(store.configured().is_none());
        assert_eq!(store.get(), DisplayPolicy::default());

        let want = DisplayPolicy {
            preset: Preset::SharedDesktop,
            ..DisplayPolicy::default()
        };
        store.set(want.clone()).unwrap();
        assert_eq!(
            store.configured().as_ref().map(|p| p.preset),
            Some(Preset::SharedDesktop)
        );
        assert_eq!(
            store.configured_effective().unwrap().keep_alive,
            KeepAlive::Off
        );

        let reopened = DisplayPolicyStore::load_from(path.clone());
        assert_eq!(reopened.configured().unwrap().preset, Preset::SharedDesktop);

        // An update edits what is stored, keeping what another writer saved.
        assert!(store
            .update(|p| {
                p.edid_lock = true;
                true
            })
            .unwrap());
        assert!(!store.update(|_| false).unwrap(), "no edit, no write");
        let reopened = DisplayPolicyStore::load_from(path.clone());
        let stored = reopened.configured().unwrap();
        assert!(stored.edid_lock);
        assert_eq!(stored.preset, Preset::SharedDesktop);

        let _ = std::fs::remove_file(&path);
    }

    // The mgmt PUT's key-by-key merge: punktfunk-host `a_host_wide_put_keeps_every_key_it_omits`.

    #[test]
    fn sanitize_clamps_an_absurd_linger_to_a_day() {
        // Unclamped `u32` is a deadline the reaper never reaches.
        let p = DisplayPolicy {
            keep_alive: KeepAlive::Duration { seconds: u32::MAX },
            ..DisplayPolicy::default()
        }
        .sanitized();
        assert_eq!(
            p.keep_alive,
            KeepAlive::Duration {
                seconds: MAX_KEEP_ALIVE_SECS
            }
        );
        for k in [
            KeepAlive::Duration { seconds: 300 },
            KeepAlive::Off,
            KeepAlive::Forever,
        ] {
            let p = DisplayPolicy {
                keep_alive: k,
                ..DisplayPolicy::default()
            }
            .sanitized();
            assert_eq!(p.keep_alive, k);
        }
        // Same bound on the catalog, which would otherwise smuggle past PUT.
        let mut f = preset_fields(Preset::Default).unwrap();
        f.keep_alive = KeepAlive::Duration { seconds: u32::MAX };
        assert_eq!(
            sanitize_preset_fields(f).keep_alive,
            KeepAlive::Duration {
                seconds: MAX_KEEP_ALIVE_SECS
            }
        );
    }

    #[test]
    fn sanitize_canonicalizes_layout_keys_and_drops_unusable_ones() {
        let mut positions = BTreeMap::new();
        positions.insert("01".to_string(), Position { x: 10, y: 0 }); // zero-padded
        positions.insert("2".to_string(), Position { x: 20, y: 0 });
        positions.insert("slot3".to_string(), Position { x: 30, y: 0 }); // not a slot id
        positions.insert(" 4".to_string(), Position { x: 40, y: 0 }); // whitespace
        positions.insert("99".to_string(), Position { x: 50, y: 0 }); // no such slot
        positions.insert("0".to_string(), Position { x: 60, y: 0 }); // slots start at 1
        let p = DisplayPolicy {
            layout: Layout {
                mode: LayoutMode::Manual,
                positions,
            },
            ..DisplayPolicy::default()
        }
        .sanitized();
        let got = &p.layout.positions;
        assert_eq!(got.len(), 2, "only the two real slot pins survive: {got:?}");
        // `"01"` must resolve: `arrange` looks up `u32::to_string()`.
        assert_eq!(got.get("1"), Some(&Position { x: 10, y: 0 }));
        assert_eq!(got.get("2"), Some(&Position { x: 20, y: 0 }));
    }

    #[test]
    fn canonical_positions_prefers_the_canonical_spelling_over_a_duplicate() {
        // Two spellings of slot 1: must not depend on BTreeMap order.
        let mut positions = BTreeMap::new();
        positions.insert("01".to_string(), Position { x: 10, y: 0 });
        positions.insert("1".to_string(), Position { x: 11, y: 0 });
        let out = canonical_positions(positions);
        assert_eq!(out.len(), 1);
        assert_eq!(out.get("1"), Some(&Position { x: 11, y: 0 }));
    }

    #[test]
    fn a_readable_file_is_sanitized_on_load_not_only_on_write() {
        // Load sanitizes like a console PUT, so a hand-edit cannot skip clamps.
        let doc = br#"{ "version": 1, "max_displays": 999,
                       "keep_alive": { "mode": "duration", "seconds": 4294967295 },
                       "layout": { "mode": "manual", "positions": { "01": { "x": 5, "y": 6 } } } }"#;
        let p = DisplayPolicyStore::parse(std::path::Path::new("t.json"), doc).unwrap();
        assert_eq!(p.max_displays, 16);
        assert_eq!(
            p.keep_alive,
            KeepAlive::Duration {
                seconds: MAX_KEEP_ALIVE_SECS
            }
        );
        assert_eq!(p.layout.positions.get("1"), Some(&Position { x: 5, y: 6 }));
    }

    #[test]
    fn one_unreadable_axis_does_not_discard_the_whole_policy() {
        // Unknown enum variant: drop that axis, keep the rest (pin, preset, linger).
        let doc = br#"{ "version": 1, "preset": "hotdesk", "topology": "hologram",
                        "max_displays": 3, "capture_monitor": "DP-2" }"#;
        let p = DisplayPolicyStore::parse(std::path::Path::new("t.json"), doc)
            .expect("a single bad axis must not discard the document");
        assert_eq!(p.topology, Topology::Auto, "the bad axis falls to default");
        assert_eq!(p.preset, Preset::Hotdesk, "…and everything else survives");
        assert_eq!(p.max_displays, 3);
        assert_eq!(p.capture_monitor.as_deref(), Some("DP-2"));
    }

    #[test]
    fn a_bad_overlay_or_pin_costs_only_itself() {
        // A canary build's new variant, read back by stable: the one device and the one pin
        // that carry it fall away; the other device's overlay and the other pin survive.
        let doc = br#"{ "preset": "hotdesk",
            "clients": { "aa": { "topology": "hologram" },
                         "bb": { "keep_alive": { "mode": "forever" } } },
            "layout": { "mode": "spiral",
                        "positions": { "1": { "x": 10, "y": 0 }, "2": "there" } } }"#;
        let p = DisplayPolicyStore::parse(std::path::Path::new("t.json"), doc)
            .expect("one bad member must not discard the document");
        assert_eq!(p.clients.keys().collect::<Vec<_>>(), ["bb"]);
        assert_eq!(p.clients["bb"].keep_alive, Some(KeepAlive::Forever));
        assert_eq!(
            p.layout.mode,
            LayoutMode::AutoRow,
            "the unknown mode falls to default"
        );
        assert_eq!(p.layout.positions.keys().collect::<Vec<_>>(), ["1"]);
    }

    #[test]
    fn a_mistyped_scalar_falls_back_to_its_own_default_not_zero() {
        // `max_displays` serde-defaults to 4, not 0; a typo must not admit zero displays.
        let doc = br#"{ "max_displays": "four", "preset": "workstation" }"#;
        let p = DisplayPolicyStore::parse(std::path::Path::new("t.json"), doc).unwrap();
        assert_eq!(p.max_displays, default_max_displays());
        assert_eq!(p.preset, Preset::Workstation);
    }

    #[test]
    fn a_document_that_is_not_a_policy_at_all_is_unconfigured() {
        // Truncated/non-object → unconfigured. Half-reading would be worse.
        assert!(DisplayPolicyStore::parse(std::path::Path::new("t.json"), b"{ not json").is_none());
        assert!(DisplayPolicyStore::parse(std::path::Path::new("t.json"), b"[1, 2, 3]").is_none());
        // Empty object is a policy: every axis at what a saved file defaults to.
        assert_eq!(
            DisplayPolicyStore::parse(std::path::Path::new("t.json"), b"{}"),
            Some(DisplayPolicy {
                keep_alive: KeepAlive::Duration { seconds: 10 },
                ..DisplayPolicy::default()
            })
        );
    }

    #[test]
    fn a_future_schema_version_is_still_read() {
        // Unknown version still loads; rejecting it would revert on downgrade.
        let doc = br#"{ "version": 7, "preset": "gaming-rig", "future_axis": { "a": 1 } }"#;
        let p = DisplayPolicyStore::parse(std::path::Path::new("t.json"), doc).unwrap();
        assert_eq!(p.preset, Preset::GamingRig);
        assert_eq!(
            p.version, CURRENT_VERSION,
            "sanitized back to what we write"
        );
    }

    #[test]
    fn a_missing_file_and_a_present_one_are_different_states() {
        let dir = std::env::temp_dir().join(format!("pf-disp-io-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("display-settings.json");
        let _ = std::fs::remove_file(&path);
        assert!(DisplayPolicyStore::load_from(path.clone())
            .configured()
            .is_none());
        std::fs::write(&path, br#"{"preset":"hotdesk"}"#).unwrap();
        assert_eq!(
            DisplayPolicyStore::load_from(path.clone())
                .configured()
                .unwrap()
                .preset,
            Preset::Hotdesk
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_settings_file_that_did_not_round_trip_is_copied_aside() {
        // The next console save rewrites the file from memory; the operator's bytes survive
        // beside it. A file that reads cleanly leaves no copy.
        let dir = std::env::temp_dir().join(format!("pf-disp-bad-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("display-settings.json");
        let bad = path.with_extension("json.bad");
        let _ = std::fs::remove_file(&bad);
        let doc: &[u8] = br#"{ "preset": "hotdesk", "topology": "hologram" }"#;
        std::fs::write(&path, doc).unwrap();
        let store = DisplayPolicyStore::load_from(path.clone());
        assert_eq!(
            store.configured().unwrap().preset,
            Preset::Hotdesk,
            "salvaged"
        );
        assert_eq!(std::fs::read(&bad).unwrap(), doc, "the original is kept");
        let _ = std::fs::remove_file(&bad);
        std::fs::write(&path, br#"{"preset":"hotdesk"}"#).unwrap();
        DisplayPolicyStore::load_from(path.clone());
        assert!(!bad.exists(), "a clean read leaves nothing behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_box_policy_that_failed_to_read_is_not_replaced_by_defaults() {
        // A directory at the path: `metadata` answers, `read` fails. The seat keeps the policy
        // it last read and tries again on the next call.
        let dir = std::env::temp_dir().join(format!("pf-box-read-{}", std::process::id()));
        let path = dir.join("box.json");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&path).unwrap();
        let seeded = DisplayPolicy {
            preset: Preset::Hotdesk,
            ..DisplayPolicy::default()
        };
        let overlays = BoxOverlays {
            path: path.clone(),
            cache: Mutex::new((None, seeded.clone())),
        };
        assert_eq!(overlays.current(), seeded);
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, br#"{"preset":"workstation"}"#).unwrap();
        assert_eq!(overlays.current().preset, Preset::Workstation, "re-read");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_bad_catalog_entry_costs_only_itself() {
        // One bad entry must not empty the catalog (the next create would then overwrite it).
        let doc = br#"[
            { "id": "a", "name": "Keep", "fields": { "keep_alive": { "mode": "forever" },
              "topology": "exclusive", "mode_conflict": "steal", "identity": "per-client",
              "layout": { "mode": "auto-row", "positions": {} }, "max_displays": 2 } },
            { "id": "b", "name": "Broken", "fields": { "topology": "hologram" } },
            { "id": "c", "name": "Also kept", "fields": {} }
        ]"#;
        let read = parse_catalog(doc);
        assert!(read.lossy, "the caller must know an entry was dropped");
        let names: Vec<&str> = read.presets.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["Keep", "Also kept"]);
        // Omitted fields default (real `max_displays` default, not 0).
        let c = &read.presets[1];
        assert_eq!(c.fields.max_displays, default_max_displays());
        assert_eq!(c.fields.keep_alive, KeepAlive::Duration { seconds: 10 });
        assert_eq!(c.fields.topology, Topology::Auto);
        assert_eq!(c.game_session, GameSession::Dedicated);
        assert_eq!(read.presets[0].fields.max_displays, 2);
    }

    #[test]
    fn a_clean_catalog_is_not_lossy_and_a_broken_one_is() {
        let clean = parse_catalog(b"[]");
        assert!(clean.presets.is_empty() && !clean.lossy);
        // Not an array: nothing recovered, `lossy` so CRUD preserves the file.
        let junk = parse_catalog(br#"{"presets":[]}"#);
        assert!(junk.presets.is_empty() && junk.lossy);
    }

    #[test]
    fn preset_ids_never_collide_with_the_catalog() {
        let entry = |id: &str| CustomPreset {
            id: id.to_string(),
            name: "Same name".into(),
            fields: preset_fields(Preset::Default).unwrap(),
            game_session: GameSession::Auto,
        };
        // Same name, same nanosecond: second create must take the next nonce.
        let first = free_preset_id_at(&[], "Same name", 42);
        assert_eq!(first, preset_id("Same name", 42, 0));
        let second = free_preset_id_at(&[entry(&first)], "Same name", 42);
        assert_eq!(second, preset_id("Same name", 42, 1));
        assert_ne!(first, second);
        assert_eq!(first.len(), 12, "12 hex chars, unchanged id shape");
    }

    /// Request contract: `#[serde(default)]` on [`EffectivePolicy`] would
    /// turn `{"fields":{}}` into a 201 and drop axes from OpenAPI `required`.
    /// Catalog leniency is [`StoredEffectivePolicy`].
    #[test]
    fn the_wire_shape_of_an_effective_policy_requires_every_axis() {
        assert!(serde_json::from_str::<EffectivePolicy>("{}").is_err());
        // Omitting one axis is a mistake, not a default.
        let almost = r#"{ "keep_alive": { "mode": "forever" }, "topology": "exclusive",
                          "mode_conflict": "steal", "identity": "per-client",
                          "layout": { "mode": "auto-row", "positions": {} } }"#;
        assert!(serde_json::from_str::<EffectivePolicy>(almost).is_err());
        let mut full: serde_json::Value = serde_json::from_str(almost).unwrap();
        full["max_displays"] = serde_json::json!(2);
        assert!(serde_json::from_value::<EffectivePolicy>(full).is_ok());
        assert!(
            serde_json::from_str::<CustomPresetInput>(r#"{ "name": "Kiosk", "fields": {} }"#)
                .is_err()
        );
    }

    /// File contract is the opposite: an older catalog entry still loads.
    #[test]
    fn a_catalog_entry_may_omit_an_axis_even_though_the_wire_shape_may_not() {
        let doc = br#"[{ "id": "c", "name": "Old", "fields": { "topology": "exclusive" } }]"#;
        let read = parse_catalog(doc);
        assert!(!read.lossy, "an omitted axis is not a lost entry");
        assert_eq!(read.presets.len(), 1);
        let f = &read.presets[0].fields;
        assert_eq!(f.topology, Topology::Exclusive);
        assert_eq!(f.max_displays, default_max_displays(), "not 0");
        assert_eq!(f.keep_alive, KeepAlive::Duration { seconds: 10 });
    }

    #[test]
    fn an_unreadable_preset_name_refuses_the_whole_document() {
        // `preset` selects the other axes; salvaging it to `Custom` would
        // activate leftover explicit fields nobody chose.
        let doc = br#"{ "version": 1, "preset": "kiosk",
                        "keep_alive": { "mode": "forever" }, "topology": "exclusive",
                        "mode_conflict": "steal", "identity": "per-client",
                        "layout": { "mode": "auto-row", "positions": {} }, "max_displays": 4 }"#;
        assert!(
            DisplayPolicyStore::parse(std::path::Path::new("t.json"), doc).is_none(),
            "a preset name this build cannot read means we do not know what the file asks for"
        );
        // A known preset still salvages its neighbours.
        let doc = br#"{ "preset": "hotdesk", "topology": "hologram" }"#;
        let p = DisplayPolicyStore::parse(std::path::Path::new("t.json"), doc).unwrap();
        assert_eq!(p.preset, Preset::Hotdesk);
        assert_eq!(p.topology, Topology::Auto);
    }

    #[test]
    fn a_document_we_understood_nothing_of_is_unconfigured_not_default() {
        // `None` tears a display down at once. `{}` keeps it 10 s.
        let doc = br#"{ "topology": "hologram", "identity": "perclient" }"#;
        assert!(DisplayPolicyStore::parse(std::path::Path::new("t.json"), doc).is_none());
        // `version` and unknown keys are not axes; they cannot mark configured.
        let doc = br#"{ "version": 1, "identity": "perclient" }"#;
        assert!(DisplayPolicyStore::parse(std::path::Path::new("t.json"), doc).is_none());
        let doc = br#"{ "note": "mine", "identity": "perclient" }"#;
        assert!(DisplayPolicyStore::parse(std::path::Path::new("t.json"), doc).is_none());
        // One real axis is a configuration.
        let doc = br#"{ "identity": "perclient", "max_displays": 2 }"#;
        let p = DisplayPolicyStore::parse(std::path::Path::new("t.json"), doc).unwrap();
        assert_eq!(p.max_displays, 2);
        assert_eq!(p.identity, Identity::default());
    }

    #[test]
    fn standby_sink_neutralise_is_on_unless_explicitly_kept() {
        // Unset, empty, and the two "off" spellings all mean: neutralise.
        assert!(standby_sink_neutralise(None));
        assert!(standby_sink_neutralise(Some("")));
        assert!(standby_sink_neutralise(Some("0")));
        assert!(standby_sink_neutralise(Some("off")));
        assert!(standby_sink_neutralise(Some("OFF")));
        // Anything else is the operator asking to keep the sink.
        assert!(!standby_sink_neutralise(Some("1")));
        assert!(!standby_sink_neutralise(Some("keep")));
    }

    /// Overlay resolution, as a table (`design/web-console-overhaul.md` §6.1).
    ///
    /// The shape this pins: an ABSENT field follows the host, so a host-side
    /// change still reaches a device that pinned something else. A copied
    /// policy would silently stop following, which is why the overlay is
    /// field-wise and not a whole `DisplayPolicy`.
    mod client_overlay {
        use super::*;

        const TV: &str = "aa11";
        const PAD: &str = "bb22";

        /// A host on `default`, with the TV pinned to take-over + keep-forever.
        fn host() -> DisplayPolicy {
            let mut p = DisplayPolicy {
                preset: Preset::Default,
                ..DisplayPolicy::default()
            };
            p.clients.insert(
                TV.into(),
                ClientOverlay {
                    keep_alive: Some(KeepAlive::Forever),
                    mode_conflict: Some(ModeConflict::Steal),
                    ..ClientOverlay::default()
                },
            );
            p
        }

        #[test]
        fn an_overlaid_field_wins_and_the_rest_still_follow_the_host() {
            let p = host();
            let tv = p.effective_for(Some(TV));
            let base = p.effective();
            assert_eq!(tv.keep_alive, KeepAlive::Forever);
            assert_eq!(tv.mode_conflict, ModeConflict::Steal);
            // Untouched axes are the host's, not the type's defaults.
            assert_eq!(tv.topology, base.topology);
            assert_eq!(tv.identity, base.identity);
        }

        #[test]
        fn a_device_with_no_overlay_is_exactly_the_host_policy() {
            let p = host();
            assert_eq!(p.effective_for(Some(PAD)), p.effective());
            assert_eq!(p.effective_for(None), p.effective());
            assert_eq!(p.effective_for(Some("unknown")), p.effective());
        }

        /// The reason for a field-wise overlay rather than a copied policy:
        /// changing the host must still move every axis the device did not pin.
        #[test]
        fn a_host_change_still_reaches_an_overlaid_device() {
            let mut p = host();
            p.preset = Preset::Workstation;
            let tv = p.effective_for(Some(TV));
            assert_eq!(tv.topology, p.effective().topology, "followed the host");
            assert_eq!(tv.keep_alive, KeepAlive::Forever, "kept its own pin");
        }

        /// These describe the host's desktop, not a device on it. Asserted on a
        /// `Custom` host because a named preset fixes both axes itself.
        #[test]
        fn layout_and_max_displays_stay_host_wide() {
            let mut p = host();
            p.preset = Preset::Custom;
            p.max_displays = 7;
            p.layout.mode = LayoutMode::Manual;
            let tv = p.effective_for(Some(TV));
            assert_eq!(tv.max_displays, 7);
            assert_eq!(tv.layout.mode, LayoutMode::Manual);
        }

        #[test]
        fn the_orthogonal_axes_overlay_too() {
            let mut p = host();
            p.game_session = GameSession::Auto;
            p.clients.insert(
                PAD.into(),
                ClientOverlay {
                    game_session: Some(GameSession::Dedicated),
                    ..ClientOverlay::default()
                },
            );
            assert_eq!(p.game_session_for(Some(PAD)), GameSession::Dedicated);
            assert_eq!(p.game_session_for(Some(TV)), GameSession::Auto);
        }

        fn monitor(c: &str) -> Option<DisplayTarget> {
            Some(DisplayTarget::Monitor(c.into()))
        }

        /// Each device streams its own row's screen; one with no row streams the host's, and
        /// `own` on a row opts that device out of a host-wide monitor.
        #[test]
        fn each_device_resolves_its_own_screen() {
            const PHONE: &str = "cc33";
            let mut p = host();
            p.screen = monitor("DP-1");
            p.clients.get_mut(TV).unwrap().screen = monitor("HDMI-A-1");
            p.clients.insert(
                PAD.into(),
                ClientOverlay {
                    screen: monitor("DP-2"),
                    ..ClientOverlay::default()
                },
            );
            p.clients.insert(
                PHONE.into(),
                ClientOverlay {
                    screen: Some(DisplayTarget::Own),
                    ..ClientOverlay::default()
                },
            );
            let p = p.sanitized();
            assert_eq!(p.screen_for(Some(TV), false), monitor("HDMI-A-1"));
            assert_eq!(p.screen_for(Some(PAD), false), monitor("DP-2"));
            assert_eq!(p.screen_for(Some("dd44"), false), monitor("DP-1"), "no row");
            assert_eq!(p.screen_for(None, false), monitor("DP-1"));
            assert_eq!(p.screen_for(Some(PHONE), false), Some(DisplayTarget::Own));
        }

        /// A screen the device set itself counts only while it may choose; the host's screen
        /// answers otherwise. One the console set counts either way.
        #[test]
        fn a_devices_own_pick_needs_the_grant() {
            let mut p = host();
            p.screen = Some(DisplayTarget::Own);
            p.clients
                .get_mut(TV)
                .unwrap()
                .set_device_pick(monitor("HDMI-A-1"), None);
            p.clients.insert(
                PAD.into(),
                ClientOverlay {
                    screen: monitor("DP-2"),
                    set_by: Some(SetBy::Console),
                    ..ClientOverlay::default()
                },
            );
            assert_eq!(p.screen_for(Some(TV), true), monitor("HDMI-A-1"));
            assert_eq!(p.screen_for(Some(TV), false), Some(DisplayTarget::Own));
            assert_eq!(p.screen_for(Some(PAD), false), monitor("DP-2"));
        }

        /// A file from before `screen` reads its connector as the monitor, and a write
        /// mirrors `screen` back into `capture_monitor` for older readers.
        #[test]
        fn capture_monitor_is_the_alias_of_screen() {
            let doc = br#"{ "capture_monitor": "DP-2",
                "clients": { "aa11": { "capture_monitor": "HDMI-1" } } }"#;
            let mut p = DisplayPolicyStore::parse(std::path::Path::new("t.json"), doc).unwrap();
            assert_eq!(p.screen, monitor("DP-2"));
            assert_eq!(p.screen_for(Some(TV), false), monitor("HDMI-1"));

            p.screen = Some(DisplayTarget::Own);
            p.clients
                .get_mut(TV)
                .unwrap()
                .set_device_pick(monitor("DP-3"), None);
            let json = serde_json::to_value(p.sanitized()).unwrap();
            assert_eq!(json["screen"], "own");
            assert!(json["capture_monitor"].is_null(), "own names no connector");
            let row = &json["clients"][TV];
            assert_eq!(row["screen"], serde_json::json!({"monitor": "DP-3"}));
            assert_eq!(row["capture_monitor"], "DP-3");
            assert_eq!(row["set_by"], "device");
        }

        /// Clearing a row's screen drops who chose it, and a row with nothing else goes.
        #[test]
        fn a_cleared_screen_leaves_no_row() {
            let mut p = DisplayPolicy::default();
            let mut row = ClientOverlay::default();
            row.set_device_pick(monitor("DP-1"), None);
            row.set_device_pick(None, None);
            p.clients.insert(PAD.into(), row);
            assert!(p.sanitized().clients.is_empty());
        }

        /// The device writes its screen with a topology, or its screen alone. A monitor drops
        /// the topology; a clear drops the device's topology and keeps the console's.
        #[test]
        fn a_device_pick_writes_the_pair() {
            let pick = |row: &ClientOverlay| (row.screen.clone(), row.topology, row.set_by);
            let own = Some(DisplayTarget::Own);
            let console = ClientOverlay {
                topology: Some(Topology::Primary),
                set_by: Some(SetBy::Console),
                ..ClientOverlay::default()
            };

            let mut row = console.clone();
            row.set_device_pick(own.clone(), Some(Topology::Extend));
            let device = (own.clone(), Some(Topology::Extend), Some(SetBy::Device));
            assert_eq!(pick(&row), device);
            row.set_device_pick(own.clone(), None);
            assert_eq!(
                pick(&row),
                device,
                "the screen alone keeps the row's topology"
            );
            row.set_device_pick(monitor("DP-1"), Some(Topology::Extend));
            assert_eq!(pick(&row), (monitor("DP-1"), None, Some(SetBy::Device)));
            row.set_device_pick(own.clone(), Some(Topology::Exclusive));
            row.set_device_pick(None, None);
            assert_eq!(pick(&row), (None, None, None), "the device's pair goes");

            let mut row = ClientOverlay {
                screen: own,
                ..console
            };
            row.set_device_pick(None, None);
            assert_eq!(
                pick(&row),
                (None, Some(Topology::Primary), Some(SetBy::Console)),
                "the console's topology stays its own"
            );
        }

        /// The operator's whole-row write keeps who chose the pick while screen and topology
        /// are both unchanged; changing either makes it the console's.
        #[test]
        fn an_operator_write_keeps_who_chose_an_unchanged_pick() {
            let mut stored = ClientOverlay::default();
            stored.set_device_pick(Some(DisplayTarget::Own), Some(Topology::Extend));
            let same = ClientOverlay {
                keep_alive: Some(KeepAlive::Forever),
                ..stored.clone()
            };
            let by = |o: ClientOverlay| o.console_write(Some(&stored)).set_by;
            assert_eq!(by(same.clone()), Some(SetBy::Device));
            let topology = ClientOverlay {
                topology: Some(Topology::Primary),
                ..same.clone()
            };
            assert_eq!(by(topology), Some(SetBy::Console));
            let screen = ClientOverlay {
                screen: monitor("DP-1"),
                ..same.clone()
            };
            assert_eq!(by(screen), Some(SetBy::Console));
            assert_eq!(same.console_write(None).set_by, Some(SetBy::Console));
        }

        /// A session wants the device's topology only while it may choose; else the console's
        /// row, else the host's. Every ungated reader sees the device's as absent.
        #[test]
        fn the_wanted_topology_follows_the_grant() {
            let mut p = host();
            p.preset = Preset::Custom;
            p.topology = Topology::Exclusive;
            p.clients
                .get_mut(TV)
                .unwrap()
                .set_device_pick(Some(DisplayTarget::Own), Some(Topology::Extend));
            p.clients.insert(
                PAD.into(),
                ClientOverlay {
                    topology: Some(Topology::Primary),
                    set_by: Some(SetBy::Console),
                    ..ClientOverlay::default()
                },
            );
            assert_eq!(p.topology_for(Some(TV), true), Topology::Extend);
            assert_eq!(p.topology_for(Some(TV), false), Topology::Exclusive);
            assert_eq!(p.effective_for(Some(TV)).topology, Topology::Exclusive);
            assert_eq!(p.topology_for(Some(PAD), false), Topology::Primary);
            assert_eq!(p.effective_for(Some(PAD)).topology, Topology::Primary);
            assert_eq!(p.topology_for(Some("dd44"), true), Topology::Exclusive);
        }

        /// Only `exclusive` changes, and only for a screen some other device holds.
        #[test]
        fn the_first_session_decides_the_monitors() {
            use Topology::{Exclusive, Extend, Primary};
            let rule = |wanted, me: Option<&str>, holders: &[Option<&str>], primary| {
                let holders: Vec<Option<String>> =
                    holders.iter().map(|h| h.map(String::from)).collect();
                first_session_rule(wanted, me, &holders, primary)
            };
            let pad = Some(PAD.to_string());
            assert_eq!(rule(Exclusive, Some(TV), &[], true), None, "alone");
            assert_eq!(
                rule(Exclusive, Some(TV), &[Some(TV)], true),
                None,
                "its own"
            );
            assert_eq!(
                rule(Exclusive, Some(TV), &[Some(TV), Some(PAD)], true),
                Some((Primary, pad.clone()))
            );
            assert_eq!(
                rule(Exclusive, Some(TV), &[Some(PAD)], false),
                Some((Extend, pad)),
                "no primary here"
            );
            assert_eq!(
                rule(Exclusive, Some(TV), &[None], true),
                None,
                "a holder not known may be its own kept screen"
            );
            assert_eq!(
                rule(Exclusive, None, &[Some(TV)], true),
                Some((Primary, Some(TV.into())))
            );
            assert_eq!(rule(Primary, Some(TV), &[Some(PAD)], true), None);
            assert_eq!(rule(Extend, Some(TV), &[Some(PAD)], false), None);
        }

        /// An overlay must not smuggle a window a host-wide PUT would clamp.
        #[test]
        fn sanitize_clamps_an_overlay_the_way_it_clamps_the_host() {
            let mut p = DisplayPolicy::default();
            p.clients.insert(
                TV.into(),
                ClientOverlay {
                    keep_alive: Some(KeepAlive::Duration { seconds: 999_999 }),
                    capture_monitor: Some("  ".into()),
                    ..ClientOverlay::default()
                },
            );
            let p = p.sanitized();
            let o = &p.clients[TV];
            assert_eq!(
                o.keep_alive,
                Some(KeepAlive::Duration {
                    seconds: MAX_KEEP_ALIVE_SECS
                })
            );
            assert_eq!(o.capture_monitor, None, "a blank pin is no pin");
            assert_eq!(o.screen, None);
        }

        /// "Pins nothing" is what an absent key already means; keeping the
        /// record would show the device as configured in the console.
        #[test]
        fn sanitize_drops_an_overlay_that_pins_nothing() {
            let mut p = DisplayPolicy::default();
            p.clients.insert(TV.into(), ClientOverlay::default());
            p.clients.insert(
                "  ".into(),
                ClientOverlay {
                    keep_alive: Some(KeepAlive::Forever),
                    ..ClientOverlay::default()
                },
            );
            assert!(p.sanitized().clients.is_empty());
        }

        /// Fingerprints are hex and reach us from two spellings of the same
        /// device (a console echo, a hand-edited file).
        #[test]
        fn sanitize_lowercases_the_key_so_one_device_is_one_record() {
            let mut p = DisplayPolicy::default();
            p.clients.insert(
                "AA11".into(),
                ClientOverlay {
                    keep_alive: Some(KeepAlive::Forever),
                    ..ClientOverlay::default()
                },
            );
            let p = p.sanitized();
            assert!(p.clients.contains_key(TV));
            assert_eq!(p.effective_for(Some(TV)).keep_alive, KeepAlive::Forever);
        }

        /// Teardown is where "keep forever" has to land, and it runs on the linger
        /// thread with no session in scope — it reaches the device through the identity
        /// slot's recorded owner. Asserted here on the resolution the registry performs.
        #[test]
        fn a_kept_display_resolves_its_own_owners_keep_alive() {
            let mut p = host();
            p.preset = Preset::Custom;
            p.keep_alive = KeepAlive::Off;
            // The TV pinned Forever; the tablet pinned nothing.
            assert_eq!(p.effective_for(Some(TV)).keep_alive, KeepAlive::Forever);
            assert_eq!(p.effective_for(Some(PAD)).keep_alive, KeepAlive::Off);
            // A display with no recorded owner (shared / anonymous) follows the host.
            assert_eq!(p.effective_for(None).keep_alive, KeepAlive::Off);
        }

        /// A device that asks for less than the cap keeps it; one over only in refresh
        /// keeps its size.
        #[test]
        fn a_mode_cap_takes_only_what_is_over_it() {
            let mut p = DisplayPolicy::default();
            p.clients.insert(
                PAD.into(),
                ClientOverlay {
                    max_mode: Some("2560x1440@60".into()),
                    ..ClientOverlay::default()
                },
            );
            assert_eq!(p.cap_mode(Some(PAD), (3840, 2160, 120)), (2560, 1440, 60));
            // Asked for less than the cap: nothing is taken away.
            assert_eq!(p.cap_mode(Some(PAD), (1920, 1080, 60)), (1920, 1080, 60));
            // Only the refresh is over the cap.
            assert_eq!(p.cap_mode(Some(PAD), (1920, 1080, 240)), (1920, 1080, 60));
            // Uncapped devices are untouched.
            assert_eq!(p.cap_mode(Some(TV), (3840, 2160, 120)), (3840, 2160, 120));
            assert_eq!(p.cap_mode(None, (3840, 2160, 120)), (3840, 2160, 120));
        }

        /// An unparsable cap is dropped on write, not stored: `cap_mode_or` reads it as no cap.
        #[test]
        fn an_unparsable_cap_is_not_stored() {
            let mut p = DisplayPolicy::default();
            for spec in ["", "big", "1920x1080", "0x0@60"] {
                p.clients.insert(
                    PAD.into(),
                    ClientOverlay {
                        max_mode: Some(spec.into()),
                        ..ClientOverlay::default()
                    },
                );
                let s = p.clone().sanitized();
                assert!(
                    s.clients
                        .get(PAD)
                        .and_then(|o| o.max_mode.as_ref())
                        .is_none(),
                    "{spec:?} should not survive"
                );
            }
        }

        /// A scale is a number a compositor will act on; 0 or negative is not a smaller
        /// screen, it is a broken one.
        #[test]
        fn only_a_usable_scale_is_stored() {
            let overlay = |scale| ClientOverlay {
                scale: Some(scale),
                ..ClientOverlay::default()
            };
            let stored = |scale| {
                let mut p = DisplayPolicy::default();
                p.clients.insert(PAD.into(), overlay(scale));
                p.sanitized().clients.get(PAD).and_then(|o| o.scale)
            };
            assert_eq!(stored(1.5), Some(1.5));
            assert_eq!(stored(0.0), None);
            assert_eq!(stored(-2.0), None);
            assert_eq!(stored(99.0), None);
        }

        /// The shared-desktop case: one monitor stays lit through an exclusive stream.
        #[test]
        fn kept_monitors_are_deduplicated_and_trimmed() {
            let p = DisplayPolicy {
                keep_monitors: vec!["DP-1".into(), " DP-1 ".into(), "".into(), "HDMI-A-2".into()],
                ..DisplayPolicy::default()
            }
            .sanitized();
            assert_eq!(p.keep_monitors, vec!["DP-1", "HDMI-A-2"]);
        }

        /// Arranging must not clear what it does not mention.
        #[test]
        fn arranging_a_layout_keeps_every_overlay() {
            let p = host().with_manual_layout(BTreeMap::new());
            assert_eq!(p.layout.mode, LayoutMode::Manual);
            assert_eq!(p.effective_for(Some(TV)).mode_conflict, ModeConflict::Steal);
        }
    }
}
