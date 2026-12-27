// One source of truth for the client's UserDefaults / @AppStorage keys. A magic-string key
// duplicated across a setting's writer (a Settings @AppStorage) and reader (e.g. a stream view
// reading UserDefaults) splits silently on a typo — the setting just stops taking effect. These
// live in the dependency-free PunktfunkShared module (re-exported by PunktfunkKit) because the app,
// the kit's views, AND the widget extension all read them — the widget needs `DefaultsKey.hosts`.

import Foundation

/// Persisted-setting keys. The string VALUES are stable on disk — rename the symbol freely, but
/// never the string (it would orphan everyone's saved value).
public enum DefaultsKey {
    public static let streamWidth = "punktfunk.width"
    public static let streamHeight = "punktfunk.height"
    public static let streamHz = "punktfunk.hz"
    /// Match-window resolution policy: when on, the stream mode FOLLOWS the session view — the
    /// connect asks for the view's pixel size and a mid-session resize (a windowed macOS window,
    /// an iPad Stage Manager / Split View scene) renegotiates the host's virtual display +
    /// encoder (`PunktfunkConnection.requestMode`), so a windowed session streams
    /// native-resolution pixels instead of scaling. Off (default): the explicit
    /// `streamWidth`/`streamHeight` are used and never auto-resized (a fullscreen session is
    /// native either way, so this degenerates to Auto-native there). Read per session by the
    /// stream views' `MatchWindowFollower`.
    public static let matchWindow = "punktfunk.matchWindow"
    /// Render-resolution multiplier (a `RenderScale` value, default 1.0): the client asks the host
    /// to render/encode at `chosen resolution × scale`, then the presenter downscales the larger
    /// decoded frame to this display, luma through a Lanczos pass (`lumaForTarget`). > 1
    /// supersamples (sharper, at the cost of more bandwidth AND client decode — both grow ∝
    /// scale²); < 1 renders below native for a weak host GPU / constrained link (the presenter
    /// upscales). The host sees a larger or smaller `Mode`, and Automatic bitrate scales with
    /// it; above 1x the connect also names the 1x view, and a host that reads it scales down
    /// before encoding (`RenderScale`). Clamped even + to the codec's max dimension at connect.
    /// Applies to the fixed mode and the match-window path.
    public static let renderScale = "punktfunk.renderScale"
    /// How a frame whose shape differs from the view fills it: a `VideoFit` raw value, `"fit"`
    /// (default, bars), `"crop"` or `"stretch"`. The cross-client `video_fit` key.
    public static let videoFit = "punktfunk.videoFit"
    /// `"this"` (default) or `"all"`: a host screen on each of this Mac's displays. The
    /// cross-client `screens` key.
    public static let screens = "punktfunk.screens"
    public static let compositor = "punktfunk.compositor"
    public static let gamepadType = "punktfunk.gamepadType"
    /// "Use controller", from before player numbers: `GamepadManager` places its controller
    /// first once, then removes it.
    public static let gamepadID = "punktfunk.gamepadID"
    /// The `PunktfunkConnection.GamepadType` raw value of the last controller that was actually
    /// attached — written by `GamepadManager` whenever one becomes active, never cleared on
    /// disconnect, so a button legend keeps speaking the pad the user owns once it sleeps or
    /// disconnects. See `GamepadGlyphs`.
    public static let lastGamepadKind = "punktfunk.lastGamepadKind"
    /// Full Keyboard Access drove the keyboard when a stream last looked. An observation, not
    /// a setting: `FullKeyboardAccess.proven` writes it and nothing resets it by hand.
    public static let fullKeyboardAccess = "punktfunk.fullKeyboardAccess"
    /// The hardware keyboard reports the keys left of 1 and left of Z the wrong way round. An
    /// observation, not a setting: `ISOKeyboard` writes it.
    public static let isoKeysReversed = "punktfunk.isoKeysReversed"
    /// Forward this device's controllers to the host at all (default true). Off is for a
    /// couch whose controller reaches the host another way — USB passthrough such as
    /// VirtualHere, or a pad plugged into the host — where forwarding as well would give the
    /// host two pads for one pair of hands. Read at connect: `GamepadCapture` still runs, for the
    /// shortcuts and the escape chord, but sends nothing, so no arrival reaches the host and no
    /// virtual pad is built.
    public static let gamepadForwarding = "punktfunk.gamepadForwarding"
    /// Steam Controller 2 as-is passthrough: capture of a real SC2 → the host's virtual
    /// 28DE:1302, which the host's Steam drives directly. Two transports — CoreBluetooth against
    /// a paired pad's vendor GATT service (every platform), and raw USB HID against a wired pad
    /// or a Puck dongle (macOS only, `Sc2UsbLink`; apps elsewhere get no IOKit HID).
    /// Apple-only: the catalogue's `sc2_capture` names `apple`, and the console document files
    /// it as `android.sc2_capture` (`ConsoleSettings`). Read at connect, as `settings.sc2Capture`,
    /// beside `gamepadForwarding`: both must be on for `SessionModel` to build an `Sc2Capture`.
    /// On iOS and visionOS it is ALSO read app-lifetime, by `GamepadManager`: the same pad
    /// navigates the gamepad UI through `Sc2MenuPad` (`gamepadUIEnabled` gates that half).
    ///
    /// ⚠ The DEFAULT is off, unlike Android, which captures whenever pad forwarding is on and a
    /// pad is present: engaging this on Apple costs a permission question. While it is on, iOS
    /// asks for CoreBluetooth at launch, where the menu pad acquires. The Mac is no cheaper —
    /// `Sc2Capture` takes USB only when a pad is attached right now, so a padless Mac falls back
    /// to the radio and is asked for Bluetooth, and the USB path asks for Input Monitoring (the
    /// controller interface carries the lizard keyboard collection). Android asks only when a
    /// pad is present, so it can capture by default and cost nothing without one. Do not align
    /// the platforms without moving the prompt.
    public static let sc2Capture = "punktfunk.sc2Capture"
    /// Where a controller's SYSTEM buttons (guide + the share/QAM misc) land while streaming:
    /// `"auto"` | `"forward"` | `"local"` — the cross-client `system_buttons` key. Auto
    /// forwards on every Apple platform: the local Game Overlay is the OS's business (and on
    /// iOS 27+ the user can hand the Home button to the app in Settings), so suppressing our
    /// send would gain nothing.
    public static let systemButtons = "punktfunk.systemButtons"
    /// The cross-client `guide_gesture` value: `"auto"` | `"on"` | `"off"`. No row sets it any
    /// more; a stored value decides the Hold Select row of the default shortcuts
    /// (`Shortcuts.defaults(legacyGuideGesture:)`).
    public static let guideGesture = "punktfunk.guideGesture"
    public static let bitrateKbps = "punktfunk.bitrateKbps"
    /// Requested audio channel count: 2 (stereo), 6 (5.1) or 8 (7.1). The host clamps to what it
    /// can capture; the resolved count drives the in-core decode + AVAudioEngine layout.
    public static let audioChannels = "punktfunk.audioChannels"
    /// Requested audio format — `AudioFormatChoice`'s raw value: `"opus"` (the default), or one
    /// of the lossless rows, `"lossless441"` / `"lossless48"` / `"lossless882"` /
    /// `"lossless96"` / `"lossless1764"`.
    ///
    /// Off by default and deliberately: lossless takes 2.1–8.5 Mbps off the top of the link for
    /// stereo (three times that for 5.1, four for 7.1), OUTSIDE the ABR loop that manages the video
    /// budget, against the ~256 kbps Opus it replaces — so a user has to pick it. This row is the
    /// ONLY opt-in: the host's half (`PUNKTFUNK_AUDIO_HIRES`) defaults ON and is an
    /// opt-OUT (`=0`), so picking a lossless row here is enough on any host that has not
    /// deliberately turned the plane off. A REQUEST: the host's `resolve_audio_plane` gate may
    /// resolve the session back to Opus, and `PunktfunkConnection.resolvedAudioRateHz`/
    /// `resolvedAudioBits`/`resolvedAudioChannels` are what actually happened.
    public static let audioFormat = "punktfunk.audioFormat"
    /// Preferred video codec: `"auto"` (host decides), `"hevc"`, `"h264"`, `"av1"`, or
    /// `"pyrowave"` (the opt-in wired-LAN wavelet codec — picking it advertises AND prefers it).
    /// A soft preference — the host emits it when it can, else falls back. Drives the decoder
    /// via `Welcome.codec`.
    public static let codec = "punktfunk.codec"
    /// PyroWave quality, bits per pixel from 0.5 to 2 (default 1.6): the most a PyroWave session
    /// sends. The row shows it as the rate it needs, never as bits per pixel.
    public static let pyrowaveBpp = "punktfunk.pyrowaveBpp"
    public static let micEnabled = "punktfunk.micEnabled"
    /// The in-stream mic mute as the player last left it, on this device. Not a setting: the mute
    /// button writes it and a new session with the mic on starts from it, so a player who muted
    /// does not have to mute again. "Stream microphone" off still sends no mic at all.
    public static let micMuted = "punktfunk.micMuted"
    /// visionOS: the room places the stream's audio at its window (on, the platform's own
    /// default); off plays the game's mix straight to the ears. This device's, never a preset's.
    public static let spatialAudio = "punktfunk.spatialAudio"
    /// visionOS: how the screen bends (`ScreenCurve`). This device's, never a preset's.
    public static let screen = "punktfunk.screen"
    /// Echo cancellation for the mic uplink (on by default): playback + capture share ONE
    /// audio engine so the system voice processor can subtract what this device is playing
    /// from what its mic hears — without it a loudspeaker client feeds the game audio straight
    /// back to the host. Off = the raw two-engine capture path. macOS: an explicitly pinned
    /// speaker/mic or mic channel also bypasses it (the voice processor only follows the
    /// system default devices) — see SessionAudio's topology note.
    public static let echoCancel = "punktfunk.echoCancel"
    /// Where the stream's sound plays: an `AudioOutput` raw value, read through
    /// `EffectiveSettings.storedAudioOutput`.
    public static let audioOutput = "punktfunk.audioOutput"
    /// The switch `audioOutput` replaced: on meant both. Read only while `audioOutput` is unset.
    public static let keepHostAudio = "punktfunk.keepHostAudio"
    public static let speakerUID = "punktfunk.speakerUID"
    public static let micUID = "punktfunk.micUID"
    /// macOS: which input channel of the chosen mic device feeds the host. 0 = "Auto" (sum every
    /// channel to mono — a mic on a single input of a multi-channel interface passes at full
    /// level); n≥1 pins 1-based input channel n. Multi-channel interfaces expose the mic on ONE
    /// discrete channel, and the default N→stereo downmix grabs channels 0/1 (silence when the mic
    /// is higher up), so we fold to mono ourselves. Only meaningful for multi-channel devices.
    public static let micChannel = "punktfunk.micChannel"
    /// The user's presentation intent: "latency" (default — every frame shows as soon as the
    /// display can; jitter appears as the occasional repeat/drop) or "smooth" (a small client
    /// jitter buffer evens the cadence at the cost of added, visible display latency).
    /// Resolved once per session by SessionPresenter — see PresentPriority.
    public static let presentPriority = "punktfunk.presentPriority"
    /// Smoothness's jitter-buffer capacity in frames: 0 = Automatic (`PresentPriority.resolve`),
    /// or 1…3.
    /// Each buffered frame adds ~one refresh interval of display latency and absorbs ~one
    /// interval of arrival jitter. Only meaningful when `presentPriority` is "smooth".
    public static let smoothBuffer = "punktfunk.smoothBuffer"
    /// macOS: V-Sync the stream's presents — each decoded frame flips on the next display vsync
    /// (evenly paced, no tearing under direct scanout) instead of as soon as the GPU finishes
    /// (lowest latency — the default, OFF). Adaptive-refresh Macs present sparse input immediately
    /// and dense input once per link target. PUNKTFUNK_PRESENT_MODE=immediate|vsync|slot|adaptive
    /// overrides that path for A/B. Resolved once per session; see `PresentPolicy`.
    public static let vsync = "punktfunk.vsync"
    /// Allow variable refresh rate, a Mac setting: hand the display link a wide frame-rate RANGE
    /// (24 Hz through the stream rate, the stream rate preferred) so an adaptive-sync display can
    /// vary its physical refresh to match the stream; off fixes the link at the stream rate. On
    /// by default; a no-op on fixed-refresh displays. Read per session/reconfigure by
    /// `SessionPresenter.syncFrameRate`, which other platforms' default pacing never reaches.
    public static let allowVRR = "punktfunk.allowVRR"
    /// Request a 10-bit BT.2020 PQ (HDR10) stream. On by default; only takes effect when the host
    /// has HDR content AND this display supports HDR — otherwise the stream stays 8-bit SDR.
    public static let hdrEnabled = "punktfunk.hdrEnabled"
    /// Request a full-chroma 4:4:4 stream when this device can HARDWARE-decode it (`Stage444Probe`).
    /// Off by default; only takes effect when the host also opted in to 4:4:4 (otherwise the stream
    /// stays 4:2:0). Sharper text/UI at the cost of more bandwidth.
    public static let enable444 = "punktfunk.enable444"
    /// Advertise 10-bit WITHOUT HDR, so an SDR desktop arrives at Main10 instead of 8-bit.
    /// Off by default, and subsumed by `hdrEnabled`, which already advertises the depth.
    /// Asks nothing of the display: the panel shows the same SDR picture, banding aside.
    public static let tenBitSdr = "punktfunk.tenBitSdr"
    public static let hosts = "punktfunk.hosts"
    /// How the host grid is ordered (a `HostSort` raw value) and what it's divided by (a
    /// `HostGrouping`). Per device, never per preset: it is this device's window on its own
    /// list, not something about how a host is streamed.
    public static let hostSort = "punktfunk.hostSort"
    public static let hostGrouping = "punktfunk.hostGrouping"
    /// The settings-preset catalog (`PresetCatalog`, one JSON blob) — design
    /// client-settings-profiles.md §4.2. Lives in the APP GROUP suite with `hosts`, not with the
    /// settings: bindings and pins are fields on the host record, and an extension that can read
    /// the hosts should be able to read what they point at.
    public static let presets = "punktfunk.presets"
    /// Where the catalog lived before the rename (design/preset-rename.md): read while `presets`
    /// is absent, and left as it was for an older build.
    public static let legacyPresets = "punktfunk.profiles"
    /// Physical-mouse model (macOS): "capture" (pointer lock + relative, the default) or
    /// "desktop" (uncaptured absolute pointer) — the cross-client `mouse_mode`.
    public static let mouseMode = "punktfunk.mouseMode"
    /// Invert the scroll-wheel / two-finger-scroll direction sent to the host (both axes). Off by
    /// default: the local (natural-scrolling) sign passes through untouched. When on, the sign is
    /// negated at the connection's one outbound seam (`PunktfunkConnection.setInvertScroll`), so
    /// it flips consistently across the macOS wheel, the iOS trackpad pan, a GCMouse wheel, and the
    /// touch engine. For users whose host expects the opposite convention from their local OS
    /// preference.
    public static let invertScroll = "punktfunk.invertScroll"
    /// The in-stream quick-action ring: one JSON blob parsed by `OverlayConfig.parse` (six slots,
    /// shortcuts, the virtual pad's preset). Empty = the platform default ring. Cross-client
    /// `overlay_actions`, presetable as the whole blob.
    public static let overlayActions = "punktfunk.overlayActions"
    /// In-stream shortcuts: one JSON blob parsed by `Shortcuts.parse`. Empty = this platform's
    /// defaults, which read `guideGesture`. Cross-client `shortcuts`, presetable as the whole blob.
    public static let shortcuts = "punktfunk.shortcuts"
    /// Location-based modifier mapping (a `ModifierLayout` raw value, default `.mac`): which
    /// Windows VK each PHYSICAL modifier key forwards to the host. Only what is FORWARDED changes;
    /// the client's own shortcuts (⌘⎋ and the rest) stay on the physical key. Read per key event,
    /// from the session's settings, at the wire boundary (`InputCapture`).
    public static let modifierLayout = "punktfunk.modifierLayout"
    /// Send system chords to the host while input is captured — the cross-client
    /// `inhibit_shortcuts`, ON by default. On the SDL clients it is SDL's keyboard grab (Alt+Tab,
    /// the Windows key); macOS has no such grab from a plain app, so `InputCapture`'s keyDown
    /// monitor implements it by taking every ⌘ chord off AppKit before a menu key equivalent can
    /// fire and forwarding it instead — which is what makes ⌘Q reach the host's compositor rather
    /// than quitting the client. Off keeps the chords local (the second-screen/work preset).
    /// ⌘⎋ and any chord bound to a shortcut (by default the ⌃⌥⇧ letters) stay with the client
    /// either way; ⌃⌘F is forwarded only with it on.
    /// It applies under both mouse models, as on the SDL clients. macOS-only today; nothing reads
    /// it on iOS/tvOS.
    public static let inhibitShortcuts = "punktfunk.inhibitShortcuts"
    /// iPad: capture the mouse/trackpad pointer (pointer lock → relative movement) for games,
    /// rather than forwarding an absolute cursor position. On by default. Only meaningful on iPad
    /// with a hardware mouse/trackpad; the system grants the lock only to a full-screen, frontmost
    /// scene and silently falls back to the absolute pointer when it can't (Stage Manager / Slide
    /// Over). Read by `StreamViewController.prefersPointerLocked`.
    public static let pointerCapture = "punktfunk.pointerCapture"
    /// iPhone/iPad: how touchscreen fingers drive the host — a `TouchInputMode` raw value:
    /// "trackpad" (default: relative cursor with tap-click / two-finger-scroll gestures),
    /// "pointer" (the cursor jumps to the finger), "touch" (real multi-touch passthrough), or
    /// "off" (fingers reach the host as nothing).
    /// Read at each gesture's start by `StreamLayerUIView` (`TouchInputMode.current`).
    public static let touchMode = "punktfunk.touchMode"
    // RETIRED: `punktfunk.libraryEnabled`, the "Show game library" switch. Pairing is the only
    // gate now — the fetch authenticates with the pinned identity, so an unpaired host could
    // only ever be refused. The Rust `library_enabled` went the same way; a stored value is
    // simply ignored, on every client. Do not reintroduce the key under a new name.
    /// How the library's titles are ordered within a group — a `LibrarySortKey` stored value
    /// (`"host"` = the host's own order, the default; `"title"` A–Z; `"platform"`; `"store"`;
    /// `"recent"`; `"playtime"`).
    /// The cross-client `library_sort` key: the desktop console persists the same ids, and an
    /// unknown value reads as host order. Presentation only — a device preference, never part of
    /// a stream preset. Written by the library's sort/view bar and by the Collections screen.
    public static let librarySort = "punktfunk.librarySort"
    /// Which arrangement the console's library opens in — a `LibraryArrangement` stored value
    /// (`"grid"`, the default; `"shelf"`). The cross-client `library_view` key;
    /// unset and unknown read as grid. Presentation only. One key, two surfaces: the library's bar
    /// and the Interface settings row both write it.
    public static let libraryView = "punktfunk.libraryView"
    /// Where a bare launch opens — a `StartIn` stored value (`"hosts"` the default, `"library"`,
    /// `"stream"`). The cross-client `start_in` key; unknown reads as hosts, and with no default
    /// host every value degrades to the host list. Resolve through `StartScreen.resolve`, never by
    /// reading this alone. Presentation only — a device preference, never part of a preset.
    public static let startIn = "punktfunk.startIn"
    /// The host a bare launch opens on — a `StoredHost.id` uuid string, absent when there is none.
    /// The cross-client `default_host` key. Only half the answer: with exactly one paired host
    /// saved that host is the default with nothing written here, so `StartScreen.resolve` is the
    /// only correct reader. A dangling id falls through to that derived rule.
    public static let defaultHost = "punktfunk.defaultHost"
    /// The TOUCH library grid's grouping — `""` (none, the default), `"platform"` or `"store"`:
    /// one section per collated group. Touch-only: on the console the grouping is a PLACE
    /// (Collections), not a mode of the shelf, so there is no cross-client key for it. The sort it
    /// composes with is the shared `librarySort`. Presentation only.
    public static let libraryGroupBy = "punktfunk.libraryGroupBy"
    /// The Library tab's sections, in order: ids joined by commas, `-` before one switched off
    /// (`LibrarySectionLayout`). Empty means every section in its default order. Device-only,
    /// no cross-client key yet.
    public static let librarySections = "punktfunk.librarySections"
    /// The shelf the Library tab last showed: a `LibraryTarget.id` (`<host uuid>` or
    /// `<host uuid>#<preset id>`). A shelf whose host is gone falls back to the default host.
    public static let libraryShelf = "punktfunk.libraryShelf"
    /// macOS: take the window fullscreen while streaming and restore it on the host list. On by default.
    public static let fullscreenWhileStreaming = "punktfunk.fullscreenWhileStreaming"
    /// macOS: open the window fullscreen and keep it there on the host list — the cross-client
    /// `fullscreen_always`. Outranks `fullscreenWhileStreaming`. A device preference, never part
    /// of a stream preset.
    public static let fullscreenAlways = "punktfunk.fullscreenAlways"
    /// LEGACY (pre-tiered overlay): the old boolean stats-overlay toggle. Kept ONLY as the
    /// migration fallback `EffectiveSettings.storedStatsVerbosity` reads when `statsVerbosity` was
    /// never written (absent-or-true → .normal, explicit false → .off). Never written anymore.
    public static let hudEnabled = "punktfunk.hudEnabled"
    /// The statistics overlay tier — a `StatsVerbosity` raw value ("off"/"compact"/"normal"/
    /// "detailed"). Absent → migrated from the legacy `hudEnabled` bool (see above). The tier a
    /// session starts at: ⌃⌥⇧S (the cross-client Ctrl+Alt+Shift+S; macOS / hardware keyboard)
    /// or a three-finger tap (touch) cycles the running session only (`StatsVerbosity.next`).
    public static let statsVerbosity = "punktfunk.statsVerbosity"
    /// Which corner the statistics overlay sits in — a `HUDPlacement` raw value
    /// ("topLeading"/"topTrailing"/"bottomLeading"/"bottomTrailing"). Default top-trailing.
    public static let hudPlacement = "punktfunk.hudPlacement"
    /// The statistics overlay's size in percent, on top of the system text size (cross-client
    /// `stats_scale_pct`). Default 100.
    public static let statsScalePct = "punktfunk.statsScalePct"
    /// Show how to leave for a few seconds when a stream starts (cross-client `exit_hint`).
    /// Default on.
    public static let exitHint = "punktfunk.exitHint"
    /// The player answered the macOS 26 variable-refresh stutter notice with "Don't warn again".
    public static let vrrWarningMuted = "punktfunk.vrrWarningMuted"
    /// macOS: this Mac has seen a PS VR2, so hosts offer Start in VR with the headset off too. An
    /// observation, not a setting: `VrStreamDriver` writes it and nothing resets it by hand.
    public static let vrHeadsetSeen = "punktfunk.vrHeadsetSeen"
    /// macOS: a VR stream sends where the player looks while the host asks for it (cross-client
    /// `vr_share_gaze`). Default off.
    public static let vrShareGaze = "punktfunk.vrShareGaze"
    /// macOS: the player has answered the question that sets `vrShareGaze`. A record beside it,
    /// because the switch reads as off before the question too.
    public static let vrGazeAsked = "punktfunk.vrGazeAsked"
    /// Settings show their advanced rows (cross-client `show_advanced`). Default off; hiding a
    /// row keeps its value.
    public static let showAdvanced = "punktfunk.showAdvanced"
    /// The stats overlay's vocabulary: false (default) shows the figures Moonlight's overlay also
    /// shows, true the Advanced capture-to-glass view. Device-wide; a preset never carries it.
    public static let advancedStats = "punktfunk.advancedStats"
    /// iOS/iPadOS/macOS: front the console instead of the touch/desktop layouts.
    /// On by default; WHEN it takes over is `gamepadUIMode`. See `GamepadUIEnvironment.isActive`.
    public static let gamepadUIEnabled = "punktfunk.gamepadUIEnabled"
    /// When `gamepadUIEnabled` actually takes over: `"connected"` (the default — only while a
    /// usable controller is attached) or `"always"`,
    /// for someone who prefers the console layout with no pad in reach (a TV-connected iPad, a
    /// Mac driven from the couch). Read only while `gamepadUIEnabled` is on, which is why the
    /// settings rows hide it when the switch is off. Anything unrecognized reads as
    /// `"connected"`. A device preference, never part of a stream preset.
    public static let gamepadUIMode = "punktfunk.gamepadUIMode"
    /// The console's backdrop palette — the cross-client `ui_palette` key, an id from the
    /// console's own table (`ConsoleBridge.palettes`). A device preference, never part of a
    /// stream preset. An unknown value reads as the default: a newer client may have shipped a
    /// palette this build doesn't know.
    public static let uiPalette = "punktfunk.uiPalette"
    /// The console's sound font — the cross-client `menu_sounds` key. Only the console reads it.
    public static let menuSounds = "punktfunk.menuSounds"
    /// The cross-client `pad_rumble` key. Off, the host's rumble never reaches a controller or
    /// this device's own motor, and the console plays no menu pulses. On by default;
    /// `GamepadFeedback` and `VrStreamSession` read it per command, so a change lands mid-stream.
    /// A device preference, never part of a stream preset.
    public static let padRumble = "punktfunk.padRumble"
    /// The cross-client `keep_awake` key. On (default), a stream holds the screen awake for as
    /// long as it runs. Off, only while the player's input is recent
    /// (`PunktfunkConnection.holdsScreenAwake`), so the device's own sleep timer runs over a
    /// game left alone. Read each second mid-stream; never part of a stream preset.
    public static let keepAwake = "punktfunk.keepAwake"
    /// iPhone: ALSO play the rumble the host addresses to controller 1 (wire pad 0) on this
    /// device's own Taptic Engine — for phone-clip pads that ship without rumble motors, where
    /// the phone body is the only actuator in the player's hands. Off by default (opt-in); read
    /// once per session by `GamepadFeedback`. The toggle is shown only where the device actually
    /// has a haptic actuator (no iPad/Mac/TV).
    public static let rumbleOnDevice = "punktfunk.rumbleOnDevice"
    /// Use this device's own gyroscope as player 1's motion when the forwarded controller has
    /// none of its own — for clip-on and third-party pads without an IMU, where the device body
    /// moves with the player's hands. The rumble mirror's sibling, data flowing the other way.
    /// Off by default (opt-in); read once per session by `GamepadCapture`, whose `DeviceGyro`
    /// mirror engages only while pad 0's controller reports no rotation rate (a real gyro pad
    /// always wins). The toggle is shown only where the device has motion hardware
    /// (`DeviceGyro.isAvailable`).
    public static let gyroFromDevice = "punktfunk.gyroFromDevice"
    /// Auto-wake on connect: when connecting to a saved host that isn't advertising on mDNS, fire
    /// Wake-on-LAN and, if the dial fails, wait for it to come back before retrying (the "Waking…"
    /// overlay). On by default. Turn off if a host that's already on just isn't seen on mDNS (a
    /// routed/VPN host), so connects go straight through instead of waiting out the wake timeout.
    /// The explicit "Wake Host" action stays available regardless. Read through `@AutoWake`.
    public static let autoWake = "punktfunk.autoWake"
    /// iOS/iPadOS: keep a streaming session ALIVE when the app is backgrounded (audio background
    /// mode). Off by default: the stream freezes in the background. When on, backgrounding a
    /// live session keeps audio playing and the QUIC/pump live while DROPPING video decode, and a
    /// bounded timer (`backgroundTimeoutMinutes`) auto-disconnects if the user doesn't return. Read
    /// by ContentView's scenePhase driver. Hidden on tvOS/macOS.
    public static let backgroundKeepAlive = "punktfunk.backgroundKeepAlive"
    /// iOS/iPadOS: minutes a backgrounded keep-alive session runs before auto-disconnecting (a
    /// battery/thermal/bandwidth backstop). Default 10; the UI offers 1/5/10/30. The auto-disconnect
    /// is non-deliberate (host linger kept), so a late return reconnects fast. Read on enterBackground.
    public static let backgroundTimeoutMinutes = "punktfunk.backgroundTimeoutMinutes"
}

/// What a `DefaultsKey` reads as before anything wrote it. The app's `@AppStorage`, the console's
/// settings document and `EffectiveSettings` all start here, so a default lives once.
public enum SettingDefault {
    // Session settings (`EffectiveSettings`). A size or rate of 0 is Native.
    public static let streamWidth = 0
    public static let streamHeight = 0
    public static let streamHz = 0
    public static let matchWindow = false
    public static let bitrateKbps = 0
    /// PyroWave quality, bits per pixel; the host's own default.
    public static let pyrowaveBpp = 1.6
    public static let renderScale = 1.0
    public static let videoFit = VideoFit.fit.rawValue
    public static let screens = "this"
    public static let codec = "auto"
    public static let hdrEnabled = true
    public static let compositor = 0
    public static let audioChannels = 2
    public static let audioFormat = AudioFormatChoice.opus.rawValue
    public static let micEnabled = false
    public static let spatialAudio = true
    public static let screen = ScreenCurve.flat.rawValue
    public static let echoCancel = true
    public static let audioOutput = AudioOutput.client.rawValue
    public static let touchMode = "trackpad"
    public static let mouseMode = "capture"
    public static let invertScroll = false
    public static let overlayActions = ""
    public static let shortcuts = ""
    public static let inhibitShortcuts = true
    public static let gamepadType = 0
    public static let gamepadForwarding = true
    public static let sc2Capture = false
    public static let systemButtons = "auto"
    public static let guideGesture = "auto"
    public static let statsVerbosity = "normal"
    public static let fullscreenWhileStreaming = true
    public static let enable444 = false
    public static let tenBitSdr = false
    public static let presentPriority = "latency"
    public static let smoothBuffer = 0
    public static let vsync = false
    public static let allowVRR = true
    public static let modifierLayout = ModifierLayout.mac.rawValue
    public static let speakerUID = ""
    public static let micUID = ""
    public static let micChannel = 0
    public static let pointerCapture = true
    // App preferences, read where they are used.
    public static let padRumble = true
    public static let keepAwake = true
    public static let advancedStats = false
    public static let fullscreenAlways = false
    public static let uiPalette = "violet"
    public static let menuSounds = "original"
    public static let librarySort = ""
    public static let librarySections = ""
    public static let startIn = StartIn.hosts.stored
    public static let autoWake = true
    public static let gamepadUIEnabled = true
    public static let backgroundKeepAlive = false
    public static let backgroundTimeoutMinutes = 10
    public static let hudPlacement = "topTrailing"
    public static let statsScalePct = 100
    public static let exitHint = true
    public static let vrrWarningMuted = false
    public static let showAdvanced = false
    public static let hostSort = HostSort.added.rawValue
    public static let hostGrouping = HostGrouping.none.rawValue
    public static let rumbleOnDevice = false
    public static let gyroFromDevice = false
    public static let vrShareGaze = false

    /// What Reset removes, so each key reads as its default again: every setting, the legacy
    /// overlay switch the tier migrates from, and that the player was asked about gaze, so the app
    /// asks again. Hosts, presets, the default host, the last pad, the last mic mute, the library's
    /// place, the muted VRR notice and the seen headset are records and stay.
    public static let resetKeys: [String] = [
        DefaultsKey.streamWidth, DefaultsKey.streamHeight, DefaultsKey.streamHz,
        DefaultsKey.matchWindow, DefaultsKey.renderScale, DefaultsKey.videoFit,
        DefaultsKey.screens, DefaultsKey.compositor, DefaultsKey.gamepadType,
        DefaultsKey.gamepadForwarding, DefaultsKey.sc2Capture,
        DefaultsKey.systemButtons, DefaultsKey.guideGesture, DefaultsKey.bitrateKbps,
        DefaultsKey.audioChannels, DefaultsKey.audioFormat, DefaultsKey.codec,
        DefaultsKey.pyrowaveBpp, DefaultsKey.micEnabled, DefaultsKey.spatialAudio,
        DefaultsKey.screen, DefaultsKey.echoCancel, DefaultsKey.audioOutput,
        DefaultsKey.keepHostAudio,
        DefaultsKey.speakerUID, DefaultsKey.micUID, DefaultsKey.micChannel,
        DefaultsKey.presentPriority, DefaultsKey.smoothBuffer, DefaultsKey.vsync,
        DefaultsKey.allowVRR, DefaultsKey.hdrEnabled, DefaultsKey.enable444,
        DefaultsKey.tenBitSdr, DefaultsKey.hostSort, DefaultsKey.hostGrouping,
        DefaultsKey.mouseMode, DefaultsKey.invertScroll, DefaultsKey.overlayActions,
        DefaultsKey.shortcuts,
        DefaultsKey.modifierLayout, DefaultsKey.inhibitShortcuts, DefaultsKey.pointerCapture,
        DefaultsKey.touchMode, DefaultsKey.librarySort, DefaultsKey.libraryView,
        DefaultsKey.startIn, DefaultsKey.libraryGroupBy, DefaultsKey.librarySections,
        DefaultsKey.fullscreenWhileStreaming, DefaultsKey.fullscreenAlways,
        DefaultsKey.hudEnabled, DefaultsKey.statsVerbosity, DefaultsKey.hudPlacement,
        DefaultsKey.statsScalePct, DefaultsKey.exitHint, DefaultsKey.showAdvanced,
        DefaultsKey.advancedStats, DefaultsKey.gamepadUIEnabled, DefaultsKey.gamepadUIMode,
        DefaultsKey.uiPalette, DefaultsKey.menuSounds, DefaultsKey.padRumble,
        DefaultsKey.keepAwake,
        DefaultsKey.rumbleOnDevice, DefaultsKey.gyroFromDevice, DefaultsKey.autoWake,
        DefaultsKey.backgroundKeepAlive, DefaultsKey.backgroundTimeoutMinutes,
        DefaultsKey.vrShareGaze, DefaultsKey.vrGazeAsked,
    ]

    /// Every setting back to a fresh install's value.
    public static func resetAll(_ defaults: UserDefaults = .standard) {
        for key in resetKeys { defaults.removeObject(forKey: key) }
    }
}

extension Notification.Name {
    /// Posted by the app's Stream menu ("Release Mouse", ⌃⌥⇧Q): the key window's stream view
    /// releases input capture if it holds it. Only reachable while NOT captured (a captured
    /// session swallows the combo in InputCapture's monitor and the frozen cursor can't click
    /// menus) — it exists so the menu item is honest whenever it CAN fire, and as the shortcut's
    /// discoverable menu-bar surface.
    public static let punktfunkReleaseCapture = Notification.Name("io.unom.punktfunk.release-capture")
    /// A quick action only the stream view can run, from the dial or a shortcut: `object` is the
    /// session's connection, `userInfo["slot"]` the slot id (`release_input`, `mouse_mode`,
    /// `minimize`).
    public static let punktfunkStreamSlot = Notification.Name("io.unom.punktfunk.stream-slot")
    /// The quick-action ring's Keyboard slot: show the stream view's soft keyboard, or hide it (iOS).
    public static let punktfunkToggleSoftKeyboard = Notification.Name("io.unom.punktfunk.toggle-soft-keyboard")
    /// Asks a session to advance its stats tier; `object` is its connection, nil for every session.
    /// Posted by `StatsVerbosity.requestCycle`. The stored default does not move.
    public static let punktfunkStatsCycled = Notification.Name("io.unom.punktfunk.stats-cycled")

    /// Posted by the session view when the quick-action ring opens or closes: `object` is the
    /// session's connection, `userInfo["open"]` a Bool. The ring's buttons are SwiftUI above the video, and a grabbed pointer can
    /// never reach one. So the Mac's stream layer releases a captured mouse for as long as the
    /// ring is up, and the iPad's drops its pointer lock; both take it back on close. macOS and
    /// iOS only: a finger reaches the ring either way.
    public static let punktfunkRingOpen = Notification.Name("io.unom.punktfunk.ring-open")

    /// Posted by the app's Stream menu ("Toggle Fullscreen", ⌃⌘F) and by InputCapture's monitor
    /// when the same combo fires while input is captured with `inhibitShortcuts` off (the menu
    /// key-equivalent never reaches a captured stream view). The key window's `FullscreenController` flips the window's fullscreen
    /// state. macOS only.
    public static let punktfunkToggleFullscreen = Notification.Name("io.unom.punktfunk.toggle-fullscreen")

    /// Posted by the Live Activity's / Shortcuts' End-stream intent (`EndStreamIntent.perform`,
    /// which runs in the app's process): the app tears the active session down deliberately
    /// (quit-close the host). Same cross-process-signal pattern as `punktfunkReleaseCapture` —
    /// the intent lives in PunktfunkShared and can't reach the app's `SessionModel` directly.
    public static let punktfunkEndActiveSession = Notification.Name("io.unom.punktfunk.end-active-session")

    /// Posted by the Connect App Intent (Siri/Shortcuts) with a `punktfunk://` URL as an `NSURL`
    /// `object`: one window routes it through the SAME `.onOpenURL` handler a widget tap uses. The
    /// intent uses `openAppWhenRun`, so the app is foregrounded to receive it.
    public static let punktfunkOpenDeepLink = Notification.Name("io.unom.punktfunk.open-deep-link")
}
