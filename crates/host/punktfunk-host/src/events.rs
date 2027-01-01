//! Host lifecycle event bus: process-wide broadcast plus a bounded catch-up ring.
//!
//! Fire sites on both planes call [`emit`]. [`EventBus::subscribe`] returns ring catch-up
//! plus a live tail — the shape `GET /api/v1/events` (SSE) and the hook runner consume.
//! Same ring shape as [`crate::log_capture`].
//!
//! Resume with `since = last seen seq` (1-based). A consumer that fell off the ring gets
//! `dropped = true` and resyncs via REST snapshots. Wire shape is additive-only within
//! [`SCHEMA_VERSION`]; the JSON snapshot tests below are the review gate.
//!
//! Emission is fire-and-forget (mutex push + non-blocking broadcast). Slow consumers lag
//! (`RecvError::Lagged`) rather than buffering unboundedly.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use tokio::sync::broadcast;
use utoipa::ToSchema;

/// Additive-only within a major. Removing or renaming a field is a new major.
pub const SCHEMA_VERSION: u32 = 1;

/// Events are small and low-rate (lifecycle, not per-frame); 1024 spans hours of ordinary host activity.
const RING_CAPACITY: usize = 1024;
/// Per-subscriber live-tail depth before a slow consumer starts lagging.
const BROADCAST_CAPACITY: usize = 256;

/// One lifecycle event as it appears on the wire (`data:` of one SSE frame).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct HostEvent {
    /// Rises by one per event, past every earlier boot's. Resume with `since = last seen`.
    pub seq: u64,
    /// Unix milliseconds — the [`crate::log_capture::LogEntry`] convention.
    pub ts_ms: u64,
    pub schema: u32,
    /// On a door, the profile whose host raised it: a seat's event, on the door's bus for the
    /// console. Absent on the host's own.
    // `value_type`: a nullable string inside the flattened union breaks the SDK generator.
    #[schema(value_type = String, required = false)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<String>,
    /// Flattened as `"kind": "stream.started"` plus payload fields.
    #[serde(flatten)]
    pub kind: EventKind,
}

/// Origin plane. Every plane must emit; filtering is the consumer's job.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Plane {
    /// `punktfunk/1` over quinn.
    Native,
    /// The Moonlight-compatible plane.
    Gamestream,
    /// `punktfunk/1` from a browser, over WebTransport.
    Web,
    /// No stream: a title the box's own client started on the box's own screen.
    Local,
}

impl Plane {
    /// The wire spelling, for the places that store it as text.
    pub fn as_str(self) -> &'static str {
        match self {
            Plane::Native => "native",
            Plane::Gamestream => "gamestream",
            Plane::Web => "web",
            Plane::Local => "local",
        }
    }
}

/// `Quit` is the typed close; `Timeout` is transport idle; `Error` is everything else.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DisconnectReason {
    Quit,
    Timeout,
    Error,
}

/// The settings preset a client dialled with ([`punktfunk_core::quic::SessionPreset`]). The
/// id is the client's own and stable across a rename, so it is what a hook or plugin keys on
/// together with the device fingerprint; the name is for people.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
pub struct PresetRef {
    pub id: String,
    pub name: String,
}

impl From<punktfunk_core::quic::SessionPreset> for PresetRef {
    fn from(p: punktfunk_core::quic::SessionPreset) -> Self {
        PresetRef {
            id: p.id,
            name: p.name,
        }
    }
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct ClientRef {
    /// Display name: the trust-store name (a console rename wins), else the name the client
    /// sent. On the compat plane it is the name the operator gave the device, since Moonlight
    /// sends none. Empty when there is no name at all.
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    pub plane: Plane,
    /// The preset the client dialled with. Absent for plain settings and on GameStream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<PresetRef>,
    /// The profile the session plays as. On GameStream the owner's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileRef>,
}

/// A profile as events, status and hooks name it.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
pub struct ProfileRef {
    pub id: String,
    pub display_name: String,
}

/// Plane-neutral A/V session (distinct from a video [`StreamRef`]).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct SessionRef {
    pub id: u64,
    /// Cert-fingerprint prefix, or peer IP for an anonymous client — not [`ClientRef::name`].
    pub client: String,
    /// The device's full stable id, for a hook filter. Absent for an anonymous client.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// `WxH@Hz`, e.g. `"3840x2160@120"`.
    pub mode: String,
    pub hdr: bool,
    /// Which plane serves it, as `stream.*` and `game.*` also report.
    pub plane: Plane,
    /// See [`ClientRef::preset`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<PresetRef>,
    /// See [`ClientRef::profile`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileRef>,
}

/// Why a session ended, in the client's own words
/// ([`punktfunk_core::client::PunktfunkEndReason`]) so both ends name the same end the
/// same way. The bytes match that ABI where the two overlap.
///
/// [`Self::StoppedByOperator`] from a console stop and [`Self::Stolen`] close as code 0, which
/// every client reads as `host_ended`. A `stopped_by_operator` after an access expiry, an
/// unpair, a power action or a closed profile closes with a typed reject code the client names.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum SessionEndReason {
    /// The client hung up — its Stop, or its process went away.
    Local = 1,
    /// The launched game exited and the session followed it (`APP_EXITED_CLOSE_CODE`).
    GameExited = 2,
    /// The stream loop finished cleanly.
    HostEnded = 3,
    /// The stream loop bailed. The host log above the summary has the cause.
    HostError = 4,
    /// The link died: idle timeout, reset, network.
    Lost = 5,
    /// `DELETE /session`, `DELETE /session/{id}`, or unpairing a streaming client.
    StoppedByOperator = 6,
    /// Another client took the display under `mode_conflict: steal`.
    Stolen = 7,
}

impl SessionEndReason {
    /// `0` is "nothing latched": the video loop never reached its clean tail.
    pub fn from_u8(v: u8) -> Option<SessionEndReason> {
        Some(match v {
            1 => Self::Local,
            2 => Self::GameExited,
            3 => Self::HostEnded,
            4 => Self::HostError,
            5 => Self::Lost,
            6 => Self::StoppedByOperator,
            7 => Self::Stolen,
            _ => return None,
        })
    }

    /// Whether the end was meant: the display skips its keep-alive linger and the game
    /// lease opens no reconnect window.
    pub fn deliberate(self) -> bool {
        matches!(
            self,
            Self::Local | Self::GameExited | Self::StoppedByOperator
        )
    }
}

/// Client datagrams this session took, by class.
///
/// Counted up to the moment the session was summarized: the reader task ends with the
/// connection, which closes after this, so a last straggler can fall outside.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct InputCounts {
    /// Keyboard, pointer and touch events.
    pub events: u64,
    /// Opus microphone frames.
    pub mic: u64,
    /// Gamepad and stylus batches.
    pub rich: u64,
    /// Offers the input queue refused because it was full. Not a wire loss.
    pub dropped: u64,
}

/// Client gyro arrival counts. Absent when no pad ever sent motion.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct GyroCadence {
    pub samples: u64,
    /// Gaps of 500 ms or more — the feed stopping, not jitter.
    pub stalls: u64,
}

/// Audio egress for the whole session. Absent when the session had no audio plane.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct AudioEgress {
    pub sent: u64,
    /// Frames synthesized over a capture hole. Wire continuity is not captured continuity.
    pub infilled: u64,
    /// Departures a whole frame or more behind their slot.
    pub late: u64,
    pub max_late_ms: u64,
    /// Times the pacer fell far enough behind to forgive its debt and re-anchor.
    pub reanchors: u64,
}

/// What the encoder's target did over the session. Absent when no encoder opened.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct BitrateSpan {
    pub min_kbps: u32,
    /// Mean of the targets the session ran at, NOT weighted by how long each held.
    /// A rate held for a second counts as much as one held for an hour.
    pub avg_kbps: u32,
    pub max_kbps: u32,
    /// Times the target moved after the opening rate: adaptive-bitrate decisions, plus a
    /// rebuild re-resolving what it actually encodes.
    pub adaptive_steps: u32,
}

/// Everything the host knows about one finished session.
///
/// The `session.ended` payload, a row of `GET /api/v1/session/last` and the `session.json` of
/// a diagnostics export.
/// A number the host does not accumulate per session is absent rather than zero.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct SessionSummary {
    /// Same id [`SessionRef`] and the per-session routes carry.
    pub id: u64,
    /// Cert-fingerprint prefix, or peer IP for an anonymous client.
    pub client: String,
    /// Display name (trust store, else the name the client sent). Absent if nameless.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    /// Host wall clock at stream start, unix seconds.
    pub started_unix: i64,
    pub duration_s: u64,
    /// `WxH@Hz` as last delivered; a mid-session mode switch moves it.
    pub mode: String,
    pub hdr: bool,
    /// Shared another session's display at ITS mode instead of owning one.
    pub join: bool,
    /// `h264` | `hevc` | `av1` | `pyrowave`.
    pub codec: String,
    /// 8 or 10. Independent of `hdr` — 10-bit SDR is a mode.
    pub bit_depth: u8,
    /// `4:2:0` or `4:4:4`.
    pub chroma: String,
    /// The encoder's target when the session ended, kbps. `bitrate` has the span.
    pub bitrate_kbps: u32,
    /// What the encoder's target did. Absent on a session that opened no encoder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<BitrateSpan>,
    /// Access units the send thread put on the wire. Absent when the video loop
    /// never reached its tail — the `host_error` case — and on GameStream.
    #[schema(value_type = u64, required = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frames_sent: Option<u64>,
    /// Frames the capturer's encode pool refused. Absent on a capturer that does not
    /// count them (everything but the Windows IDD-push and WGC paths), and on GameStream.
    #[schema(value_type = u64, required = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frames_dropped: Option<u64>,
    pub input: InputCounts,
    /// Absent when no pad sent motion — most sessions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gyro: Option<GyroCadence>,
    /// Absent when the session ran no audio plane (synthetic source, or the thread never started).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioEgress>,
    /// Hello → first video packet, ms. `0` if no packet ever left.
    pub bringup_ms: u32,
    /// Path MTU the QUIC stack settled on, bytes. Absent as `frames_sent` is.
    #[schema(value_type = u16, required = false)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_mtu: Option<u16>,
    pub ended: SessionEndReason,
}

/// Live video stream (what the stream marker file reflects).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct StreamRef {
    /// `WxH@Hz`.
    pub mode: String,
    pub hdr: bool,
    pub client: String,
    /// The device's stable id — what a hook filter should key on, since a display name is
    /// neither unique nor fixed. Absent for an anonymous client.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// Store-qualified id on the native plane, app title on GameStream.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    pub plane: Plane,
    /// See [`ClientRef::preset`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<PresetRef>,
    /// See [`ClientRef::profile`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileRef>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct GameRefPayload {
    /// Store-qualified id (`steam:570`). Absent for an operator-typed GameStream `apps.json` command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    pub title: String,
    /// `steam`, `heroic`, `custom`, … when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<String>,
    pub client: String,
    /// Stable id of the device that launched it; the filter handle a name cannot be.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    pub plane: Plane,
    /// The preset of the session that launched it. See [`ClientRef::preset`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<PresetRef>,
    /// The profile of the session that launched it. See [`ClientRef::profile`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileRef>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GameEndReason {
    /// The player quit or it crashed — the host did not ask.
    Exited,
    /// The host ended it, per the session⇄game lifetime policy.
    Terminated,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct DeviceRef {
    /// Pairing-store copy, already sanitized.
    pub name: String,
    pub fingerprint: String,
    /// The store the device is paired in. Browsers pair into the native store, so `native`.
    pub plane: Plane,
}

/// Internally tagged `"kind": "<domain>.<verb>"`, flattened into [`HostEvent`].
/// Additive-only within [`SCHEMA_VERSION`].
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(tag = "kind")]
pub enum EventKind {
    #[serde(rename = "client.connected")]
    ClientConnected { client: ClientRef },
    #[serde(rename = "client.disconnected")]
    ClientDisconnected {
        client: ClientRef,
        reason: DisconnectReason,
    },
    #[serde(rename = "session.started")]
    SessionStarted { session: SessionRef },
    #[serde(rename = "session.ended")]
    SessionEnded {
        session: SessionRef,
        /// Every number the host has for the finished session, including why it ended.
        // Boxed, not inline: every variant of this enum would otherwise pay its size.
        summary: Box<SessionSummary>,
    },
    #[serde(rename = "stream.started")]
    StreamStarted { stream: StreamRef },
    #[serde(rename = "stream.stopped")]
    StreamStopped { stream: StreamRef },
    /// Fires before the host spawns a launched game, never on adopt. Plugins and hooks that
    /// hold this stage run first ([`crate::holds`]).
    #[serde(rename = "game.launching")]
    GameLaunching {
        game: GameRefPayload,
        /// On a made seat, or on a Windows seat, whose launches wait for the box's plugins: the
        /// launch also waits for the host with the plugins to `POST /game/holds/{hold}/release`.
        /// Absent everywhere else, including a seat on a person's own Linux account.
        #[schema(value_type = String, required = false)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hold: Option<String>,
    },
    /// Fires once the host has seen the game process, not merely spawned its launcher.
    #[serde(rename = "game.running")]
    GameRunning { game: GameRefPayload },
    /// Fires when the game's own window reaches the screen, which is often far
    /// later than its process: a Proton prefix build, a splash on a black
    /// window, an emulator loading a ROM.
    #[serde(rename = "game.window")]
    GameWindow {
        game: GameRefPayload,
        /// Title the compositor or the desktop reports for that window.
        title: String,
        /// Wayland `app_id` or X11 class; `steam_app_<id>` under gamescope; empty on Windows.
        app_id: String,
    },
    #[serde(rename = "game.exited")]
    GameExited {
        game: GameRefPayload,
        reason: GameEndReason,
    },
    #[serde(rename = "pairing.pending")]
    PairingPending { device: DeviceRef },
    #[serde(rename = "pairing.completed")]
    PairingCompleted { device: DeviceRef },
    #[serde(rename = "pairing.denied")]
    PairingDenied { device: DeviceRef },
    /// Explicit operator choice (`add_with_access(Some)`). A pairing with no choice
    /// emits only `pairing.completed` — see `design/per-client-access.md`.
    #[serde(rename = "access.granted")]
    AccessGranted {
        device: DeviceRef,
        /// `GRANT_*` bits; reserved bits already cleared.
        grants: u32,
        /// Host wall-clock unix seconds; absent = permanent.
        #[serde(skip_serializing_if = "Option::is_none")]
        expires_unix: Option<i64>,
    },
    /// Post-pairing edit (console sheet / extend / expire-now), not the original grant.
    #[serde(rename = "access.changed")]
    AccessChanged {
        device: DeviceRef,
        grants: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        expires_unix: Option<i64>,
    },
    /// Deadline fire on a live session. A device with no session expires silently.
    #[serde(rename = "access.expired")]
    AccessExpired { device: DeviceRef },
    /// A listed device tried to connect with a P-256 key, which this host no longer accepts. Its
    /// app needs an update, or it pairs again. Once a device until the host restarts.
    #[serde(rename = "access.refused")]
    AccessRefused { device: DeviceRef },
    /// A device asks to be let in through a friend invite, once per device and invite. Its name,
    /// its platform and its fingerprint are its own claims until a handshake proves them.
    #[serde(rename = "invite.knock")]
    InviteKnock {
        device: DeviceRef,
        /// The code the device shows its user, to compare before approving.
        code: String,
        platform: String,
        /// The invite's id.
        invite: String,
        /// The knock's id, which the approve and deny routes take.
        knock: String,
    },
    #[serde(rename = "display.created")]
    DisplayCreated {
        /// `VirtualDisplay::name` of the backend that minted it.
        backend: String,
        /// `WxH@Hz`.
        mode: String,
    },
    #[serde(rename = "display.released")]
    DisplayReleased {
        /// How many kept displays this release retired.
        count: u32,
    },
    #[serde(rename = "library.changed")]
    LibraryChanged {
        /// `"manual"`, a provider id, or `"box"` when a door's copy of the owner's library moves.
        source: String,
    },
    /// Once per discovered version; a steady "newer exists" does not re-fire on every refresh.
    #[serde(rename = "update.available")]
    UpdateAvailable {
        version: String,
        /// `stable` or `canary`.
        channel: String,
        /// `apt`, `windows-installer`, … so a hook can hint how to update without a second call.
        install_kind: String,
    },
    /// Boot-time reconciliation by the NEW binary after a successful apply.
    #[serde(rename = "update.applied")]
    UpdateApplied { from: String, to: String },
    /// A managed emulator was installed or removed. Re-read `GET /api/v1/emulators`.
    #[serde(rename = "emulators.changed")]
    EmulatorsChanged { id: String },
    /// A title's download changed state, or its files were removed. Re-read `GET /api/v1/downloads`.
    #[serde(rename = "downloads.changed")]
    DownloadsChanged {
        /// Library id, as `GET /library` lists it.
        app: String,
        title: String,
        /// The download's state, or `removed` after an uninstall. On a seat's host `wanted`: a
        /// launch there waits for the box to download the title.
        state: String,
    },
    #[serde(rename = "plugins.changed")]
    PluginsChanged {
        /// Plugin that registered, restarted, deregistered, or lease-expired. Re-read `GET /api/v1/plugins`.
        id: String,
    },
    #[serde(rename = "store.changed")]
    /// Payload-free: the store is a join. Re-read `GET /api/v1/store/catalog` / `…/installed`.
    StoreChanged,
    /// The operator changed host settings. Re-read `GET /api/v1/host/settings`.
    #[serde(rename = "settings.changed")]
    SettingsChanged {
        /// Setting ids the write named.
        ids: Vec<String>,
    },
    /// Emitted on ACCEPT, and again if the executor later fails. A succeeded power
    /// action ends this process, so "accepted with no later failure" is success.
    #[serde(rename = "action.invoked")]
    ActionInvoked {
        /// `power.sleep`, `power.reboot`, `power.shutdown`, `host.restart`, `display.next`.
        id: String,
        /// Cert-lane invoker; absent for the operator console (admin lane).
        #[serde(skip_serializing_if = "Option::is_none")]
        device: Option<DeviceRef>,
        /// `accepted`, or `failed: <executor error>`.
        outcome: String,
    },
    #[serde(rename = "host.started")]
    HostStarted { version: String, gamestream: bool },
    #[serde(rename = "host.stopping")]
    HostStopping,
    /// The machine is about to sleep. A hook that holds this kind finishes first, for as long
    /// as the OS waits: 5 s on Linux unless raised, about 2 s on Windows, 30 s on macOS.
    #[serde(rename = "host.sleeping")]
    HostSleeping,
}

impl EventKind {
    pub fn name(&self) -> &'static str {
        match self {
            EventKind::ClientConnected { .. } => "client.connected",
            EventKind::ClientDisconnected { .. } => "client.disconnected",
            EventKind::SessionStarted { .. } => "session.started",
            EventKind::SessionEnded { .. } => "session.ended",
            EventKind::StreamStarted { .. } => "stream.started",
            EventKind::StreamStopped { .. } => "stream.stopped",
            EventKind::GameLaunching { .. } => "game.launching",
            EventKind::GameRunning { .. } => "game.running",
            EventKind::GameWindow { .. } => "game.window",
            EventKind::GameExited { .. } => "game.exited",
            EventKind::PairingPending { .. } => "pairing.pending",
            EventKind::PairingCompleted { .. } => "pairing.completed",
            EventKind::PairingDenied { .. } => "pairing.denied",
            EventKind::AccessGranted { .. } => "access.granted",
            EventKind::AccessChanged { .. } => "access.changed",
            EventKind::AccessExpired { .. } => "access.expired",
            EventKind::AccessRefused { .. } => "access.refused",
            EventKind::InviteKnock { .. } => "invite.knock",
            EventKind::DisplayCreated { .. } => "display.created",
            EventKind::DisplayReleased { .. } => "display.released",
            EventKind::LibraryChanged { .. } => "library.changed",
            EventKind::UpdateAvailable { .. } => "update.available",
            EventKind::UpdateApplied { .. } => "update.applied",
            EventKind::PluginsChanged { .. } => "plugins.changed",
            EventKind::EmulatorsChanged { .. } => "emulators.changed",
            EventKind::DownloadsChanged { .. } => "downloads.changed",
            EventKind::StoreChanged => "store.changed",
            EventKind::SettingsChanged { .. } => "settings.changed",
            EventKind::ActionInvoked { .. } => "action.invoked",
            EventKind::HostStarted { .. } => "host.started",
            EventKind::HostStopping => "host.stopping",
            EventKind::HostSleeping => "host.sleeping",
        }
    }
}

/// The party an event is about: what the hook filter axes read.
enum Subject<'a> {
    Client(&'a ClientRef),
    Session(&'a SessionRef),
    Stream(&'a StreamRef),
    Game(&'a GameRefPayload),
    Device(&'a DeviceRef),
}

impl EventKind {
    /// No `_` arm: a new kind has to say what it is about before any filter reads it.
    fn subject(&self) -> Option<Subject<'_>> {
        match self {
            EventKind::ClientConnected { client }
            | EventKind::ClientDisconnected { client, .. } => Some(Subject::Client(client)),
            EventKind::SessionStarted { session } | EventKind::SessionEnded { session, .. } => {
                Some(Subject::Session(session))
            }
            EventKind::StreamStarted { stream } | EventKind::StreamStopped { stream } => {
                Some(Subject::Stream(stream))
            }
            EventKind::GameLaunching { game, .. }
            | EventKind::GameRunning { game }
            | EventKind::GameWindow { game, .. }
            | EventKind::GameExited { game, .. } => Some(Subject::Game(game)),
            EventKind::PairingPending { device }
            | EventKind::PairingCompleted { device }
            | EventKind::PairingDenied { device }
            | EventKind::AccessGranted { device, .. }
            | EventKind::AccessChanged { device, .. }
            | EventKind::AccessExpired { device }
            | EventKind::AccessRefused { device }
            | EventKind::InviteKnock { device, .. } => Some(Subject::Device(device)),
            EventKind::ActionInvoked { device, .. } => device.as_ref().map(Subject::Device),
            EventKind::DisplayCreated { .. }
            | EventKind::DisplayReleased { .. }
            | EventKind::LibraryChanged { .. }
            | EventKind::UpdateAvailable { .. }
            | EventKind::UpdateApplied { .. }
            | EventKind::EmulatorsChanged { .. }
            | EventKind::DownloadsChanged { .. }
            | EventKind::PluginsChanged { .. }
            | EventKind::StoreChanged
            | EventKind::SettingsChanged { .. }
            | EventKind::HostStarted { .. }
            | EventKind::HostStopping
            | EventKind::HostSleeping => None,
        }
    }

    /// `filter.client` axis. For `session.*` this is the short label (fingerprint prefix or
    /// peer IP), not [`ClientRef::name`].
    pub fn client_name(&self) -> Option<&str> {
        Some(match self.subject()? {
            Subject::Client(c) => &c.name,
            Subject::Session(s) => &s.client,
            Subject::Stream(s) => &s.client,
            Subject::Game(g) => &g.client,
            Subject::Device(d) => &d.name,
        })
    }

    pub fn fingerprint(&self) -> Option<&str> {
        match self.subject()? {
            Subject::Client(c) => c.fingerprint.as_deref(),
            Subject::Session(s) => s.fingerprint.as_deref(),
            Subject::Stream(s) => s.fingerprint.as_deref(),
            Subject::Game(g) => g.fingerprint.as_deref(),
            Subject::Device(d) => Some(&d.fingerprint),
        }
    }

    /// The profile played as, on the events that carry a client, session, stream or game.
    pub fn profile(&self) -> Option<&ProfileRef> {
        match self.subject()? {
            Subject::Client(c) => c.profile.as_ref(),
            Subject::Session(s) => s.profile.as_ref(),
            Subject::Stream(s) => s.profile.as_ref(),
            Subject::Game(g) => g.profile.as_ref(),
            Subject::Device(_) => None,
        }
    }

    /// The dialled preset, on the events that carry a client, session, stream or game.
    pub fn preset(&self) -> Option<&PresetRef> {
        match self.subject()? {
            Subject::Client(c) => c.preset.as_ref(),
            Subject::Session(s) => s.preset.as_ref(),
            Subject::Stream(s) => s.preset.as_ref(),
            Subject::Game(g) => g.preset.as_ref(),
            Subject::Device(_) => None,
        }
    }

    /// The origin plane, on every event that carries a client, session, stream, game or device.
    pub fn plane(&self) -> Option<Plane> {
        Some(match self.subject()? {
            Subject::Client(c) => c.plane,
            Subject::Session(s) => s.plane,
            Subject::Stream(s) => s.plane,
            Subject::Game(g) => g.plane,
            Subject::Device(d) => d.plane,
        })
    }

    pub fn app(&self) -> Option<&str> {
        match self {
            EventKind::StreamStarted { stream } | EventKind::StreamStopped { stream } => {
                stream.app.as_deref()
            }
            // No library id: operator-typed command; title is the only hook-filter handle.
            EventKind::GameLaunching { game, .. }
            | EventKind::GameRunning { game }
            | EventKind::GameWindow { game, .. }
            | EventKind::GameExited { game, .. } => game.app.as_deref().or(Some(&game.title)),
            _ => None,
        }
    }
}

/// Exact kind (`stream.started`) or `domain.*` on the dot boundary (`stream.*` never
/// matches `streamx.started`). Shared by SSE `?kinds=` and hooks `on:`.
pub fn kind_matches(pattern: &str, kind: &str) -> bool {
    match pattern.strip_suffix(".*") {
        Some(prefix) => kind
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('.')),
        None => pattern == kind,
    }
}

pub fn mode_str(width: u32, height: u32, hz: u32) -> String {
    format!("{width}x{height}@{hz}")
}

/// Catch-up plus live tail, taken atomically: no event falls between `catch_up` and
/// the first `rx.recv()`, and none is in both.
pub struct Subscription {
    /// `seq > since`, oldest first.
    pub catch_up: Vec<HostEvent>,
    /// Events between `since` and the first caught-up one were evicted; resync via REST.
    pub dropped: bool,
    /// Live tail. A slow consumer sees `RecvError::Lagged`.
    pub rx: broadcast::Receiver<HostEvent>,
    /// The newest seq issued when the subscription was taken; the live tail starts after it.
    pub newest: u64,
}

impl HostEvent {
    /// A `library.changed` this host raised for its own library, not a seat's: all a paired
    /// device hears of the bus (`GET /library/changes`).
    pub(crate) fn own_library_change(&self) -> bool {
        self.seat.is_none() && matches!(self.kind, EventKind::LibraryChanged { .. })
    }
}

pub struct EventBus {
    inner: Mutex<Ring>,
    tx: broadcast::Sender<HostEvent>,
}

struct Ring {
    events: VecDeque<HostEvent>,
    next_seq: u64,
}

impl EventBus {
    fn new(first_seq: u64) -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            inner: Mutex::new(Ring {
                events: VecDeque::with_capacity(RING_CAPACITY),
                next_seq: first_seq,
            }),
            tx,
        }
    }

    /// Fire-and-forget. No receivers is fine — the ring still records for later catch-up.
    /// Returns the event as sent, for a caller that hands it on.
    pub fn emit(&self, kind: EventKind) -> HostEvent {
        self.emit_from(kind, None)
    }

    /// [`Self::emit`] of an event `seat`'s host raised ([`HostEvent::seat`]).
    pub fn emit_from(&self, kind: EventKind, seat: Option<String>) -> HostEvent {
        let ts_ms = crate::clock::unix_ms();
        let mut ring = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ev = HostEvent {
            seq: ring.next_seq,
            ts_ms,
            schema: SCHEMA_VERSION,
            seat,
            kind,
        };
        ring.next_seq += 1;
        if ring.events.len() == RING_CAPACITY {
            ring.events.pop_front();
        }
        ring.events.push_back(ev.clone());
        // Hold the ring lock across `send` so it serializes with `subscribe`: an event
        // lands in catch-up or on the live tail — never both, never neither. `send` is
        // non-blocking, so the hold is trivial.
        let _ = self.tx.send(ev.clone());
        ev
    }

    /// Live tail only (no catch-up, no cursor) — for consumers that care from now on.
    pub fn subscribe_live(&self) -> broadcast::Receiver<HostEvent> {
        self.tx.subscribe()
    }

    /// Events with `seq > since` as catch-up; the receiver carries everything after.
    /// `since = 0` means from the ring start.
    pub fn subscribe(&self, since: u64) -> Subscription {
        let ring = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rx = self.tx.subscribe();
        let first_seq = ring.events.front().map_or(ring.next_seq, |e| e.seq);
        let dropped = since != 0 && since.saturating_add(1) < first_seq;
        let catch_up = ring
            .events
            .iter()
            .filter(|e| e.seq > since)
            .cloned()
            .collect();
        Subscription {
            catch_up,
            dropped,
            rx,
            newest: ring.next_seq.saturating_sub(1),
        }
    }

    /// The newest seq issued so far. A list built after reading it holds every change up to
    /// it: each writer saves before it emits.
    pub fn newest(&self) -> u64 {
        let ring = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        ring.next_seq.saturating_sub(1)
    }
}

/// Process-wide `OnceLock` (the [`crate::log_capture::ring`] shape) so fire sites
/// share it without threading an `Arc`.
pub fn bus() -> &'static EventBus {
    static BUS: OnceLock<EventBus> = OnceLock::new();
    // A thousand seqs per millisecond of boot time: each boot starts above the last one's
    // seqs, so a cursor from before a restart reads as dropped. Below 2^53 until 2255.
    BUS.get_or_init(|| EventBus::new(crate::clock::unix_ms() * 1000))
}

/// Non-blocking; safe from any thread, including RAII `Drop` paths.
pub fn emit(kind: EventKind) {
    bus().emit(kind);
}

/// How often `access.refused` named the device `fingerprint`.
#[cfg(test)]
pub(crate) fn refusals(fingerprint: &str) -> usize {
    let seen = bus().subscribe(0).catch_up;
    let named = |e: &&HostEvent| match &e.kind {
        EventKind::AccessRefused { device } => device.fingerprint == fingerprint,
        _ => false,
    };
    seen.iter().filter(named).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(name: &str) -> EventKind {
        EventKind::LibraryChanged {
            source: name.to_string(),
        }
    }

    #[test]
    fn seq_is_monotonic_and_catch_up_resumes() {
        let bus = EventBus::new(1);
        for i in 0..5 {
            bus.emit(ev(&format!("m{i}")));
        }
        let sub = bus.subscribe(0);
        assert_eq!(
            sub.catch_up.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![1, 2, 3, 4, 5]
        );
        assert!(!sub.dropped);
        assert!(sub.catch_up.iter().all(|e| e.schema == SCHEMA_VERSION));

        let sub = bus.subscribe(3);
        assert_eq!(
            sub.catch_up.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![4, 5]
        );
        assert!(!sub.dropped);

        // Cursor at the tip: empty catch-up, not a gap.
        let sub = bus.subscribe(5);
        assert!(sub.catch_up.is_empty());
        assert!(!sub.dropped);
    }

    #[test]
    fn eviction_reports_dropped() {
        let bus = EventBus::new(1);
        for i in 0..(RING_CAPACITY + 50) {
            bus.emit(ev(&format!("m{i}")));
        }
        let sub = bus.subscribe(10);
        assert!(sub.dropped);
        assert_eq!(sub.catch_up.first().map(|e| e.seq), Some(51));
        // A fresh consumer (since = 0) is a backfill, not a gap.
        let sub = bus.subscribe(0);
        assert!(!sub.dropped);
        assert_eq!(sub.catch_up.len(), RING_CAPACITY);
    }

    #[test]
    fn a_cursor_from_an_earlier_boot_reads_as_dropped() {
        // A boot an hour back that emitted 437 events.
        let earlier = (crate::clock::unix_ms() - 3_600_000) * 1000 + 437;
        assert!(bus().subscribe(earlier).dropped);
    }

    #[tokio::test]
    async fn live_tail_continues_exactly_after_catch_up() {
        let bus = EventBus::new(1);
        bus.emit(ev("before-1"));
        bus.emit(ev("before-2"));
        let mut sub = bus.subscribe(0);
        assert_eq!(sub.catch_up.len(), 2);
        bus.emit(ev("after"));
        let live = sub.rx.recv().await.expect("live event");
        assert_eq!(live.seq, 3);
        assert_eq!(live.kind.name(), "library.changed");
        assert!(sub.rx.try_recv().is_err());
    }

    /// The host names an end with the byte the client already decodes from the QUIC close.
    #[test]
    fn the_end_reason_bytes_are_the_clients_own() {
        use punktfunk_core::client::PunktfunkEndReason as Client;

        for (host, client) in [
            (SessionEndReason::Local, Client::Local),
            (SessionEndReason::GameExited, Client::GameExited),
            (SessionEndReason::HostEnded, Client::HostEnded),
            (SessionEndReason::HostError, Client::HostError),
            (SessionEndReason::Lost, Client::Lost),
        ] {
            assert_eq!(host as u8, client as u8, "{host:?} must be {client:?}");
            assert_eq!(SessionEndReason::from_u8(host as u8), Some(host));
        }

        // Host-only: a client sees the close code 0 an operator stop rides on as `HostEnded`.
        assert_eq!(SessionEndReason::StoppedByOperator as u8, 6);
        assert_eq!(
            SessionEndReason::from_u8(6),
            Some(SessionEndReason::StoppedByOperator)
        );
        // Host-only too: a stolen display closes as code 0 as well.
        assert_eq!(SessionEndReason::Stolen as u8, 7);
        assert_eq!(SessionEndReason::from_u8(7), Some(SessionEndReason::Stolen));
        // 0 is "nothing latched" and 8 is a byte no one writes; neither is an end.
        assert_eq!(SessionEndReason::from_u8(0), None);
        assert_eq!(SessionEndReason::from_u8(8), None);
    }

    /// A paired device's id in the snapshots below.
    const FP_SNAPSHOT: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

    /// Additive-only wire contract: a failing snapshot is a schema-version bump, not a test update.
    #[test]
    fn wire_shape_snapshots() {
        let ev = HostEvent {
            seq: 4182,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::StreamStarted {
                stream: StreamRef {
                    mode: mode_str(3840, 2160, 120),
                    hdr: true,
                    client: "Living Room TV".into(),
                    fingerprint: Some(FP_SNAPSHOT.into()),
                    app: Some("steam:570".into()),
                    plane: Plane::Native,
                    preset: None,
                    profile: None,
                },
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":4182,"ts_ms":1700000000000,"schema":1,"kind":"stream.started","stream":{"mode":"3840x2160@120","hdr":true,"client":"Living Room TV","fingerprint":"9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08","app":"steam:570","plane":"native"}}"#
        );

        let ev = HostEvent {
            seq: 1,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::ClientDisconnected {
                client: ClientRef {
                    name: "Deck".into(),
                    fingerprint: Some("b1c2".into()),
                    plane: Plane::Gamestream,
                    preset: None,
                    profile: None,
                },
                reason: DisconnectReason::Timeout,
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":1,"ts_ms":1700000000000,"schema":1,"kind":"client.disconnected","client":{"name":"Deck","fingerprint":"b1c2","plane":"gamestream"},"reason":"timeout"}"#
        );

        let ev = HostEvent {
            seq: 2,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::HostStopping,
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":2,"ts_ms":1700000000000,"schema":1,"kind":"host.stopping"}"#
        );

        let ev = HostEvent {
            seq: 3,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::PluginsChanged {
                id: "rom-manager".into(),
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":3,"ts_ms":1700000000000,"schema":1,"kind":"plugins.changed","id":"rom-manager"}"#
        );

        let ev = HostEvent {
            seq: 5,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::GameRunning {
                game: GameRefPayload {
                    app: Some("steam:570".into()),
                    title: "Dota 2".into(),
                    store: Some("steam".into()),
                    client: "Living Room TV".into(),
                    fingerprint: Some(FP_SNAPSHOT.into()),
                    plane: Plane::Native,
                    preset: None,
                    profile: None,
                },
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":5,"ts_ms":1700000000000,"schema":1,"kind":"game.running","game":{"app":"steam:570","title":"Dota 2","store":"steam","client":"Living Room TV","fingerprint":"9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08","plane":"native"}}"#
        );

        // The launch stage, with the dialled preset: what a plugin's `/__hold` receives.
        let ev = HostEvent {
            seq: 5,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::GameLaunching {
                game: GameRefPayload {
                    app: Some("steam:570".into()),
                    title: "Dota 2".into(),
                    store: Some("steam".into()),
                    client: "a1b2c3d4e5f6".into(),
                    fingerprint: Some(FP_SNAPSHOT.into()),
                    plane: Plane::Native,
                    preset: Some(PresetRef {
                        id: "3f9a0c11e2b4".into(),
                        name: "Docked".into(),
                    }),
                    profile: None,
                },
                hold: None,
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":5,"ts_ms":1700000000000,"schema":1,"kind":"game.launching","game":{"app":"steam:570","title":"Dota 2","store":"steam","client":"a1b2c3d4e5f6","fingerprint":"9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08","plane":"native","preset":{"id":"3f9a0c11e2b4","name":"Docked"}}}"#
        );

        // A seat's held launch, as the plugins' host hears it: `seat` and the hold token.
        let ev = HostEvent {
            seq: 5,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: Some("9a3f1c2b7e40".into()),
            kind: EventKind::GameLaunching {
                game: GameRefPayload {
                    app: Some("steam:570".into()),
                    title: "Dota 2".into(),
                    store: None,
                    client: "a1b2c3d4e5f6".into(),
                    fingerprint: None,
                    plane: Plane::Native,
                    preset: None,
                    profile: Some(ProfileRef {
                        id: "9a3f1c2b7e40".into(),
                        display_name: "Anna".into(),
                    }),
                },
                hold: Some("c0ffee".into()),
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":5,"ts_ms":1700000000000,"schema":1,"seat":"9a3f1c2b7e40","kind":"game.launching","game":{"app":"steam:570","title":"Dota 2","client":"a1b2c3d4e5f6","plane":"native","profile":{"id":"9a3f1c2b7e40","display_name":"Anna"}},"hold":"c0ffee"}"#
        );

        // Optional ids omitted, not nulled — host-ended game with no library entry.
        let ev = HostEvent {
            seq: 6,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::GameExited {
                game: GameRefPayload {
                    app: None,
                    title: "Big Picture".into(),
                    store: None,
                    client: String::new(),
                    fingerprint: None,
                    plane: Plane::Gamestream,
                    preset: None,
                    profile: None,
                },
                reason: GameEndReason::Terminated,
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":6,"ts_ms":1700000000000,"schema":1,"kind":"game.exited","game":{"title":"Big Picture","client":"","plane":"gamestream"},"reason":"terminated"}"#
        );

        // The desk's own launch: `local`, and no device behind it.
        let ev = HostEvent {
            seq: 6,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::GameRunning {
                game: GameRefPayload {
                    app: Some("steam:570".into()),
                    title: "Dota 2".into(),
                    store: Some("steam".into()),
                    client: "desk".into(),
                    fingerprint: None,
                    plane: Plane::Local,
                    preset: None,
                    profile: Some(ProfileRef {
                        id: "0f0f0f0f0f0f".into(),
                        display_name: "Owner".into(),
                    }),
                },
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":6,"ts_ms":1700000000000,"schema":1,"kind":"game.running","game":{"app":"steam:570","title":"Dota 2","store":"steam","client":"desk","plane":"local","profile":{"id":"0f0f0f0f0f0f","display_name":"Owner"}}}"#
        );

        // Every field the summary claims, in order. The console card reads this shape, so a
        // renamed or dropped key is a console break as well as a schema bump.
        let ev = HostEvent {
            seq: 7,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::SessionEnded {
                session: SessionRef {
                    id: 3,
                    client: "a1b2c3d4e5f6".into(),
                    fingerprint: Some(FP_SNAPSHOT.into()),
                    mode: mode_str(1920, 1080, 30),
                    hdr: false,
                    plane: Plane::Native,
                    preset: None,
                    profile: None,
                },
                summary: Box::new(SessionSummary {
                    id: 3,
                    client: "a1b2c3d4e5f6".into(),
                    client_name: Some("Living Room TV".into()),
                    started_unix: 1_700_000_000,
                    duration_s: 2460,
                    mode: mode_str(1920, 1080, 30),
                    hdr: false,
                    join: false,
                    codec: "hevc".into(),
                    bit_depth: 8,
                    chroma: "4:2:0".into(),
                    bitrate_kbps: 12_400,
                    bitrate: Some(BitrateSpan {
                        min_kbps: 9_000,
                        avg_kbps: 12_100,
                        max_kbps: 15_000,
                        adaptive_steps: 4,
                    }),
                    frames_sent: Some(73_800),
                    frames_dropped: Some(0),
                    input: InputCounts {
                        events: 7457,
                        mic: 0,
                        rich: 150_983,
                        dropped: 0,
                    },
                    gyro: Some(GyroCadence {
                        samples: 150_983,
                        stalls: 0,
                    }),
                    audio: Some(AudioEgress {
                        sent: 492_000,
                        infilled: 12,
                        late: 3,
                        max_late_ms: 11,
                        reanchors: 1,
                    }),
                    bringup_ms: 603,
                    path_mtu: Some(1369),
                    ended: SessionEndReason::GameExited,
                }),
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":7,"ts_ms":1700000000000,"schema":1,"kind":"session.ended","session":{"id":3,"client":"a1b2c3d4e5f6","fingerprint":"9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08","mode":"1920x1080@30","hdr":false,"plane":"native"},"summary":{"id":3,"client":"a1b2c3d4e5f6","client_name":"Living Room TV","started_unix":1700000000,"duration_s":2460,"mode":"1920x1080@30","hdr":false,"join":false,"codec":"hevc","bit_depth":8,"chroma":"4:2:0","bitrate_kbps":12400,"bitrate":{"min_kbps":9000,"avg_kbps":12100,"max_kbps":15000,"adaptive_steps":4},"frames_sent":73800,"frames_dropped":0,"input":{"events":7457,"mic":0,"rich":150983,"dropped":0},"gyro":{"samples":150983,"stalls":0},"audio":{"sent":492000,"infilled":12,"late":3,"max_late_ms":11,"reanchors":1},"bringup_ms":603,"path_mtu":1369,"ended":"game_exited"}}"#
        );

        // A loop that bailed has no totals: every optional one is omitted, never zeroed.
        // `input` stays: the datagram reader runs from before the session registers.
        let ev = HostEvent {
            seq: 8,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::SessionEnded {
                session: SessionRef {
                    id: 4,
                    client: "192.0.2.7".into(),
                    fingerprint: None,
                    mode: mode_str(0, 0, 0),
                    hdr: false,
                    plane: Plane::Native,
                    preset: None,
                    profile: None,
                },
                summary: Box::new(SessionSummary {
                    id: 4,
                    client: "192.0.2.7".into(),
                    client_name: None,
                    started_unix: 1_700_000_000,
                    duration_s: 1,
                    mode: mode_str(0, 0, 0),
                    hdr: false,
                    join: false,
                    codec: "av1".into(),
                    bit_depth: 10,
                    chroma: "4:4:4".into(),
                    bitrate_kbps: 0,
                    bitrate: None,
                    frames_sent: None,
                    frames_dropped: None,
                    input: InputCounts {
                        events: 0,
                        mic: 0,
                        rich: 0,
                        dropped: 0,
                    },
                    gyro: None,
                    audio: None,
                    bringup_ms: 0,
                    path_mtu: None,
                    ended: SessionEndReason::HostError,
                }),
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":8,"ts_ms":1700000000000,"schema":1,"kind":"session.ended","session":{"id":4,"client":"192.0.2.7","mode":"0x0@0","hdr":false,"plane":"native"},"summary":{"id":4,"client":"192.0.2.7","started_unix":1700000000,"duration_s":1,"mode":"0x0@0","hdr":false,"join":false,"codec":"av1","bit_depth":10,"chroma":"4:4:4","bitrate_kbps":0,"input":{"events":0,"mic":0,"rich":0,"dropped":0},"bringup_ms":0,"ended":"host_error"}}"#
        );
    }

    #[test]
    fn access_event_wire_shapes_and_filters() {
        let device = DeviceRef {
            name: "Guest Deck".into(),
            fingerprint: "ab12".into(),
            plane: Plane::Native,
        };
        let ev = HostEvent {
            seq: 8,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::AccessGranted {
                device: device.clone(),
                grants: 1, // GRANT_GAMEPAD — controller-only
                expires_unix: Some(1_700_000_400),
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":8,"ts_ms":1700000000000,"schema":1,"kind":"access.granted","device":{"name":"Guest Deck","fingerprint":"ab12","plane":"native"},"grants":1,"expires_unix":1700000400}"#
        );

        // Permanent grant omits expiry (not nulled).
        let ev = HostEvent {
            seq: 9,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::AccessChanged {
                device: device.clone(),
                grants: 63,
                expires_unix: None,
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":9,"ts_ms":1700000000000,"schema":1,"kind":"access.changed","device":{"name":"Guest Deck","fingerprint":"ab12","plane":"native"},"grants":63}"#
        );

        let ev = HostEvent {
            seq: 10,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::InviteKnock {
                device: device.clone(),
                code: "4F2A 91C3 07BE D512".into(),
                platform: "ios".into(),
                invite: "5f0c9a1e".into(),
                knock: "0101".into(),
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":10,"ts_ms":1700000000000,"schema":1,"kind":"invite.knock","device":{"name":"Guest Deck","fingerprint":"ab12","plane":"native"},"code":"4F2A 91C3 07BE D512","platform":"ios","invite":"5f0c9a1e","knock":"0101"}"#
        );

        let refused = EventKind::AccessRefused {
            device: device.clone(),
        };
        assert_eq!(
            serde_json::to_string(&refused).unwrap(),
            r#"{"kind":"access.refused","device":{"name":"Guest Deck","fingerprint":"ab12","plane":"native"}}"#
        );

        let expired = EventKind::AccessExpired { device };
        assert_eq!(expired.name(), "access.expired");
        assert!(kind_matches("access.*", expired.name()));
        assert!(!kind_matches("pairing.*", expired.name()));
        assert_eq!(expired.client_name(), Some("Guest Deck"));
        assert_eq!(expired.fingerprint(), Some("ab12"));
        assert_eq!(expired.plane(), Some(Plane::Native));
    }

    /// Cert-lane invoke carries the device; the admin/console invoke omits the field, not null.
    #[test]
    fn action_invoked_wire_shapes_and_filters() {
        let ev = HostEvent {
            seq: 10,
            ts_ms: 1_700_000_000_000,
            schema: 1,
            seat: None,
            kind: EventKind::ActionInvoked {
                id: "power.sleep".into(),
                device: Some(DeviceRef {
                    name: "Living Room TV".into(),
                    fingerprint: "ab12".into(),
                    plane: Plane::Native,
                }),
                outcome: "accepted".into(),
            },
        };
        assert_eq!(
            serde_json::to_string(&ev).unwrap(),
            r#"{"seq":10,"ts_ms":1700000000000,"schema":1,"kind":"action.invoked","id":"power.sleep","device":{"name":"Living Room TV","fingerprint":"ab12","plane":"native"},"outcome":"accepted"}"#
        );
        let admin = EventKind::ActionInvoked {
            id: "power.shutdown".into(),
            device: None,
            outcome: "accepted".into(),
        };
        assert_eq!(
            serde_json::to_string(&admin).unwrap(),
            r#"{"kind":"action.invoked","id":"power.shutdown","outcome":"accepted"}"#
        );
        assert_eq!(admin.name(), "action.invoked");
        assert!(kind_matches("action.*", admin.name()));
        assert_eq!(admin.client_name(), None);
        let cert = HostEvent {
            seq: 11,
            ts_ms: 0,
            schema: 1,
            seat: None,
            kind: EventKind::ActionInvoked {
                id: "power.sleep".into(),
                device: Some(DeviceRef {
                    name: "Guest Deck".into(),
                    fingerprint: "ab12".into(),
                    plane: Plane::Native,
                }),
                outcome: "accepted".into(),
            },
        };
        assert_eq!(cert.kind.client_name(), Some("Guest Deck"));
        assert_eq!(cert.kind.fingerprint(), Some("ab12"));
    }

    #[test]
    fn game_events_are_filterable() {
        let running = EventKind::GameRunning {
            game: GameRefPayload {
                app: Some("steam:570".into()),
                title: "Dota 2".into(),
                store: Some("steam".into()),
                client: "Deck".into(),
                fingerprint: Some("ab12".into()),
                plane: Plane::Native,
                preset: None,
                profile: None,
            },
        };
        assert_eq!(running.name(), "game.running");
        assert!(kind_matches("game.*", running.name()));
        assert!(kind_matches("game.running", running.name()));
        assert!(!kind_matches("gamestream.*", running.name()));
        assert_eq!(running.client_name(), Some("Deck"));
        // The handle a rename cannot move: a game event carries the launching device's id.
        assert_eq!(running.fingerprint(), Some("ab12"));
        assert_eq!(running.plane(), Some(Plane::Native));
        assert_eq!(running.app(), Some("steam:570"));

        // No library id: the title is the filterable handle (operator-typed `apps.json` launch).
        let exited = EventKind::GameExited {
            game: GameRefPayload {
                app: None,
                title: "Big Picture".into(),
                store: None,
                client: String::new(),
                fingerprint: None,
                plane: Plane::Gamestream,
                preset: None,
                profile: None,
            },
            reason: GameEndReason::Exited,
        };
        assert_eq!(exited.app(), Some("Big Picture"));
        assert_eq!(exited.fingerprint(), None);
    }

    #[test]
    fn wire_shape_roundtrips() {
        let ev = HostEvent {
            seq: 7,
            ts_ms: 3,
            schema: 1,
            seat: None,
            kind: EventKind::PairingPending {
                device: DeviceRef {
                    name: "iPad Pro".into(),
                    fingerprint: "ab12".into(),
                    plane: Plane::Native,
                },
            },
        };
        let json = serde_json::to_string(&ev).unwrap();
        let back: HostEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(back.seq, 7);
        assert_eq!(back.kind.name(), "pairing.pending");
        match back.kind {
            EventKind::PairingPending { device } => {
                assert_eq!(device.name, "iPad Pro");
                assert_eq!(device.plane, Plane::Native);
            }
            other => panic!("wrong kind: {other:?}"),
        }
    }

    /// Every kind through the five filter axes. Each subject spells its own name in every
    /// field, so a row names which payload an axis read.
    #[test]
    fn every_kind_answers_the_filter_axes() {
        let profile = |id: &str| {
            Some(ProfileRef {
                id: id.into(),
                display_name: String::new(),
            })
        };
        let preset = |id: &str| {
            Some(PresetRef {
                id: id.into(),
                name: String::new(),
            })
        };
        let client = ClientRef {
            name: "client".into(),
            fingerprint: Some("client".into()),
            plane: Plane::Native,
            preset: preset("client"),
            profile: profile("client"),
        };
        let session = SessionRef {
            id: 1,
            client: "session".into(),
            fingerprint: Some("session".into()),
            mode: String::new(),
            hdr: false,
            plane: Plane::Web,
            preset: preset("session"),
            profile: profile("session"),
        };
        let stream = StreamRef {
            mode: String::new(),
            hdr: false,
            client: "stream".into(),
            fingerprint: Some("stream".into()),
            app: None,
            plane: Plane::Gamestream,
            preset: preset("stream"),
            profile: profile("stream"),
        };
        let game = GameRefPayload {
            app: None,
            title: String::new(),
            store: None,
            client: "game".into(),
            fingerprint: Some("game".into()),
            plane: Plane::Native,
            preset: preset("game"),
            profile: profile("game"),
        };
        let device = DeviceRef {
            name: "device".into(),
            fingerprint: "device".into(),
            plane: Plane::Web,
        };
        let summary = || {
            serde_json::from_value::<Box<SessionSummary>>(serde_json::json!({
                "id": 1, "client": "", "started_unix": 0, "duration_s": 0, "mode": "",
                "hdr": false, "join": false, "codec": "", "bit_depth": 8, "chroma": "",
                "bitrate_kbps": 0, "input": { "events": 0, "mic": 0, "rich": 0, "dropped": 0 },
                "bringup_ms": 0, "ended": "game_exited"
            }))
            .unwrap()
        };
        let action = |device: Option<DeviceRef>| EventKind::ActionInvoked {
            id: String::new(),
            device,
            outcome: String::new(),
        };
        // [client_name, fingerprint, profile, preset, plane]
        let all = |who: &'static str, plane: &'static str| {
            [Some(who), Some(who), Some(who), Some(who), Some(plane)]
        };
        let dev = [Some("device"), Some("device"), None, None, Some("web")];
        let none = [None; 5];
        let rows: Vec<(EventKind, [Option<&str>; 5])> = vec![
            (
                EventKind::ClientConnected {
                    client: client.clone(),
                },
                all("client", "native"),
            ),
            (
                EventKind::ClientDisconnected {
                    client: client.clone(),
                    reason: DisconnectReason::Quit,
                },
                all("client", "native"),
            ),
            (
                EventKind::SessionStarted {
                    session: session.clone(),
                },
                all("session", "web"),
            ),
            (
                EventKind::SessionEnded {
                    session: session.clone(),
                    summary: summary(),
                },
                all("session", "web"),
            ),
            (
                EventKind::StreamStarted {
                    stream: stream.clone(),
                },
                all("stream", "gamestream"),
            ),
            (
                EventKind::StreamStopped {
                    stream: stream.clone(),
                },
                all("stream", "gamestream"),
            ),
            (
                EventKind::GameLaunching {
                    game: game.clone(),
                    hold: None,
                },
                all("game", "native"),
            ),
            (
                EventKind::GameRunning { game: game.clone() },
                all("game", "native"),
            ),
            (
                EventKind::GameWindow {
                    game: game.clone(),
                    title: String::new(),
                    app_id: String::new(),
                },
                all("game", "native"),
            ),
            (
                EventKind::GameExited {
                    game: game.clone(),
                    reason: GameEndReason::Exited,
                },
                all("game", "native"),
            ),
            (
                EventKind::PairingPending {
                    device: device.clone(),
                },
                dev,
            ),
            (
                EventKind::PairingCompleted {
                    device: device.clone(),
                },
                dev,
            ),
            (
                EventKind::PairingDenied {
                    device: device.clone(),
                },
                dev,
            ),
            (
                EventKind::AccessGranted {
                    device: device.clone(),
                    grants: 0,
                    expires_unix: None,
                },
                dev,
            ),
            (
                EventKind::AccessChanged {
                    device: device.clone(),
                    grants: 0,
                    expires_unix: None,
                },
                dev,
            ),
            (
                EventKind::AccessExpired {
                    device: device.clone(),
                },
                dev,
            ),
            (
                EventKind::AccessRefused {
                    device: device.clone(),
                },
                dev,
            ),
            (
                EventKind::InviteKnock {
                    device: device.clone(),
                    code: String::new(),
                    platform: String::new(),
                    invite: String::new(),
                    knock: String::new(),
                },
                dev,
            ),
            (action(Some(device.clone())), dev),
            (action(None), none),
            (
                EventKind::DisplayCreated {
                    backend: String::new(),
                    mode: String::new(),
                },
                none,
            ),
            (EventKind::DisplayReleased { count: 0 }, none),
            (
                EventKind::LibraryChanged {
                    source: String::new(),
                },
                none,
            ),
            (
                EventKind::UpdateAvailable {
                    version: String::new(),
                    channel: String::new(),
                    install_kind: String::new(),
                },
                none,
            ),
            (
                EventKind::UpdateApplied {
                    from: String::new(),
                    to: String::new(),
                },
                none,
            ),
            (EventKind::EmulatorsChanged { id: String::new() }, none),
            (
                EventKind::DownloadsChanged {
                    app: String::new(),
                    title: String::new(),
                    state: String::new(),
                },
                none,
            ),
            (EventKind::PluginsChanged { id: String::new() }, none),
            (EventKind::StoreChanged, none),
            (EventKind::SettingsChanged { ids: Vec::new() }, none),
            (
                EventKind::HostStarted {
                    version: String::new(),
                    gamestream: false,
                },
                none,
            ),
            (EventKind::HostStopping, none),
            (EventKind::HostSleeping, none),
        ];
        for (kind, want) in &rows {
            let got = [
                kind.client_name(),
                kind.fingerprint(),
                kind.profile().map(|p| p.id.as_str()),
                kind.preset().map(|p| p.id.as_str()),
                kind.plane().map(Plane::as_str),
            ];
            assert_eq!(&got, want, "{}", kind.name());
        }
        // One row per kind, the action.invoked pair counted once.
        let names: std::collections::BTreeSet<_> = rows.iter().map(|(k, _)| k.name()).collect();
        assert_eq!(names.len(), rows.len() - 1);
    }

    /// Stats recordings store the plane as text, and must spell it as the events do.
    #[test]
    fn plane_text_matches_the_wire() {
        for plane in [Plane::Native, Plane::Gamestream, Plane::Web, Plane::Local] {
            assert_eq!(serde_json::to_value(plane).unwrap(), plane.as_str());
        }
    }
}
