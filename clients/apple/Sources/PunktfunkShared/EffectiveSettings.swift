// The settings ONE session runs on — the global defaults with the session's preset overlaid,
// resolved once at connect and read from there on (design/client-settings-profiles.md §4.2/§4.4):
//
//     effective = overlay(preset).apply(globals)
//     preset   = one-off pick (Connect with ▸)  ??  the launched title's binding
//                ??  host.presetID  ??  none
//
// Session readers read their own session's copy: `PunktfunkConnection.settings` in the kit,
// `SessionModel.settings` in the app. Never the globals mid-session, and never another window's.
//
// Only SESSION-CONSUMED values live here. Pure app-level preferences — the
// gamepad-UI switch, HUD placement, auto-wake, background keep-alive — stay plain `@AppStorage`
// where they are read: they are about the app, not about a stream.

import Foundation

public struct EffectiveSettings: Equatable, Sendable {
    // Tier P — presetable (design §3). A size or rate of 0 is Native, resolved by `streamMode`.
    public var width = SettingDefault.streamWidth
    public var height = SettingDefault.streamHeight
    public var refreshHz = SettingDefault.streamHz
    public var matchWindow = SettingDefault.matchWindow
    public var bitrateKbps = SettingDefault.bitrateKbps
    /// PyroWave quality, bits per pixel (`DefaultsKey.pyrowaveBpp`).
    public var pyrowaveBpp = SettingDefault.pyrowaveBpp
    public var renderScale = SettingDefault.renderScale
    /// A `VideoFit` raw value; unknown reads as fit.
    public var videoFit = SettingDefault.videoFit
    /// `"all"`: a host screen on each display; anything else is this one.
    public var screens = SettingDefault.screens
    /// A preset's `host_screen`, the Hello's screen wish. Empty, as no global writes it, is the
    /// pick on the host's card.
    public var hostScreen = ""
    public var codec = SettingDefault.codec
    public var hdrEnabled = SettingDefault.hdrEnabled
    public var compositor = SettingDefault.compositor
    public var audioChannels = SettingDefault.audioChannels
    /// An `AudioFormatChoice` raw value; `SettingDefault.audioFormat` decides the default.
    public var audioFormat = SettingDefault.audioFormat
    public var micEnabled = SettingDefault.micEnabled
    public var echoCancel = SettingDefault.echoCancel
    /// An `AudioOutput` raw value; `audioOutputChoice` resolves it.
    public var audioOutput = SettingDefault.audioOutput
    public var touchMode = SettingDefault.touchMode
    public var mouseMode = SettingDefault.mouseMode
    public var invertScroll = SettingDefault.invertScroll
    /// Cross-client `overlay_actions`: the ring blob, empty = the platform default.
    public var overlayActions = SettingDefault.overlayActions
    /// Cross-client `shortcuts`: the shortcuts blob, empty = this platform's defaults.
    public var shortcuts = SettingDefault.shortcuts
    /// Cross-client `inhibit_shortcuts`: system chords reach the host while input is captured.
    /// See `DefaultsKey.inhibitShortcuts` — on macOS this is the ⌘-chord passthrough.
    public var inhibitShortcuts = SettingDefault.inhibitShortcuts
    public var gamepadType = SettingDefault.gamepadType
    public var gamepadForwarding = SettingDefault.gamepadForwarding
    /// Steam Controller 2 as-is passthrough (`DefaultsKey.sc2Capture`). Read at connect beside
    /// `gamepadForwarding`. Deliberately NOT presetable (no overlay field): the toggle is about
    /// hardware this device captures, not about how a host is streamed.
    public var sc2Capture = SettingDefault.sc2Capture
    /// Cross-client `system_buttons`: "auto" | "forward" | "local".
    public var systemButtons = SettingDefault.systemButtons
    /// The retired `guide_gesture` ("auto" | "on" | "off"): it decides the Hold Select row of
    /// the default shortcuts.
    public var guideGesture = SettingDefault.guideGesture
    /// A `StatsVerbosity` raw value; the enum lives in PunktfunkKit, which this module can't see.
    public var statsVerbosity = SettingDefault.statsVerbosity
    public var statsScalePct = SettingDefault.statsScalePct
    public var fullscreenWhileStreaming = SettingDefault.fullscreenWhileStreaming
    public var enable444 = SettingDefault.enable444
    /// Cross-client `ten_bit_sdr`. Subsumed by `hdrEnabled`, which advertises the depth already.
    public var tenBitSdr = SettingDefault.tenBitSdr
    public var presentPriority = SettingDefault.presentPriority
    public var smoothBuffer = SettingDefault.smoothBuffer
    public var vsync = SettingDefault.vsync
    public var allowVRR = SettingDefault.allowVRR
    public var modifierLayout = SettingDefault.modifierLayout
    // Tier G — this device's endpoints and hardware. Session-consumed, so they ride along, but
    // never presetable: a preset is about how a host is streamed, not about which speaker this
    // Mac uses.
    public var speakerUID = SettingDefault.speakerUID
    public var micUID = SettingDefault.micUID
    public var micChannel = SettingDefault.micChannel
    public var pointerCapture = SettingDefault.pointerCapture
    public var spatialAudio = SettingDefault.spatialAudio
    /// The preset this resolution came from, when one applied. The HUD names it
    /// (`SessionModel.hudFacts`) and the dial sends it to the host (`preset_id` / `preset_name`).
    public var presetID: String?
    public var presetName: String?
    /// The preset's `#RRGGBB` chip colour (`StreamPreset.accent`).
    public var presetAccent: String?

    public init() {}

    /// The global defaults, as every `@AppStorage` in the settings surface sees them. Callers
    /// pass `.standard`: settings are per-device, unlike the App-Group-shared host store.
    public init(defaults: UserDefaults) {
        func int(_ key: String, _ fallback: Int) -> Int {
            defaults.object(forKey: key) as? Int ?? fallback
        }
        func dbl(_ key: String, _ fallback: Double) -> Double {
            defaults.object(forKey: key) as? Double ?? fallback
        }
        func bool(_ key: String, _ fallback: Bool) -> Bool {
            defaults.object(forKey: key) as? Bool ?? fallback
        }
        func str(_ key: String, _ fallback: String) -> String {
            defaults.string(forKey: key) ?? fallback
        }
        width = int(DefaultsKey.streamWidth, width)
        height = int(DefaultsKey.streamHeight, height)
        refreshHz = int(DefaultsKey.streamHz, refreshHz)
        matchWindow = bool(DefaultsKey.matchWindow, matchWindow)
        bitrateKbps = int(DefaultsKey.bitrateKbps, bitrateKbps)
        pyrowaveBpp = dbl(DefaultsKey.pyrowaveBpp, pyrowaveBpp)
        renderScale = dbl(DefaultsKey.renderScale, renderScale)
        videoFit = str(DefaultsKey.videoFit, videoFit)
        screens = str(DefaultsKey.screens, screens)
        codec = str(DefaultsKey.codec, codec)
        hdrEnabled = bool(DefaultsKey.hdrEnabled, hdrEnabled)
        compositor = int(DefaultsKey.compositor, compositor)
        audioChannels = int(DefaultsKey.audioChannels, audioChannels)
        audioFormat = str(DefaultsKey.audioFormat, audioFormat)
        micEnabled = bool(DefaultsKey.micEnabled, micEnabled)
        echoCancel = bool(DefaultsKey.echoCancel, echoCancel)
        audioOutput = Self.storedAudioOutput(defaults)
        touchMode = str(DefaultsKey.touchMode, touchMode)
        mouseMode = str(DefaultsKey.mouseMode, mouseMode)
        invertScroll = bool(DefaultsKey.invertScroll, invertScroll)
        overlayActions = str(DefaultsKey.overlayActions, overlayActions)
        shortcuts = str(DefaultsKey.shortcuts, shortcuts)
        inhibitShortcuts = bool(DefaultsKey.inhibitShortcuts, inhibitShortcuts)
        gamepadType = int(DefaultsKey.gamepadType, gamepadType)
        gamepadForwarding = bool(DefaultsKey.gamepadForwarding, gamepadForwarding)
        sc2Capture = bool(DefaultsKey.sc2Capture, sc2Capture)
        systemButtons = str(DefaultsKey.systemButtons, systemButtons)
        guideGesture = str(DefaultsKey.guideGesture, guideGesture)
        statsVerbosity = Self.storedStatsVerbosity(defaults)
        statsScalePct = int(DefaultsKey.statsScalePct, statsScalePct)
        fullscreenWhileStreaming = bool(
            DefaultsKey.fullscreenWhileStreaming, fullscreenWhileStreaming)
        enable444 = bool(DefaultsKey.enable444, enable444)
        tenBitSdr = bool(DefaultsKey.tenBitSdr, tenBitSdr)
        presentPriority = str(DefaultsKey.presentPriority, presentPriority)
        smoothBuffer = int(DefaultsKey.smoothBuffer, smoothBuffer)
        vsync = bool(DefaultsKey.vsync, vsync)
        allowVRR = bool(DefaultsKey.allowVRR, allowVRR)
        modifierLayout = str(DefaultsKey.modifierLayout, modifierLayout)
        speakerUID = str(DefaultsKey.speakerUID, speakerUID)
        micUID = str(DefaultsKey.micUID, micUID)
        micChannel = int(DefaultsKey.micChannel, micChannel)
        pointerCapture = bool(DefaultsKey.pointerCapture, pointerCapture)
        spatialAudio = bool(DefaultsKey.spatialAudio, spatialAudio)
    }

    /// The audio output as stored, else the pre-choice `keepHostAudio` switch: on was both.
    public static func storedAudioOutput(_ defaults: UserDefaults) -> String {
        if let raw = defaults.string(forKey: DefaultsKey.audioOutput) { return raw }
        return defaults.bool(forKey: DefaultsKey.keepHostAudio)
            ? AudioOutput.both.rawValue : SettingDefault.audioOutput
    }

    /// The stats tier as stored, migrating the pre-tier `hudEnabled` bool: written once, here,
    /// because the tier and the resolved settings disagreeing about a legacy install is a bug
    /// nobody would see until an old device upgraded.
    public static func storedStatsVerbosity(_ defaults: UserDefaults) -> String {
        if let raw = defaults.string(forKey: DefaultsKey.statsVerbosity) { return raw }
        if let legacy = defaults.object(forKey: DefaultsKey.hudEnabled) as? Bool, !legacy {
            return "off"
        }
        return SettingDefault.statsVerbosity
    }

    /// The `system_buttons` policy resolved for this platform: forward the raw guide (and
    /// share/QAM misc) presses? Auto = forward on every Apple platform — where the OS shows
    /// its own overlay for the press that is the OS's business, and suppressing our send
    /// would only break users who handed the button to the app (iOS 27's Home-button
    /// setting; macOS with the gestures claimed).
    public var systemButtonsForward: Bool {
        switch systemButtons {
        case "local": return false
        default: return true
        }
    }

    /// This device's shortcuts: the stored blob, or the platform's defaults. Hold Select for
    /// Guide is a default off macOS: iOS keeps the Home press by default, and tvOS never
    /// delivers it.
    public var resolvedShortcuts: Shortcuts {
        #if os(macOS)
        Shortcuts.resolve(shortcuts, client: .mac, legacyGuideGesture: guideGesture)
        #else
        Shortcuts.resolve(shortcuts, client: .apple, legacyGuideGesture: guideGesture)
        #endif
    }

    /// These settings for a pad session. Its controllers are all it sends, so they are forwarded
    /// whatever the stream's setting says. Of the shortcuts only a controller's own stay, and of
    /// those the ones that need no picture: End stream leaves the session, Guide and Quick Access
    /// press a button on the host's controller. A player whose shortcuts give a controller no way
    /// to leave gets the platform's defaults.
    public var forPadSession: EffectiveSettings {
        var s = self
        s.gamepadForwarding = true
        if s.padLeaveTrigger == nil { s.shortcuts = "" }
        let acts: [Shortcuts.Action] = [.slot(.endStream), .slot(.guide), .slot(.qam)]
        s.shortcuts = Shortcuts(
            bindings: s.resolvedShortcuts.bindings.filter {
                $0.trigger.device == .pad && acts.contains($0.action)
            }
        ).toJSON()
        return s
    }

    /// What a controller presses to end a session; nil when no shortcut does.
    public var padLeaveTrigger: Shortcuts.Trigger? {
        resolvedShortcuts.trigger(for: .slot(.endStream), device: .pad)
    }

    /// The one resolution seam: this overlay on top of these settings. Pure — no store reads, no
    /// clock — so it is testable field by field. A `.some` that happens to equal the base is a
    /// legitimate PIN: it keeps its value when the global later moves.
    public func applying(_ overlay: SettingsOverlay) -> EffectiveSettings {
        var s = self
        if let v = overlay.width { s.width = v }
        if let v = overlay.height { s.height = v }
        if let v = overlay.refreshHz { s.refreshHz = v }
        if let v = overlay.matchWindow { s.matchWindow = v }
        if let v = overlay.bitrateKbps { s.bitrateKbps = v }
        if let v = overlay.pyrowaveBpp { s.pyrowaveBpp = v }
        if let v = overlay.renderScale { s.renderScale = v }
        if let v = overlay.videoFit { s.videoFit = v }
        if let v = overlay.screens { s.screens = v }
        if let v = overlay.hostScreen { s.hostScreen = v }
        if let v = overlay.codec { s.codec = v }
        if let v = overlay.hdrEnabled { s.hdrEnabled = v }
        if let v = overlay.compositor { s.compositor = v }
        if let v = overlay.audioChannels { s.audioChannels = v }
        if let v = overlay.audioFormat { s.audioFormat = v }
        if let v = overlay.micEnabled { s.micEnabled = v }
        if let v = overlay.echoCancel { s.echoCancel = v }
        if let v = overlay.audioOutput { s.audioOutput = v }
        if let v = overlay.touchMode { s.touchMode = v }
        if let v = overlay.mouseMode { s.mouseMode = v }
        if let v = overlay.invertScroll { s.invertScroll = v }
        if let v = overlay.overlayActions { s.overlayActions = v }
        if let v = overlay.shortcuts { s.shortcuts = v }
        if let v = overlay.inhibitShortcuts { s.inhibitShortcuts = v }
        if let v = overlay.gamepadType { s.gamepadType = v }
        if let v = overlay.gamepadForwarding { s.gamepadForwarding = v }
        if let v = overlay.systemButtons { s.systemButtons = v }
        if let v = overlay.guideGesture { s.guideGesture = v }
        if let v = overlay.statsVerbosity { s.statsVerbosity = v }
        if let v = overlay.statsScalePct { s.statsScalePct = v }
        if let v = overlay.fullscreenWhileStreaming { s.fullscreenWhileStreaming = v }
        if let v = overlay.enable444 { s.enable444 = v }
        if let v = overlay.tenBitSdr { s.tenBitSdr = v }
        if let v = overlay.presentPriority { s.presentPriority = v }
        if let v = overlay.smoothBuffer { s.smoothBuffer = v }
        if let v = overlay.vsync { s.vsync = v }
        if let v = overlay.allowVRR { s.allowVRR = v }
        if let v = overlay.modifierLayout { s.modifierLayout = v }
        return s
    }

    /// The whole resolution, in one call, in the precedence every client shares:
    /// **one-off pick ?? host binding ?? none**. A dangling id — a preset deleted out from under
    /// a binding, a link naming one that no longer exists — resolves as none: never an error,
    /// never a blocked connect (§4.4).
    public static func resolve(
        host: StoredHost?, selection: PresetSelection = .inherit, launch: String? = nil,
        catalog: PresetCatalog? = nil, defaults: UserDefaults = .standard
    ) -> EffectiveSettings {
        let base = EffectiveSettings(defaults: defaults)
        let preset: StreamPreset? = {
            switch selection {
            case .defaults:
                return nil
            case .preset(let id):
                return (catalog ?? PresetCatalog.load()).preset(id: id)
            case .inherit:
                guard let host else { return nil }
                return (catalog ?? PresetCatalog.load()).binding(for: host, launch: launch)
            }
        }()
        var out = base
        if let preset {
            out = base.applying(preset.overrides)
            out.presetID = preset.id
            out.presetName = preset.name
            out.presetAccent = preset.accent
        }
        // Settings hides the picked size under Match window, so a connect never asks for it.
        if out.matchWindow { (out.width, out.height) = (0, 0) }
        return out
    }
}

// MARK: - Audio format

/// The audio format a session ASKS the host for (`DefaultsKey.audioFormat`) — one choice rather
/// than a free rate/depth pair, so the states that cannot be asked for are unrepresentable rather
/// than merely validated.
///
/// **The ladder is both rate families**, matching `punktfunk_core::audio::pcm::rate_is_supported`:
/// 44 100 / 48 000 / 88 200 / 96 000 / 176 400 Hz. Jitter-buffer figures multiply before they
/// divide (`AudioRing.swift`'s conversion helpers, `JitterPolicy::new_at_rate`): a whole number of
/// samples per millisecond would truncate 44.1 kHz to 44 and put every target 0.23 % low.
///
/// ⚠ **A representable rate is not a promise that it will be granted.** The host's gate
/// (`resolve_audio_plane`) resolves any failure back to Opus 48 kHz. The frame also has to fit
/// one QUIC datagram or travel as `0xD5` parts, and 7.1 above 96 kHz does neither
/// (`surround_over_limit`). 176 400/24-bit stereo is 8.5 Mbps and fits one 1 400 B datagram
/// only at the shortest rung (1 ms, ~1 069 B). What a session got is `PunktfunkConnection`'s
/// `resolvedAudioRateHz`/`resolvedAudioBits`/`resolvedAudioChannels`, which the HUD shows.
///
/// Lossless at the DEFAULT 48 kHz/16-bit is deliberately not offered: it spends ~1.5 Mbps to sound
/// like the transparent 256 kbps Opus it replaces, and it is the one lossless request whose wire
/// parameters are indistinguishable from a legacy one (it needs `CLIENT_CAP_AUDIO_HIRES` set by
/// hand — see the C ABI's note on that constant). 24-bit is where the plane earns its bandwidth.
public enum AudioFormatChoice: String, CaseIterable, Sendable {
    /// Opus 48 kHz: the Hello leaves the audio format unspecified (`0`/`0`).
    case opus
    /// Bit-exact PCM at 44.1 kHz / 24-bit. ~2.1 Mbps. The CD family's base rate: what an ordinary
    /// Windows endpoint or a 44.1 kHz interface reports as its OWN engine rate, and the request
    /// that spares such a host a resample, exactly as `lossless48` does on a 48 kHz one.
    case lossless441
    /// Bit-exact PCM at 48 kHz / 24-bit. ~2.3 Mbps. The honest win even without a hi-res
    /// interface: no lossy stage at all, and no double resample on a 48 kHz host.
    case lossless48
    /// Bit-exact PCM at 88.2 kHz / 24-bit. ~4.2 Mbps — 96 kHz's counterpart in the 44.1 family, and
    /// the one to prefer over it on 44.1-derived material, since doubling is exact.
    case lossless882
    /// Bit-exact PCM at 96 kHz / 24-bit. ~4.6 Mbps, and only real if the host's capture endpoint
    /// genuinely runs at 96 kHz — the host declines rather than upsampling, and this client says so
    /// rather than claiming a rate its own output device refused.
    case lossless96
    /// Bit-exact PCM at 176.4 kHz / 24-bit — 8.5 Mbps, and the one row far more likely to be
    /// declined than granted. Three things have to go right: the host's bandwidth gate gives audio
    /// at most a quarter of the video budget, so the session needs ~34 Mbps of video before it is
    /// even considered; a stereo frame fits one 1 400 B datagram only on the ladder's shortest
    /// rung (1 ms — a thousand datagrams a second — at ~1 069 B), else it travels in parts, and a
    /// 7.1 frame fits neither way; and this device's output has to open the rate. Offered because
    /// it is reachable, not because it is likely — the HUD's `audio lossless …` line is what says
    /// which happened.
    case lossless1764

    /// The stored raw value, falling back to `.opus` for anything a newer build wrote.
    ///
    /// ⚠ **The raw values are shared VERBATIM with `pf_client_core::session::AUDIO_FORMATS` and the
    /// Android client's `AUDIO_FORMAT_*`, and must never be renamed.** One preset catalog
    /// round-trips between the clients, and a spelling that differs by a single character
    /// fails in the worst possible way: the key is carried through untouched, so the preset keeps
    /// "working" on the other client and silently inherits its global default instead. The naming
    /// rule is the kHz figure with the decimal point dropped — `lossless48`, `lossless96`, and for
    /// the 44.1 family `lossless441` / `lossless882` / `lossless1764`. Left implicit (case name ==
    /// raw value) precisely so the two cannot drift apart here; `SharedFoundationTests` pins the
    /// resulting strings against the other clients' tables.
    public init(setting: String) {
        self = AudioFormatChoice(rawValue: setting) ?? .opus
    }

    /// The `Hello` fields this choice asks for. Anything other than `48 000`/`16` asks core for the
    /// `0xD3` plane and lets it derive `CLIENT_CAP_AUDIO_HIRES` from the format, so the bit and the
    /// format can never disagree.
    ///
    /// ⚠ `.opus` reads `(48_000, 16)` here because that is what an Opus session runs at — **not**
    /// because that pair is a way to ask for it. Core treats an explicit 48 000/16 as a real
    /// request for the lossless plane's cheapest rung (the unspecified pair is `0`/`0`).
    /// `PunktfunkConnection.init` is where that distinction is enforced — it sends `0`/`0` for
    /// this pair. Read that comment before changing either side.
    public var wire: (rateHz: UInt32, bits: UInt8) {
        switch self {
        case .opus: return (48_000, 16)
        case .lossless441: return (44_100, 24)
        case .lossless48: return (48_000, 24)
        case .lossless882: return (88_200, 24)
        case .lossless96: return (96_000, 24)
        case .lossless1764: return (176_400, 24)
        }
    }
}

public extension EffectiveSettings {
    /// This session's requested format, resolved from the stored string.
    var audioFormatChoice: AudioFormatChoice { AudioFormatChoice(setting: audioFormat) }
    /// Where this session's sound plays; an unknown stored value plays on this device.
    var audioOutputChoice: AudioOutput { AudioOutput(rawValue: audioOutput) ?? .client }
}

/// Where the stream's sound plays: the cross-client `audio_output`, raw values shared with
/// `pf_client_core::settings::AudioOutput` and Android's `AudioOutput`.
public enum AudioOutput: String, CaseIterable, Sendable {
    /// This device alone. The host parks its playback on a silent endpoint.
    case client
    /// This device and the host's own speakers or headphones.
    case both
    /// The host's own speakers or headphones. This device asks for Opus and starts muted.
    case host

    /// The host keeps its own devices playing: `PUNKTFUNK_CLIENT_CAP_KEEP_HOST_AUDIO`.
    public var hostPlays: Bool { self != .client }
}

/// What a single connect was told to use, before any store is consulted.
///
/// The third case is why this is an enum rather than an `Optional<StreamPreset>`: "Connect with ▸
/// Default settings" on a BOUND host has to force the globals, and "no pick at all" has to fall
/// through to the binding. Collapsing the two would make the menu item that says "Default
/// settings" silently connect with the host's preset. It is the same distinction the session
/// binary's `--preset ""` reserves on the desktop clients.
public enum PresetSelection: Hashable, Sendable {
    /// No pick — the host's default binding applies (a plain click/tap).
    case inherit
    /// Force the global defaults for this one connect, whatever the host is bound to.
    case defaults
    /// This preset, for this one connect. NEVER rebinds the host (§5.2).
    case preset(String)

    public init(presetID: String?) {
        self = presetID.map(PresetSelection.preset) ?? .inherit
    }
}

/// A refresh rate to the millihertz, as the core's `Mode` carries it: 59 940 for 59.94 Hz.
public enum RefreshRate {
    /// Whole hertz of `milliHz`, rounded: 60 for 59 940.
    public static func whole(milliHz: Int) -> Int { (milliHz + 500) / 1000 }

    /// A rate for a player: `60` for whole hertz, else two decimals in the reader's locale.
    public static func label(milliHz: Int) -> String {
        guard milliHz % 1000 != 0 else { return String(milliHz / 1000) }
        return (Double(milliHz) / 1000).formatted(.number.precision(.fractionLength(2)))
    }
}

extension EffectiveSettings {
    /// The mode a session asks the host for: the configured size at the render scale, capped at
    /// the codec's per-axis limit, at the configured refresh. A zero width, height or refresh is
    /// the console's Native and takes `native`'s; a native refresh counts as at least 30.
    public func streamMode(
        native: (width: Int, height: Int, hz: Int)
    ) -> (width: UInt32, height: UInt32, hz: UInt32) {
        let mode = RenderScale.apply(
            baseWidth: width == 0 ? native.width : width,
            baseHeight: height == 0 ? native.height : height, scale: renderScale,
            maxDimension: RenderScale.maxDimension(codec: codec))
        let hz = refreshHz == 0 ? max(native.hz, 30) : refreshHz
        return (mode.width, mode.height, UInt32(clamping: hz))
    }

    /// These settings with the size a session starts at. Match window starts at `window`'s
    /// pixels, the size `MatchWindowFollower` keeps from there: a host that can't resize a
    /// running stream shows no other. nil, a picture off the window, changes nothing: `resolve`
    /// left the size at Native.
    public func starting(in window: (width: Int, height: Int)?) -> EffectiveSettings {
        guard matchWindow, let window, window.width > 0, window.height > 0 else { return self }
        var s = self
        (s.width, s.height) = window
        return s
    }

    /// The mode a session takes when its picture moves from a screen whose Native is `old` to
    /// one whose Native is `new`. nil unless `live` is `old`'s size and `new`'s mode differs:
    /// a size picked in the ring or lowered by a game's override stays as it is.
    public func followedMode(
        from old: (width: Int, height: Int, hz: Int), to new: (width: Int, height: Int, hz: Int),
        live: (width: UInt32, height: UInt32, hz: UInt32)
    ) -> (width: UInt32, height: UInt32, hz: UInt32)? {
        let (before, after) = (streamMode(native: old), streamMode(native: new))
        guard (live.width, live.height) == (before.width, before.height), after != live
        else { return nil }
        return after
    }

    /// The exact rate behind `streamMode(native:)`'s whole hertz, in millihertz: the display's
    /// under Native (59 940 at 59.94 Hz, at least 30 000), a picked rate as picked.
    public func streamRefreshMilliHz(nativeMilliHz: Int) -> UInt32 {
        UInt32(clamping: refreshHz == 0 ? max(nativeMilliHz, 30_000) : refreshHz * 1000)
    }

    /// The size `streamMode(native:)` shows the picture at when render scale makes the mode larger
    /// (`RenderScale.view`). `mode` is what the session asks for after any game override; the
    /// view goes only while that is at least as large on both axes and not the same size.
    public func streamView(
        native: (width: Int, height: Int, hz: Int), mode: (width: UInt32, height: UInt32, hz: UInt32)
    ) -> (width: UInt32, height: UInt32)? {
        guard let view = RenderScale.view(
            baseWidth: width == 0 ? native.width : width,
            baseHeight: height == 0 ? native.height : height, scale: renderScale,
            maxDimension: RenderScale.maxDimension(codec: codec)),
            mode.width >= view.width, mode.height >= view.height,
            (mode.width, mode.height) != (view.width, view.height)
        else { return nil }
        return view
    }

    /// The picture a host that scales encodes for `streamMode(native:)`: its view at the mode's
    /// refresh, else the mode.
    public func streamPicture(
        native: (width: Int, height: Int, hz: Int)
    ) -> (width: UInt32, height: UInt32, hz: UInt32) {
        let mode = streamMode(native: native)
        let view = streamView(native: native, mode: mode)
        return (view?.width ?? mode.width, view?.height ?? mode.height, mode.hz)
    }

    /// `pyrowaveBpp` in the hundredths the dial carries, held inside 0.5…2.
    public var pyrowaveBppX100: UInt16 {
        UInt16((min(max(pyrowaveBpp, 0.5), 2.0) * 100).rounded())
    }
}
