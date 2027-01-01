//! The JSON a native host and the console exchange across a language boundary: what the host
//! hands at create, every model update it pushes ([`apply_push`]), and the events it reads back.
//! Android (JNI) and Apple (C ABI) both speak it, so Kotlin and Swift encode one contract. A
//! push that answers a command carries the command's `req` verbatim.

use crate::library::LibraryShared;
use crate::screens::EditField;
use crate::store::PresetEntry;
use crate::{
    Console, ConsoleEntry, ConsoleOptions, Device, HostRow, Key, LibraryGame, LibraryPhase,
    Platform, RequestKey, SnapshotStore, Stale,
};
use pf_client_core::connect::ConnectOutcome;
use pf_client_core::console::{OverlayAction, PointerButton, PointerInput, SessionPhase};
use pf_client_core::haptics::{self, Feel, Hands};
use pf_client_core::library::ArtKind;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, PadBattery, PadInfo, PadLink};
use pf_client_core::trust::{KnownHosts, Settings};
use punktfunk_core::config::GamepadPref;
use punktfunk_core::input::MAX_PADS;
use punktfunk_core::reject::RejectReason;
use std::sync::Arc;

/// What the host hands the console at create.
#[derive(serde::Deserialize)]
pub struct CreateOptions {
    /// This device, each of its facts a key of this object.
    #[serde(flatten)]
    pub device: Device,
    /// The page runs as a Samsung TV app. This crate reads it nowhere: the browser host
    /// reads it to pass [`Platform::Tizen`] or [`Platform::Web`] to [`Self::into_console`].
    #[serde(default)]
    pub tizen: bool,
    /// Skia's resource budget, bytes (the host sizes it from the device's memory class).
    pub gpu_cache_bytes: usize,
    /// The host answers `FetchProfiles`. Absent means it doesn't, and a connect sends the
    /// card's remembered pick unchecked.
    #[serde(default)]
    pub profiles: bool,
    /// The host takes each `Launch`'s password out of the console natively, never through
    /// this JSON, and pushes a `profile-locked` close as [`Push::DialEnd`]. Absent
    /// means a locked profile dials as it stands.
    #[serde(default)]
    pub prompts_unlock: bool,
    /// The settings snapshot the shell starts from.
    pub settings: Settings,
    /// The preset catalog as `[{id, name, overrides}, …]`.
    #[serde(default)]
    pub presets: Vec<PresetJson>,
    /// The known-hosts records, for building `punktfunk://` links.
    #[serde(default)]
    pub known_hosts: KnownHosts,
    /// Where to start: `{}` is Home, `{"library": <HostRow>}` a shelf.
    #[serde(default)]
    pub entry: EntryJson,
    /// The OS's preferred languages as BCP-47 tags, most preferred first: `["de-AT", "en"]`.
    /// The console's text follows the first one Punktfunk ships. Absent or empty leaves the
    /// language as it is, English unless something set it.
    #[serde(default)]
    pub languages: Vec<String>,
}

impl CreateOptions {
    /// The console's options on `platform`, where it starts, and the settings store host and
    /// shell share.
    pub fn into_console(
        self,
        platform: Platform,
    ) -> (ConsoleOptions, ConsoleEntry, Arc<SnapshotStore>) {
        let store = Arc::new(SnapshotStore::new(
            self.settings,
            self.presets.into_iter().map(Into::into).collect(),
        ));
        store.set_known_hosts(self.known_hosts);
        let opts = ConsoleOptions {
            device: Device {
                platform,
                ..self.device
            },
            store: Some(store.clone()),
            gpu_cache_bytes: self.gpu_cache_bytes.max(16 << 20),
            profiles: self.profiles,
            prompts_unlock: self.prompts_unlock,
            languages: self.languages,
        };
        (opts, self.entry.into_entry(), store)
    }
}

#[derive(serde::Deserialize, Default)]
pub struct EntryJson {
    #[serde(default)]
    library: Option<HostRow>,
    /// The same row, plus a connect to its desktop before the first frame. `library`
    /// wins if a caller sends both — a shelf is the safe half of the pair.
    #[serde(default)]
    stream: Option<HostRow>,
    /// With `stream`: the id of the title that connect launches, in place of the desktop.
    #[serde(default)]
    launch: Option<String>,
    /// The row's Pair screen over Home. Either shelf key above wins over it.
    #[serde(default)]
    pair: Option<HostRow>,
}

impl EntryJson {
    pub fn into_entry(self) -> ConsoleEntry {
        match (self.library, self.stream, self.pair) {
            (Some(h), _, _) => ConsoleEntry::Library(Box::new(h)),
            (None, Some(h), _) => match self.launch {
                Some(id) => ConsoleEntry::Launch(Box::new(h), id),
                None => ConsoleEntry::Stream(Box::new(h)),
            },
            (None, None, Some(h)) => ConsoleEntry::Pair(Box::new(h)),
            (None, None, None) => ConsoleEntry::Home,
        }
    }
}

/// The connected controllers: `{"label": "DualSense", "pref": 1, "pads": [{name, key, pref,
/// steam_virtual, battery: {percent, charging} | null, detail, forwarded, rumble, audio, id,
/// number: n | null, placed, link: "usb" | "bluetooth" | "wireless" | "unknown", acting,
/// held: seconds | null, waits_on: n | null, left_out}], "others": [{name, kind, detail}],
/// "bluetooth_off": bool}`. A shell that keeps no player numbers sends none of the eight player
/// fields.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct PadsJson {
    #[serde(default)]
    label: Option<String>,
    /// The glyph style's pref as its wire byte; absent = keyboard glyphs.
    #[serde(default)]
    pref: Option<u8>,
    #[serde(default)]
    pads: Vec<PadJson>,
    /// Keyboards, mice and the like, for [`crate::ConsoleShared::set_other_devices`].
    #[serde(default)]
    others: Vec<crate::OtherDevice>,
    /// This app's Bluetooth access is refused, for [`crate::ConsoleShared::set_bluetooth_off`].
    #[serde(default)]
    bluetooth_off: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PadJson {
    name: String,
    key: String,
    pref: u8,
    #[serde(default)]
    steam_virtual: bool,
    #[serde(default)]
    battery: Option<BatteryJson>,
    /// `VID:PID · gamepad · dpad` — what the controllers screen prints under the name.
    #[serde(default)]
    detail: String,
    #[serde(default)]
    forwarded: bool,
    #[serde(default)]
    rumble: bool,
    /// This client plays pad audio on the pad, so its card shows the speaker rows.
    #[serde(default)]
    audio: bool,
    /// The shell's handle for this controller while it is connected; never a serial number.
    #[serde(default)]
    id: String,
    #[serde(default)]
    number: Option<u8>,
    #[serde(default)]
    placed: bool,
    #[serde(default)]
    link: PadLink,
    #[serde(default)]
    acting: bool,
    #[serde(default)]
    held: Option<u32>,
    #[serde(default)]
    waits_on: Option<u8>,
    #[serde(default)]
    left_out: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct BatteryJson {
    percent: u8,
    charging: bool,
}

/// The legend label, the glyph pref and the pads, as `Console::frame` takes them.
pub type Pads = (Option<String>, Option<GamepadPref>, Vec<PadInfo>);

impl PadsJson {
    pub fn take_others(&mut self) -> Vec<crate::OtherDevice> {
        std::mem::take(&mut self.others)
    }

    pub fn into_pads(self) -> Pads {
        let pads = self
            .pads
            .into_iter()
            .map(|j| PadInfo {
                name: j.name,
                key: j.key,
                pref: GamepadPref::from_u8(j.pref),
                steam_virtual: j.steam_virtual,
                battery: j.battery.map(|b| PadBattery {
                    percent: b.percent.min(100),
                    charging: b.charging,
                }),
                detail: j.detail,
                forwarded: j.forwarded,
                rumble: j.rumble,
                audio: j.audio,
                id: j.id,
                number: j.number.filter(|&n| (1..=MAX_PADS as u8).contains(&n)),
                placed: j.placed,
                link: j.link,
                acting: j.acting,
                held: j.held,
                waits_on: j.waits_on,
                side: None,
                left_out: j.left_out,
                // No client that sends its pads as JSON runs on a Deck.
                limited: false,
                was: None,
            })
            .collect();
        (self.label, self.pref.map(GamepadPref::from_u8), pads)
    }
}

/// `{"req": RequestKey, "games": [LibraryGame]}`: the catalog that answers `FetchLibrary` `req`.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct GamesPush {
    pub req: RequestKey,
    pub games: Vec<LibraryGame>,
}

/// `{"req": RequestKey, "phase": LibraryPhase}`: a library phase for `FetchLibrary` `req`.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct PhasePush {
    pub req: RequestKey,
    pub phase: LibraryPhase,
}

/// One preset as the host sends it. `overrides` is the console's settings encoding; an
/// overlay the console cannot read leaves that one preset unmarked, not the catalog empty.
#[derive(serde::Deserialize)]
pub struct PresetJson {
    id: String,
    name: String,
    #[serde(default)]
    overrides: serde_json::Value,
}

impl From<PresetJson> for PresetEntry {
    fn from(p: PresetJson) -> Self {
        PresetEntry {
            id: p.id,
            name: p.name,
            overrides: serde_json::from_value(p.overrides).unwrap_or_default(),
        }
    }
}

/// The shortest motor run a shell is handed: it lengthens one for a pad it knows is slower.
const SHELL_MOTOR_FLOOR_MS: u16 = 20;

/// A cue for a shell that plays haptics itself: `cue` is [`MenuPulse::name`], `hands` is
/// `"pad"` or `"body"`, `pan` runs from -1 (left hand) to 1. `beats` are for a player that
/// takes a strength `i` and a sharpness `s`; `motors` are the same cue for one that drives a
/// heavy `low` and a light `high` motor. Times are ms, levels 0..=1. `key` is [`Feel::key`],
/// for a player that asks for the cue's PCM.
///
/// [`MenuPulse::name`]: pf_client_core::menu_nav::MenuPulse::name
fn feel_json(feel: &Feel) -> String {
    let beats: Vec<String> = haptics::beats(feel)
        .iter()
        .map(|b| {
            format!(
                r#"{{"at":{},"len":{},"i":{:.3},"s":{:.3}}}"#,
                b.at_ms, b.len_ms, b.intensity, b.sharpness
            )
        })
        .collect();
    let motors: Vec<String> = haptics::motors(feel, SHELL_MOTOR_FLOOR_MS)
        .iter()
        .map(|m| {
            let level = |x: u16| f32::from(x) / 65535.0;
            format!(
                r#"{{"at":{},"ms":{},"low":{:.3},"high":{:.3}}}"#,
                m.at_ms,
                m.ms,
                level(m.low),
                level(m.high)
            )
        })
        .collect();
    let hands = match feel.hands {
        Hands::Pad => "pad",
        Hands::Body => "body",
    };
    format!(
        r#"{{"feel":{{"cue":"{}","hands":"{}","pan":{:.1},"key":"{}","beats":[{}],"motors":[{}]}}}}"#,
        feel.cue.name(),
        hands,
        feel.pan,
        feel.key(),
        beats.join(","),
        motors.join(",")
    )
}

/// What the console raised for the host.
pub enum Event {
    Action(OverlayAction),
    Feel(Feel),
    Editing(bool),
    /// The field an `Editing(true)` opens for the host's own keyboard, raised just before it.
    EditField(crate::screens::EditField),
    /// What the console's focus now reads as. Raised only when it changes; the host hands it
    /// to the screen reader.
    Announce(String),
    /// The shell saved settings: here is the whole snapshot to persist.
    Settings(Box<Settings>),
}

impl Event {
    /// `{"action": <OverlayAction>}`, `{"feel": …}` as [`feel_json`] writes it,
    /// `{"editing": bool}`, `{"edit_text": <EditField>}`, `{"announce": "…"}` or
    /// `{"settings": <Settings>}`.
    pub fn to_json(&self) -> String {
        match self {
            Event::Action(a) => format!(
                "{{\"action\":{}}}",
                serde_json::to_string(a).unwrap_or_else(|_| "null".into())
            ),
            Event::Feel(f) => feel_json(f),
            Event::Editing(e) => format!("{{\"editing\":{e}}}"),
            Event::EditField(f) => format!(
                "{{\"edit_text\":{}}}",
                serde_json::to_string(f).unwrap_or_else(|_| "null".into())
            ),
            Event::Announce(text) => format!(
                "{{\"announce\":{}}}",
                serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into())
            ),
            Event::Settings(s) => format!(
                "{{\"settings\":{}}}",
                serde_json::to_string(s).unwrap_or_else(|_| "null".into())
            ),
        }
    }
}

/// The last of each edge-triggered event the host was handed, so a repeat is silence.
pub struct Published {
    was_editing: bool,
    /// The open field's label, digits and secure flags; its text changes as it is typed.
    opened: Option<(String, bool, bool)>,
    /// Last string handed to the screen reader. Repeating one is worse than silence.
    spoken: Option<String>,
    saved_gen: u64,
}

impl Published {
    pub fn new(console: &Console, store: &SnapshotStore) -> Published {
        Published {
            was_editing: console.editing(),
            opened: None,
            spoken: None,
            saved_gen: store.saved_gen(),
        }
    }

    /// Hand `emit` what the console raised since the last call.
    pub fn publish(
        &mut self,
        console: &mut Console,
        store: &SnapshotStore,
        mut emit: impl FnMut(Event),
    ) {
        while let Some(a) = console.take_action() {
            emit(Event::Action(a));
        }
        while let Some(f) = console.take_feel() {
            emit(Event::Feel(f));
        }
        let editing = console.editing();
        self.field(
            editing,
            editing.then(|| console.system_field()).flatten(),
            &mut emit,
        );
        let announce = console.focus_announcement();
        if announce != self.spoken {
            self.spoken = announce;
            if let Some(text) = &self.spoken {
                emit(Event::Announce(text.clone()));
            }
        }
        if store.saved_gen() != self.saved_gen {
            let (settings, current_gen) = store.snapshot();
            self.saved_gen = current_gen;
            emit(Event::Settings(Box::new(settings)));
        }
    }

    /// Raise `field` when editing starts or stops, and when one field hands over to the next
    /// while editing goes on (a custom width, then its height). Typing into it raises nothing.
    fn field(&mut self, editing: bool, field: Option<EditField>, emit: &mut impl FnMut(Event)) {
        let opened = field
            .as_ref()
            .map(|f| (f.label.clone(), f.digits, f.secure));
        if editing == self.was_editing && opened == self.opened {
            return;
        }
        self.was_editing = editing;
        self.opened = opened;
        if let Some(field) = field {
            emit(Event::EditField(field));
        }
        emit(Event::Editing(editing));
    }
}

/// A menu code: an event, or a remote's OK edge (`true` = down), which acts on release and,
/// held, opens the card's menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuCode {
    Menu(MenuEvent),
    Ok(bool),
}

/// 0..3 move up/down/left/right, 4 confirm, 5 back, 6 secondary (Y), 7 tertiary (X),
/// 8 jump back (L1), 9 jump forward (R1), 10/11 a remote's OK down/up, 12 ☰, 13 ⧉,
/// 14 page back (L2), 15 page forward (R2). A trigger's repeats are the caller's to send.
pub fn menu_code(code: u8) -> Option<MenuCode> {
    Some(MenuCode::Menu(match code {
        0 => MenuEvent::Move(MenuDir::Up),
        1 => MenuEvent::Move(MenuDir::Down),
        2 => MenuEvent::Move(MenuDir::Left),
        3 => MenuEvent::Move(MenuDir::Right),
        4 => MenuEvent::Confirm,
        5 => MenuEvent::Back,
        6 => MenuEvent::Secondary,
        7 => MenuEvent::Tertiary,
        8 => MenuEvent::JumpBack,
        9 => MenuEvent::JumpForward,
        10 | 11 => return Some(MenuCode::Ok(code == 10)),
        12 => MenuEvent::Menu,
        13 => MenuEvent::View,
        14 => MenuEvent::PageBack,
        15 => MenuEvent::PageForward,
        _ => return None,
    }))
}

/// Touch or mouse at `x`, `y`: 0 move, 1 primary down (a mouse, acts at once), 2 primary up,
/// 3 secondary down (= Back), 4 wheel (`dy` steps, + = up), 5 cancel, 6 primary down from a
/// finger, which the shell defers so a swipe scrolls instead.
pub fn pointer_code(kind: u8, x: f32, y: f32, dy: f32) -> Option<PointerInput> {
    let down = |button, touch| PointerInput::Down {
        x,
        y,
        button,
        touch,
    };
    Some(match kind {
        0 => PointerInput::Move { x, y },
        1 => down(PointerButton::Primary, false),
        2 => PointerInput::Up {
            x,
            y,
            button: PointerButton::Primary,
        },
        3 => down(PointerButton::Secondary, false),
        4 => PointerInput::Wheel { x, y, dy },
        5 => PointerInput::Cancel,
        6 => down(PointerButton::Primary, true),
        _ => return None,
    })
}

/// 0..3 left/right/up/down, 4 return, 5 space, 6 escape, 7 backspace, 8 page up, 9 page down,
/// 10 tab, 11 Y, 12 X. Any other key is the host's to keep.
pub fn key_code(code: u8) -> Option<Key> {
    Some(match code {
        0 => Key::Left,
        1 => Key::Right,
        2 => Key::Up,
        3 => Key::Down,
        4 => Key::Return,
        5 => Key::Space,
        6 => Key::Escape,
        7 => Key::Backspace,
        8 => Key::PageUp,
        9 => Key::PageDown,
        10 => Key::Tab,
        11 => Key::Y,
        12 => Key::X,
        _ => return None,
    })
}

/// 0 connecting, 1 streaming, 2 failed, 3 ended (an empty `message` is a clean end),
/// 4 reconnecting, 6 awaiting the host operator's approval (`message` is the code the operator
/// sees, empty where [`Push::DeviceCode`] brings it). 5 and 7 are retired: a refusal the
/// host typed goes as [`Push::DialEnd`].
pub fn phase_code(code: u8, message: &str) -> Option<SessionPhase<'_>> {
    Some(match code {
        0 => SessionPhase::Connecting,
        1 => SessionPhase::Streaming,
        2 => SessionPhase::Ended(ConnectOutcome::ConnectFailed(message.into())),
        3 => SessionPhase::Ended(ConnectOutcome::Ended(
            (!message.is_empty()).then(|| message.into()),
        )),
        4 => SessionPhase::Reconnecting(message),
        6 => SessionPhase::AwaitingApproval(message),
        _ => return None,
    })
}

/// 1 waking, 2 offline; anything else is fresh.
pub fn stale_code(code: u8) -> Stale {
    match code {
        1 => Stale::Waking,
        2 => Stale::Offline,
        _ => Stale::No,
    }
}

/// What a host pushes, by the code it passes with the JSON: Apple's `PUNKTFUNK_CONSOLE_PUSH_*`,
/// Android's `nativeConsolePush` kind. `codes.push` in the bridge vectors names each code, and
/// `pushes` holds a sample of each kind's JSON.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Push {
    /// `[HostRow]`: the home carousel.
    Hosts = 0,
    /// `PairStatus` under the `Pair` or `RequestAccess` command's `req`.
    Pair = 1,
    /// `WakeStatus` under the `Wake`'s `req`, or `null` when the wake ended.
    Wake = 2,
    /// A JSON string: a one-shot toast.
    Notice = 3,
    /// `{"key", "phase": SpeedPhase}`: the speed test on that host moved on.
    Speed = 4,
    /// Any JSON: a library fetch is starting for the shelf on screen.
    LibraryBegin = 5,
    /// [`PhasePush`].
    LibraryPhase = 6,
    /// [`GamesPush`]: the fetched catalog.
    LibraryGames = 7,
    /// [`GamesPush`]: the cached catalog, shown while the fetch runs.
    LibraryCached = 8,
    /// `[RunningGame]`: the host's running games.
    LibraryRunning = 9,
    /// A [`stale_code`].
    LibraryStale = 10,
    /// `Settings` changed elsewhere; the shell reads it on its next mutation. Not a save.
    Settings = 11,
    /// `[PresetJson]`: the preset catalog.
    Presets = 12,
    /// `KnownHosts`: the records `punktfunk://` links are built from.
    KnownHosts = 13,
    /// [`PadsJson`]: the connected controllers and the other input devices.
    Pads = 14,
    /// [`EntryJson`]: re-root the console on its next frame.
    Navigate = 15,
    /// `Prompt`: a question over the top screen, answered as the `PromptAnswer` command.
    Prompt = 16,
    /// `[LicenseSection]`: the answer to `LoadLicenses`.
    Licenses = 17,
    /// `PadTestState`: the pad's reading while the `PadTest` command is on.
    PadTest = 18,
    /// `DownloadsPush`, before the same read's [`Push::LibraryRunning`].
    LibraryDownloads = 19,
    /// `{"fp_hex", "answer": ProfilesAnswer}`: the answer to `FetchProfiles`.
    Profiles = 20,
    /// `{"fp_hex", "profile", "answer": HiddenAnswer}`: the answer to `FetchHidden`.
    Hidden = 21,
    /// `HideAnswer`: the answer to `SetHidden`.
    Hide = 22,
    /// A JSON string: the host's sentence for the held launch it did not start.
    LaunchRefused = 23,
    /// A JSON string: this device's code, once its identity has loaded.
    DeviceCode = 24,
    /// `{"msg", "refused": token | null, "trust_rejected"}`: the dial the console raised failed.
    DialEnd = 25,
    /// `{"fp_hex", "id", "answer": SeatWake}`: a `WakeProfile` that did not start its seat.
    SeatWake = 26,
    /// `{"req", "phase": PadSessionPhase | null}` under the `PadSession` command's `req`: the
    /// pad session moved on, or with `null` ended.
    PadSession = 27,
    /// Any JSON: the stream under the console has its first picture. Saying it again changes
    /// nothing.
    FirstPicture = 28,
}

impl Push {
    /// Every kind, in code order.
    pub const ALL: &[Push] = &[
        Push::Hosts,
        Push::Pair,
        Push::Wake,
        Push::Notice,
        Push::Speed,
        Push::LibraryBegin,
        Push::LibraryPhase,
        Push::LibraryGames,
        Push::LibraryCached,
        Push::LibraryRunning,
        Push::LibraryStale,
        Push::Settings,
        Push::Presets,
        Push::KnownHosts,
        Push::Pads,
        Push::Navigate,
        Push::Prompt,
        Push::Licenses,
        Push::PadTest,
        Push::LibraryDownloads,
        Push::Profiles,
        Push::Hidden,
        Push::Hide,
        Push::LaunchRefused,
        Push::DeviceCode,
        Push::DialEnd,
        Push::SeatWake,
        Push::PadSession,
        Push::FirstPicture,
    ];

    /// The kind a host's code names; `None` past the last.
    pub fn from_code(code: u8) -> Option<Push> {
        Push::ALL.get(usize::from(code)).copied()
    }
}

/// What a push leaves for the host to hand the shell on its own thread.
pub enum Routed {
    /// The shared model took it.
    Done,
    Navigate(ConsoleEntry),
    Pads(Pads),
    Prompt(crate::Prompt),
    /// The session's end, for `Console::session_phase`.
    Ended(ConnectOutcome),
}

/// A dial that failed, as a host without core's session reports it: the sentence, the host's
/// refusal as its token, and whether the host's pin no longer matched. A token this build does
/// not know reads as an untyped failure.
#[derive(serde::Deserialize)]
struct DialEndJson {
    msg: String,
    #[serde(default)]
    refused: Option<String>,
    #[serde(default)]
    trust_rejected: bool,
}

impl DialEndJson {
    fn outcome(self) -> ConnectOutcome {
        let reason = (self.refused.as_deref()).and_then(RejectReason::from_token);
        match (self.trust_rejected, reason) {
            (true, _) => ConnectOutcome::TrustRejected(self.msg),
            (_, Some(reason)) => ConnectOutcome::Refused {
                msg: self.msg,
                reason,
            },
            _ => ConnectOutcome::ConnectFailed(self.msg),
        }
    }
}

#[derive(serde::Deserialize)]
struct SpeedJson {
    key: String,
    phase: crate::SpeedPhase,
}

#[derive(serde::Deserialize)]
struct PadSessionJson {
    req: RequestKey,
    phase: Option<crate::PadSessionPhase>,
}

#[derive(serde::Deserialize)]
struct ProfilesJson {
    fp_hex: String,
    answer: crate::ProfilesAnswer,
}

#[derive(serde::Deserialize)]
struct SeatWakeJson {
    fp_hex: String,
    id: String,
    answer: crate::SeatWake,
}

#[derive(serde::Deserialize)]
struct HiddenJson {
    fp_hex: String,
    profile: String,
    answer: crate::HiddenAnswer,
}

/// One push, from any host: `json` is the kind's shape ([`Push`]). The shared model takes it,
/// except what [`Routed`] hands back for the host's shell thread. JSON that does not parse is
/// logged and comes back `None`.
pub fn apply_push(
    h: &crate::ConsoleHandles,
    store: &SnapshotStore,
    kind: Push,
    json: &str,
) -> Option<Routed> {
    let (console, library) = (&h.console, &h.library);
    let applied = match kind {
        Push::Navigate => {
            return parse::<EntryJson>(json).map(|e| Routed::Navigate(e.into_entry()))
        }
        Push::Prompt => return parse(json).map(Routed::Prompt),
        Push::DialEnd => return parse::<DialEndJson>(json).map(|e| Routed::Ended(e.outcome())),
        Push::Pads => {
            return parse::<PadsJson>(json).map(|mut p| {
                console.set_other_devices(p.take_others());
                console.set_bluetooth_off(p.bluetooth_off);
                Routed::Pads(p.into_pads())
            })
        }
        Push::Hosts => parse(json).map(|v| console.set_hosts(v)),
        Push::Pair => parse(json).map(|v| console.set_pair(v)),
        Push::Wake => parse(json).map(|v| console.set_wake(v)),
        Push::Notice => parse(json).map(|v| console.set_notice(v)),
        Push::Speed => parse::<SpeedJson>(json).map(|v| console.advance_speed(&v.key, v.phase)),
        Push::LibraryBegin => {
            library.begin_fetch();
            Some(())
        }
        Push::LibraryPhase => parse::<PhasePush>(json).map(|v| library.set_phase(&v.req, v.phase)),
        Push::LibraryGames => parse::<GamesPush>(json).map(|v| library.set_games(&v.req, v.games)),
        Push::LibraryCached => {
            parse::<GamesPush>(json).map(|v| library.set_games_cached(&v.req, v.games))
        }
        Push::LibraryRunning => parse::<Vec<pf_client_core::library::RunningGame>>(json)
            .map(|v| library.set_running(&v)),
        Push::LibraryStale => parse(json).map(|v| library.set_stale(stale_code(v))),
        Push::Settings => parse(json).map(|v| store.set(v)),
        Push::Presets => parse::<Vec<PresetJson>>(json)
            .map(|v| store.set_presets(v.into_iter().map(Into::into).collect())),
        Push::KnownHosts => parse(json).map(|v| store.set_known_hosts(v)),
        Push::Licenses => parse(json).map(|v| console.set_licenses(v)),
        Push::PadTest => parse(json).map(|v| console.set_pad_test(v)),
        Push::LibraryDownloads => parse::<crate::DownloadsPush>(json)
            .map(|p| library.set_downloads(&p.downloads, p.grants)),
        Push::Profiles => {
            parse::<ProfilesJson>(json).map(|v| console.set_profiles(&v.fp_hex, v.answer))
        }
        Push::Hidden => parse::<HiddenJson>(json)
            .map(|v| console.set_hidden_list(&v.fp_hex, &v.profile, v.answer)),
        Push::Hide => parse(json).map(|v| console.set_hide_answer(v)),
        Push::LaunchRefused => parse(json).map(|v| console.set_launch_refused(v)),
        Push::DeviceCode => parse(json).map(|v| console.set_device_code(v)),
        Push::SeatWake => {
            parse::<SeatWakeJson>(json).map(|v| console.set_seat_wake(&v.fp_hex, &v.id, v.answer))
        }
        Push::PadSession => parse::<PadSessionJson>(json).map(|v| match v.phase {
            Some(phase) => console.advance_pad_session(&v.req, phase),
            None => console.end_pad_session(&v.req),
        }),
        Push::FirstPicture => {
            console.set_first_picture();
            Some(())
        }
    };
    applied.map(|()| Routed::Done)
}

/// The wide pictures and logos that pages have asked for since the last call, the most wanted
/// first, as `[{"id", "kind"}]`; `None` when there are none. `kind` is the title's art field that
/// serves it: `hero`, `header` or `logo`. The host answers each with [`push_picture`].
pub fn picture_asks(library: &LibraryShared) -> Option<String> {
    let asks: Vec<_> = (library.take_picture_asks().into_iter())
        .filter_map(|(id, kind)| {
            let field = picture_field(kind)?;
            Some(serde_json::json!({ "id": id, "kind": field }))
        })
        .collect();
    (!asks.is_empty()).then(|| serde_json::Value::from(asks).to_string())
}

/// The answer to one of [`picture_asks`]: the picture, encoded. Empty where there is none. A
/// `kind` that names no art field is dropped.
pub fn push_picture(library: &LibraryShared, id: &str, kind: &str, bytes: Vec<u8>) {
    let kinds = [ArtKind::Wide, ArtKind::Header, ArtKind::Logo];
    if let Some(kind) = (kinds.into_iter()).find(|k| picture_field(*k) == Some(kind)) {
        library.push_picture(id, kind, Some(bytes).filter(|b| !b.is_empty()));
    }
}

/// The art field a page's ask of `kind` is served by. A cover comes unasked.
fn picture_field(kind: ArtKind) -> Option<&'static str> {
    match kind {
        ArtKind::Cover => None,
        ArtKind::Wide => Some("hero"),
        ArtKind::Header => Some("header"),
        ArtKind::Logo => Some("logo"),
    }
}

fn parse<T: serde::de::DeserializeOwned>(json: &str) -> Option<T> {
    match serde_json::from_str(json) {
        Ok(v) => Some(v),
        Err(e) => {
            let head: String = json.chars().take(200).collect();
            tracing::error!(error = %e, json = %head, "console push did not parse");
            None
        }
    }
}

/// Every model slot a push can fill, as JSON by name, for a host's push test: two reads show
/// which slots a push moved. A read takes the take-once slots, and `fp_hex` and `profile` key
/// the answers it looks for.
#[doc(hidden)]
pub fn slots_for_test(
    h: &crate::ConsoleHandles,
    store: &SnapshotStore,
    fp_hex: &str,
    profile: &str,
) -> std::collections::BTreeMap<&'static str, String> {
    use crate::store::SettingsStore;
    fn json(v: impl serde::Serialize) -> String {
        serde_json::to_string(&v).unwrap_or_default()
    }
    let (c, lib) = (&h.console, h.library.snapshot());
    std::collections::BTreeMap::from([
        ("hosts", json(c.hosts_snapshot().0)),
        ("pair", json(c.pair())),
        ("wake", json(c.wake())),
        ("speed", json(c.speed().map(|s| s.phase))),
        ("notice", json(c.take_notice())),
        ("launch_refused", json(c.take_launch_refused())),
        ("first_picture", json(c.take_first_picture())),
        ("device_code", json(c.take_device_code())),
        ("licenses", json(c.licenses().as_deref())),
        ("pad_test", json(c.take_pad_test())),
        ("other_devices", json(c.other_devices())),
        ("bluetooth_off", json(c.bluetooth_off())),
        ("profiles", json(c.take_profiles(fp_hex))),
        ("seat_wake", json(c.take_seat_wake())),
        ("hidden", json(c.take_hidden_list(fp_hex, profile))),
        ("hide_answers", json(c.take_hide_answers())),
        ("library_phase", json(lib.phase)),
        ("library_games", json(lib.games.len())),
        ("library_stale", json(lib.stale)),
        ("library_generation", json(lib.generation)),
        ("library_status", json(h.library.status_gen())),
        ("library_downloads", json(h.library.any_live_download())),
        ("settings", json(store.load())),
        ("presets", json(store.presets())),
        ("known_hosts", json(&*store.known_hosts())),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DeviceScreen;

    /// A held card's seconds, Change order's wait and the left-out mark reach the board from a
    /// native shell.
    #[test]
    fn a_held_card_and_the_order_wait_cross_the_bridge() {
        let json = r#"{"pads": [
            {"name": "A", "key": "", "pref": 0, "id": "held:2", "number": 2, "held": 240, "waits_on": 1},
            {"name": "B", "key": "", "pref": 0, "id": "5", "number": 1},
            {"name": "C", "key": "", "pref": 0, "id": "6", "left_out": true}
        ]}"#;
        let (_, _, pads) = serde_json::from_str::<PadsJson>(json).unwrap().into_pads();
        assert_eq!((pads[0].held, pads[0].waits_on), (Some(240), Some(1)));
        assert_eq!((pads[1].held, pads[1].waits_on), (None, None));
        assert_eq!((pads[1].left_out, pads[2].left_out), (false, true));
    }

    /// A bare create claims nothing, and the browser host can read whether its page is a
    /// Samsung TV app.
    #[test]
    fn a_bare_create_starts_home_with_the_defaults() {
        let o: CreateOptions =
            serde_json::from_str(r#"{"device_name": "TV", "gpu_cache_bytes": 0, "settings": {}}"#)
                .unwrap();
        let d = &o.device;
        assert!(d.av1_ok && !d.fallback_ui && !d.pyrowave_ok && !o.profiles && !o.tizen);
        let (opts, entry, _) = o.into_console(Platform::Android);
        assert!(matches!(entry, ConsoleEntry::Home));
        assert_eq!(opts.gpu_cache_bytes, 16 << 20);
        assert!(
            !opts.prompts_unlock,
            "a host that never said so gets no prompt"
        );
        assert!(opts.languages.is_empty(), "a host that never said so");
        let o: CreateOptions = serde_json::from_str(
            r#"{"device_name": "TV", "gpu_cache_bytes": 0, "settings": {}, "prompts_unlock": true,
                "languages": ["de-AT", "en"], "tizen": true}"#,
        )
        .unwrap();
        assert!(o.tizen);
        let opts = o.into_console(Platform::Android).0;
        assert!(opts.prompts_unlock);
        assert_eq!(opts.languages, ["de-AT", "en"]);
    }

    /// The device the shell holds after a host's create JSON.
    fn device_of(create: serde_json::Value) -> crate::screens::Device {
        let o: CreateOptions = serde_json::from_value(create).unwrap();
        let opts = o.into_console(Platform::Android).0;
        let (console, library) = (
            crate::ConsoleShared::default(),
            crate::LibraryShared::default(),
        );
        let home = vec![crate::screens::Screen::Home(
            crate::screens::home::HomeScreen::new(),
        )];
        let bus = crate::ConsoleBus::default();
        (crate::shell::Shell::new(console, library, bus, opts, home).unwrap()).device
    }

    /// The vectors' create sample lands on the shell's device whole. A key left out claims
    /// nothing but AV1, and a screen sent without its safe area is safe whole.
    #[test]
    fn a_create_request_describes_the_device() {
        let d = device_of(vectors()["create"].clone());
        assert_eq!(d.platform, Platform::Android);
        assert_eq!(
            (d.name.as_str(), d.code.as_deref()),
            ("Pixel", Some("K7Q-4M2"))
        );
        assert_eq!(d.version, "9.8.7-ci65");
        let screen = |full, safe| Some(DeviceScreen { full, safe });
        assert_eq!(d.screen, screen((2400, 1080), (2320, 1080)));
        assert!(d.native_mode.is_none());
        assert!(d.tv && d.spatial && d.fallback_ui && d.system_keyboard && d.hides);
        assert!(d.pyrowave_ok && !d.av1_ok && d.hdr_no_headroom);

        let mut bare =
            serde_json::json!({"device_name": "TV", "gpu_cache_bytes": 0, "settings": {}});
        let d = device_of(bare.clone());
        assert!(d.av1_ok && d.code.is_none() && d.screen.is_none());
        assert_eq!(d.version, crate::VERSION);
        assert!(!(d.tv || d.spatial || d.fallback_ui || d.system_keyboard || d.hides));
        assert!(!(d.pyrowave_ok || d.hdr_no_headroom));
        bare["screen"] = serde_json::json!([2400, 1080]);
        assert_eq!(device_of(bare).screen, screen((2400, 1080), (2400, 1080)));
    }

    #[test]
    fn a_pair_key_enters_on_the_pair_screen() {
        let row = r#"{"key": "aa", "name": "Desk", "addr": "10.0.0.5", "port": 47989,
            "fp_hex": "", "paired": false, "saved": true, "online": true, "mgmt_port": 47990,
            "can_wake": false, "last_used": null, "os": "", "pin": null, "bound_preset": null}"#;
        let pair: EntryJson = serde_json::from_str(&format!(r#"{{"pair": {row}}}"#)).unwrap();
        assert!(matches!(pair.into_entry(), ConsoleEntry::Pair(_)));
        let both: EntryJson =
            serde_json::from_str(&format!(r#"{{"library": {row}, "pair": {row}}}"#)).unwrap();
        assert!(matches!(both.into_entry(), ConsoleEntry::Library(_)));
    }

    /// A `launch` beside `stream` names the title to connect into; null is the desktop.
    #[test]
    fn a_launch_key_turns_a_stream_entry_into_a_title() {
        let row = r#"{"key": "aa", "name": "Desk", "addr": "10.0.0.5", "port": 47989,
            "fp_hex": "aa", "paired": true, "saved": true, "online": true, "mgmt_port": 47990,
            "can_wake": false, "last_used": null, "os": "", "pin": null, "bound_preset": null}"#;
        let desk: EntryJson =
            serde_json::from_str(&format!(r#"{{"stream": {row}, "launch": null}}"#)).unwrap();
        assert!(matches!(desk.into_entry(), ConsoleEntry::Stream(_)));
        let game: EntryJson =
            serde_json::from_str(&format!(r#"{{"stream": {row}, "launch": "steam:570"}}"#))
                .unwrap();
        assert!(matches!(game.into_entry(), ConsoleEntry::Launch(_, id) if id == "steam:570"));
    }

    /// The field a host's own keyboard types into, as the host reads it.
    #[test]
    fn an_opened_field_reads_with_its_label_and_text() {
        let field = crate::screens::EditField {
            label: "PIN".into(),
            text: "12".into(),
            digits: true,
            secure: false,
        };
        assert_eq!(
            Event::EditField(field).to_json(),
            r#"{"edit_text":{"label":"PIN","text":"12","digits":true,"secure":false}}"#
        );
    }

    /// A host's keyboard closes on each field it finished, so a field that opens while
    /// editing goes on is raised again. Typing into the open one is not.
    #[test]
    fn a_field_that_hands_over_reopens_the_hosts_keyboard() {
        let mut published = Published {
            was_editing: false,
            opened: None,
            spoken: None,
            saved_gen: 0,
        };
        let field = |label: &str, text: &str| {
            Some(EditField {
                label: label.into(),
                text: text.into(),
                digits: true,
                secure: false,
            })
        };
        let mut step = |editing, field| {
            let mut out = Vec::new();
            published.field(editing, field, &mut |e: Event| out.push(e.to_json()));
            out
        };
        let open = |label: &str| {
            vec![
                format!(
                    r#"{{"edit_text":{{"label":"{label}","text":"","digits":true,"secure":false}}}}"#
                ),
                r#"{"editing":true}"#.to_string(),
            ]
        };
        assert_eq!(step(true, field("Width", "")), open("Width"));
        assert!(step(true, field("Width", "1920")).is_empty());
        assert_eq!(step(true, field("Height", "")), open("Height"));
        assert_eq!(step(false, None), [r#"{"editing":false}"#]);
        assert!(step(false, None).is_empty());
    }

    #[test]
    fn events_read_as_the_host_parses_them() {
        let step = Feel {
            pan: -1.0,
            ..Feel::pad(pf_client_core::menu_nav::MenuPulse::Move)
        };
        assert_eq!(
            Event::Feel(step).to_json(),
            concat!(
                r#"{"feel":{"cue":"move","hands":"pad","pan":-1.0,"key":"move 0 -1 1","#,
                r#""beats":[{"at":0,"len":0,"i":0.450,"s":0.750}],"#,
                r#""motors":[{"at":0,"ms":30,"low":0.000,"high":0.202}]}}"#
            )
        );
        assert_eq!(Event::Editing(true).to_json(), r#"{"editing":true}"#);
        assert_eq!(
            Event::Announce("Home \"1\"".into()).to_json(),
            r#"{"announce":"Home \"1\""}"#
        );
    }

    /// `clients/shared/console-bridge-vectors.json`: the contract Kotlin and Swift replay.
    fn vectors() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../../../clients/shared/console-bridge-vectors.json"
        ))
        .unwrap()
    }

    /// The vector file's `codes` table, each list indexed by code. A new code lands there and in
    /// both shims' callers.
    #[test]
    fn the_shared_code_table_decodes_as_named() {
        use MenuDir::*;
        let file = vectors();
        let table =
            |k: &str| -> Vec<String> { serde_json::from_value(file["codes"][k].clone()).unwrap() };
        let menu = table("menu");
        for (code, name) in menu.iter().enumerate() {
            let want = match name.as_str() {
                "up" => MenuCode::Menu(MenuEvent::Move(Up)),
                "down" => MenuCode::Menu(MenuEvent::Move(Down)),
                "left" => MenuCode::Menu(MenuEvent::Move(Left)),
                "right" => MenuCode::Menu(MenuEvent::Move(Right)),
                "confirm" => MenuCode::Menu(MenuEvent::Confirm),
                "back" => MenuCode::Menu(MenuEvent::Back),
                "secondary" => MenuCode::Menu(MenuEvent::Secondary),
                "tertiary" => MenuCode::Menu(MenuEvent::Tertiary),
                "jump_back" => MenuCode::Menu(MenuEvent::JumpBack),
                "jump_forward" => MenuCode::Menu(MenuEvent::JumpForward),
                "ok_down" => MenuCode::Ok(true),
                "ok_up" => MenuCode::Ok(false),
                "menu" => MenuCode::Menu(MenuEvent::Menu),
                "view" => MenuCode::Menu(MenuEvent::View),
                "page_back" => MenuCode::Menu(MenuEvent::PageBack),
                "page_forward" => MenuCode::Menu(MenuEvent::PageForward),
                _ => panic!("menu code {code} names {name}"),
            };
            assert_eq!(menu_code(code as u8), Some(want), "menu {code}");
        }
        let phase = table("phase");
        for (code, name) in phase.iter().enumerate() {
            use pf_client_core::connect::ConnectOutcome as O;
            let m = || "m".to_string();
            let p = phase_code(code as u8, "m");
            let decoded = match (name.as_str(), p) {
                ("connecting", Some(SessionPhase::Connecting)) => true,
                ("streaming", Some(SessionPhase::Streaming)) => true,
                ("failed", Some(SessionPhase::Ended(o))) => o == O::ConnectFailed(m()),
                ("ended", Some(SessionPhase::Ended(o))) => o == O::Ended(Some(m())),
                ("reconnecting", Some(SessionPhase::Reconnecting(msg))) => msg == "m",
                ("awaiting_approval", Some(SessionPhase::AwaitingApproval(_))) => true,
                ("retired", None) => true,
                _ => panic!("phase code {code} names {name}"),
            };
            assert!(decoded, "phase {code} is {name}");
        }
        assert!(matches!(
            phase_code(3, ""),
            Some(SessionPhase::Ended(
                pf_client_core::connect::ConnectOutcome::Ended(None)
            ))
        ));
        let stale = table("stale");
        for (code, name) in stale.iter().enumerate() {
            let want = match name.as_str() {
                "fresh" => Stale::No,
                "waking" => Stale::Waking,
                "offline" => Stale::Offline,
                _ => panic!("stale code {code} names {name}"),
            };
            assert_eq!(stale_code(code as u8), want, "stale {code}");
        }
        for code in 0..=u8::MAX {
            let known = |n: usize| usize::from(code) < n;
            assert_eq!(menu_code(code).is_some(), known(menu.len()), "menu {code}");
            let phase_known = phase_code(code, "").is_some();
            let retired = phase.get(usize::from(code)).is_some_and(|n| n == "retired");
            assert_eq!(phase_known, known(phase.len()) && !retired, "phase {code}");
            if !known(stale.len()) {
                assert_eq!(stale_code(code), Stale::No, "stale {code}");
            }
        }
    }

    /// The pointer and key codes Kotlin and Swift send. A new code lands here and in both
    /// shims' callers.
    #[test]
    fn codes_decode_to_the_documented_inputs() {
        let (x, y, dy) = (1.0, 2.0, 3.0);
        let pointer = [
            PointerInput::Move { x, y },
            PointerInput::Down {
                x,
                y,
                button: PointerButton::Primary,
                touch: false,
            },
            PointerInput::Up {
                x,
                y,
                button: PointerButton::Primary,
            },
            PointerInput::Down {
                x,
                y,
                button: PointerButton::Secondary,
                touch: false,
            },
            PointerInput::Wheel { x, y, dy },
            PointerInput::Cancel,
            PointerInput::Down {
                x,
                y,
                button: PointerButton::Primary,
                touch: true,
            },
        ];
        for (kind, input) in pointer.into_iter().enumerate() {
            assert_eq!(pointer_code(kind as u8, x, y, dy), Some(input));
        }

        let keys = [
            Key::Left,
            Key::Right,
            Key::Up,
            Key::Down,
            Key::Return,
            Key::Space,
            Key::Escape,
            Key::Backspace,
            Key::PageUp,
            Key::PageDown,
            Key::Tab,
            Key::Y,
            Key::X,
        ];
        for (code, key) in keys.into_iter().enumerate() {
            assert_eq!(key_code(code as u8), Some(key));
        }

        for code in 0..=u8::MAX {
            let known = |n: usize| usize::from(code) < n;
            assert_eq!(pointer_code(code, x, y, dy).is_some(), known(pointer.len()));
            assert_eq!(key_code(code).is_some(), known(keys.len()), "key {code}");
        }
    }

    /// The variant names serde's derive gives `ConsoleCmd`, as it hands them to
    /// `deserialize_enum`.
    fn command_names() -> &'static [&'static str] {
        struct Names(&'static [&'static str]);
        impl<'de> serde::Deserializer<'de> for &mut Names {
            type Error = serde::de::value::Error;
            fn deserialize_any<V: serde::de::Visitor<'de>>(
                self,
                _: V,
            ) -> Result<V::Value, Self::Error> {
                Err(serde::de::Error::custom("not an enum"))
            }
            fn deserialize_enum<V: serde::de::Visitor<'de>>(
                self,
                _: &'static str,
                variants: &'static [&'static str],
                _: V,
            ) -> Result<V::Value, Self::Error> {
                self.0 = variants;
                Err(serde::de::Error::custom("listed"))
            }
            serde::forward_to_deserialize_any! {
                bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
                byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map
                struct identifier ignored_any
            }
        }
        let mut names = Names(&[]);
        let _ = <crate::ConsoleCmd as serde::Deserialize>::deserialize(&mut names);
        names.0
    }

    /// The console is the producer: each sample is exactly what serde sends, and every
    /// variant has one.
    #[test]
    fn every_command_has_a_sample_serde_sends_verbatim() {
        let file = vectors();
        let mut sampled = std::collections::BTreeSet::new();
        for s in file["commands"].as_array().unwrap() {
            let cmd: crate::ConsoleCmd =
                serde_json::from_value(s.clone()).unwrap_or_else(|e| panic!("{s}: {e}"));
            assert_eq!(serde_json::to_value(&cmd).unwrap(), *s, "{cmd:?}");
            let name = s
                .as_str()
                .or_else(|| s.as_object()?.keys().next().map(String::as_str))
                .unwrap();
            assert!(sampled.insert(name), "two samples for {name}");
        }
        let all: std::collections::BTreeSet<&str> = command_names().iter().copied().collect();
        assert_eq!(sampled, all);
    }

    /// A keyed push carries its command's `req` verbatim, which is how a producer stamps it.
    #[test]
    fn keyed_pushes_carry_their_commands_req() {
        let file = vectors();
        let commands = file["commands"].as_array().unwrap();
        let req_of = |name: &str| commands.iter().find_map(|c| c.get(name)).unwrap()["req"].clone();
        for (model, command) in [
            ("PairStatus", "Pair"),
            ("WakeStatus", "Wake"),
            ("PhasePush", "FetchLibrary"),
            ("GamesPush", "FetchLibrary"),
        ] {
            let req = req_of(command);
            let key: RequestKey = serde_json::from_value(req.clone()).unwrap();
            assert!(key.epoch > 0, "{command} carries a minted key");
            for s in file["models"][model].as_array().unwrap() {
                assert_eq!(s["req"], req, "{model} answers {command}");
            }
        }
    }

    /// Each push code names its kind as the vectors' `codes.push` does, and each kind takes its
    /// sample from `pushes`. A code past the list and JSON that does not parse are refused.
    #[test]
    fn every_push_kind_takes_its_sample() {
        let file = vectors();
        let names: Vec<String> = serde_json::from_value(file["codes"]["push"].clone()).unwrap();
        assert_eq!(names.len(), Push::ALL.len());
        let pushes = file["pushes"].as_object().unwrap();
        assert_eq!(pushes.len(), names.len(), "one sample per kind");
        let model = || {
            let store = SnapshotStore::new(Settings::default(), Vec::new());
            (crate::ConsoleHandles::new(), store)
        };
        for (code, (kind, name)) in Push::ALL.iter().zip(&names).enumerate() {
            assert_eq!(*kind as usize, code, "{kind:?}");
            assert_eq!(Push::from_code(code as u8), Some(*kind));
            let camel: String = (name.split('_'))
                .map(|w| w[..1].to_uppercase() + &w[1..])
                .collect();
            assert_eq!(format!("{kind:?}"), camel, "push {code}");
            let sample = pushes[name].to_string();
            let (h, store) = model();
            assert!(
                apply_push(&h, &store, *kind, &sample).is_some(),
                "{name} takes {sample}"
            );
        }
        assert_eq!(Push::from_code(names.len() as u8), None);
        let (h, store) = model();
        assert!(apply_push(&h, &store, Push::Hosts, "not json").is_none());
    }

    /// A pad session push moves the card its command raised, `null` drops it, and a push under
    /// another request moves nothing.
    #[test]
    fn a_pad_session_push_moves_its_own_card() {
        use crate::{model::PadSessionStatus, PadSessionPhase};
        let store = SnapshotStore::new(Settings::default(), Vec::new());
        let h = crate::ConsoleHandles::new();
        let sample = vectors()["pushes"]["pad_session"].clone();
        let req: RequestKey = serde_json::from_value(sample["req"].clone()).unwrap();
        h.console.put_pad_session(Some(PadSessionStatus {
            req,
            name: "Desk".into(),
            phase: PadSessionPhase::Connecting,
            sound: None,
        }));
        let push = |json: serde_json::Value| {
            apply_push(&h, &store, Push::PadSession, &json.to_string()).expect("it parses");
            let card = h.console.pad_session_unless(&None).flatten();
            card.map(|p| p.phase)
        };
        let other = serde_json::json!({"req": {"host": "ab12", "epoch": 7}, "phase": null});
        assert_eq!(push(other), Some(PadSessionPhase::Connecting));
        let leave = Some("Hold Start and Select to leave.".to_string());
        assert_eq!(push(sample.clone()), Some(PadSessionPhase::Live { leave }));
        let ended = serde_json::json!({"req": sample["req"], "phase": null});
        assert_eq!(push(ended), None);
    }

    /// Each ask leaves once, named by its art field. The answer comes back under that name: bytes,
    /// or none for a picture the host does not have. An unknown name answers nothing.
    #[test]
    fn a_picture_ask_is_answered_under_its_art_field() {
        use ArtKind::{Header, Logo, Wide};
        let library = LibraryShared::default();
        assert_eq!(picture_asks(&library), None, "no page yet");
        let size = (1920.0, 1080.0);
        let lacks = [Wide, Header, Logo].map(|kind| ("a".to_string(), kind, [size; 2]));
        library.ask_pictures(lacks.to_vec());
        let asks: serde_json::Value =
            serde_json::from_str(&picture_asks(&library).unwrap()).unwrap();
        let want =
            ["hero", "header", "logo"].map(|kind| serde_json::json!({"id": "a", "kind": kind}));
        assert_eq!(asks, serde_json::json!(want));
        assert_eq!(picture_asks(&library), None, "taken once");
        push_picture(&library, "a", "hero", b"wide".to_vec());
        push_picture(&library, "a", "logo", Vec::new());
        push_picture(&library, "a", "portrait", b"cover".to_vec());
        push_picture(&library, "b", "hero", b"unasked".to_vec());
        let bytes = |kind| library.take_picture("a", kind, size);
        assert_eq!(bytes(Wide).flatten().as_deref(), Some(&b"wide"[..]));
        assert_eq!(bytes(Logo), Some(None), "the host has none");
        assert_eq!(bytes(Header), None, "still out");
        assert_eq!(library.take_picture("b", Wide, size), None);
    }

    /// A failed dial reads as core's outcome: a known refusal by its reason, a token this build
    /// does not know as an untyped failure, and a pin that no longer matches as such.
    #[test]
    fn a_failed_dial_reads_as_its_kind() {
        let store = SnapshotStore::new(Settings::default(), Vec::new());
        let h = crate::ConsoleHandles::new();
        let end = |json: &str| match apply_push(&h, &store, Push::DialEnd, json) {
            Some(Routed::Ended(o)) => o,
            _ => panic!("{json} is a dial's end"),
        };
        let sample = vectors()["pushes"]["dial_end"].to_string();
        assert_eq!(
            end(&sample),
            ConnectOutcome::Refused {
                msg: "Wrong password.".into(),
                reason: RejectReason::ProfileLocked,
            }
        );
        assert_eq!(
            end(r#"{"msg": "No answer.", "refused": "timeout"}"#),
            ConnectOutcome::ConnectFailed("No answer.".into())
        );
        assert_eq!(
            end(r#"{"msg": "Changed.", "refused": "crypto", "trust_rejected": true}"#),
            ConnectOutcome::TrustRejected("Changed.".into())
        );
    }

    /// A hidden list reads every `HiddenAnswer` sample under its host and profile.
    #[test]
    fn a_hidden_push_reads_every_answer_sample() {
        let file = vectors();
        for answer in file["models"]["HiddenAnswer"].as_array().unwrap() {
            let push = serde_json::json!({"fp_hex": "ab12", "profile": "p", "answer": answer});
            let (h, store) = (
                crate::ConsoleHandles::new(),
                SnapshotStore::new(Settings::default(), Vec::new()),
            );
            let routed = apply_push(&h, &store, Push::Hidden, &push.to_string());
            assert!(matches!(routed, Some(Routed::Done)), "{push}");
        }
    }

    /// Every key of `want` comes back in `got` with its value; `got` may add defaults.
    fn keeps(want: &serde_json::Value, got: &serde_json::Value) -> bool {
        use serde_json::Value::{Array, Object};
        match (want, got) {
            (Object(w), Object(g)) => w.iter().all(|(k, v)| g.get(k).is_some_and(|g| keeps(v, g))),
            (Array(w), Array(g)) => w.len() == g.len() && w.iter().zip(g).all(|(w, g)| keeps(w, g)),
            _ => want == got,
        }
    }

    fn read_back<T: serde::Serialize + serde::de::DeserializeOwned>(
        sample: &serde_json::Value,
    ) -> serde_json::Value {
        let v: T =
            serde_json::from_value(sample.clone()).unwrap_or_else(|e| panic!("{sample}: {e}"));
        serde_json::to_value(v).unwrap()
    }

    /// The hosts are the producers: each sample parses, and no key in it is one the type drops.
    #[test]
    fn every_pushed_model_keeps_its_sample() {
        let file = vectors();
        for (model, samples) in file["models"].as_object().unwrap() {
            for s in samples.as_array().unwrap() {
                let got = match model.as_str() {
                    "PairStatus" => read_back::<crate::PairStatus>(s),
                    "WakeStatus" => read_back::<crate::WakeStatus>(s),
                    "SpeedPhase" => read_back::<crate::SpeedPhase>(s),
                    "ProfilesAnswer" => read_back::<crate::ProfilesAnswer>(s),
                    "SeatWake" => read_back::<crate::SeatWake>(s),
                    "HiddenAnswer" => read_back::<crate::HiddenAnswer>(s),
                    "HideAnswer" => read_back::<crate::HideAnswer>(s),
                    "PhasePush" => read_back::<PhasePush>(s),
                    "GamesPush" => read_back::<GamesPush>(s),
                    "DownloadsPush" => read_back::<crate::DownloadsPush>(s),
                    "PadsJson" => read_back::<PadsJson>(s),
                    "Settings" => read_back::<Settings>(s),
                    "HostRow" => read_back::<HostRow>(s),
                    _ => panic!("no type reads {model}"),
                };
                assert!(keeps(s, &got), "{model}: {s} reads back as {got}");
            }
        }
        let doc = &file["models"]["Settings"][0];
        let settings: Settings = serde_json::from_value(doc.clone()).unwrap();
        for key in file["settings_extra_keys"].as_array().unwrap() {
            let key = key.as_str().unwrap();
            assert_eq!(
                settings.extra.get(key),
                Some(&doc[key]),
                "{key} rides Settings::extra"
            );
        }
    }
}
