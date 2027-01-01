// The shared console's C ABI as Swift sees it (`clients/apple/native/src/console.rs`). One class
// owns the handle; the calls that reach the shell belong to the thread that built it (the module
// doc there lists them), which is the main thread — `ConsoleView` drives frames from the display
// link there.
//
// The JSON on this boundary is the console's own model (`pf_console_ui::bridge`), the same the
// Android client speaks, so there is no Swift mirror type to drift.

import Foundation
import Metal
import PunktfunkCore

@MainActor
public final class ConsoleBridge {
    private var handle: OpaquePointer?

    /// What the host pushes. The raw values are the header's `PUNKTFUNK_CONSOLE_PUSH_*`.
    public enum Push: UInt8 {
        case hosts = 0
        case pair = 1
        case wake = 2
        case notice = 3
        case speed = 4
        case libraryBegin = 5
        case libraryPhase = 6
        case libraryGames = 7
        case libraryCached = 8
        case libraryRunning = 9
        case libraryStale = 10
        case settings = 11
        case presets = 12
        case knownHosts = 13
        case pads = 14
        case navigate = 15
        case prompt = 16
        case licenses = 17
        case padTest = 18
        case libraryDownloads = 19
        case profiles = 20
        case hidden = 21
        case hide = 22
        case launchRefused = 23
        case deviceCode = 24
        case dialEnd = 25
        case seatWake = 26
        case padSession = 27
        case firstPicture = 28
    }

    /// A discrete menu event, as the shell numbers them.
    public enum Menu: UInt8 {
        case up = 0, down = 1, left = 2, right = 3
        case confirm = 4, back = 5, secondary = 6, tertiary = 7
        case jumpBack = 8, jumpForward = 9
        /// A remote's OK, both edges: the console acts on release, and a hold is the menu.
        case okDown = 10, okUp = 11
        /// ☰, the Menu or Start button.
        case menu = 12
        /// ⧉, the button across from ☰: View, Create or −, by brand.
        case view = 13
        /// The triggers, L2 and R2.
        case pageBack = 14, pageForward = 15
    }

    /// Which device the event came from — it picks the glyph legend.
    public enum Source: UInt8 {
        case keys = 0
        case pad = 1
    }

    /// Touch and mouse, in texture pixels.
    public enum Pointer: UInt8 {
        case move = 0
        case down = 1
        case up = 2
        case back = 3
        case wheel = 4
        case cancel = 5
        /// A finger on the glass: the shell defers it so a swipe scrolls instead of acting.
        case touchDown = 6
    }

    /// The keys the console understands; anything else stays the app's.
    public enum Key: UInt8 {
        case left = 0, right = 1, up = 2, down = 3
        case `return` = 4, space = 5, escape = 6, backspace = 7
        case pageUp = 8, pageDown = 9, tab = 10, y = 11, x = 12
    }

    /// Every `ConsoleCmd` by the name serde gives it. The app's command switch has no default,
    /// so a case here is a case it handles; a test holds this list to the shared vectors.
    public enum Command: String, CaseIterable {
        case fetchLibrary = "FetchLibrary", refreshRunning = "RefreshRunning"
        case pair = "Pair", requestAccess = "RequestAccess", cancelPair = "CancelPair"
        case sendLogs = "SendLogs"
        case speedTest = "SpeedTest", saveHost = "SaveHost", updateHost = "UpdateHost"
        case forgetHost = "ForgetHost", wake = "Wake", cancelWake = "CancelWake"
        case probe = "Probe", setPin = "SetPin", fetchProfiles = "FetchProfiles"
        case fetchAvatar = "FetchAvatar"
        case wakeProfile = "WakeProfile", setProfile = "SetProfile", bindPreset = "BindPreset"
        case setClipboard = "SetClipboard", unpairHost = "UnpairHost", savePreset = "SavePreset"
        case setKeepAddress = "SetKeepAddress", addHostAddress = "AddHostAddress"
        case removeHostAddress = "RemoveHostAddress", useHostAddress = "UseHostAddress"
        case deletePreset = "DeletePreset", padTest = "PadTest", loadLicenses = "LoadLicenses"
        case promptAnswer = "PromptAnswer", padAction = "PadAction", hostAction = "HostAction"
        case setScreen = "SetScreen", endGame = "EndGame", install = "Install"
        case setHidden = "SetHidden", fetchHidden = "FetchHidden"
        case padSession = "PadSession", leavePadSession = "LeavePadSession"
    }

    /// Where the session the console asked for stands. A refusal the host typed goes as the
    /// `dialEnd` push instead of `failed`.
    public enum Phase: UInt8 {
        case connecting = 0, streaming = 1, failed = 2, ended = 3, reconnecting = 4
        case awaitingApproval = 6
    }

    /// `nil` when the options JSON or Skia's Metal context fails; the log says which.
    public init?(options: String, device: MTLDevice, queue: MTLCommandQueue) {
        guard
            let handle = punktfunk_console_new(
                options, Unmanaged.passUnretained(device).toOpaque(),
                Unmanaged.passUnretained(queue).toOpaque())
        else { return nil }
        self.handle = handle
        #if !os(macOS)
        SessionAudio.standBy()
        #endif
    }

    /// `free` belongs to the main thread. The deinit runs there even when another thread drops
    /// the last reference.
    isolated deinit { punktfunk_console_free(handle) }

    /// Draw into `texture` and submit. `false` = nothing drawn (idle, or the texture was
    /// refused): present nothing this tick.
    public func frame(
        texture: MTLTexture, width: Int, height: Int, insets: PunktfunkInsets, scale: Double
    ) -> Bool {
        punktfunk_console_frame(
            handle, Unmanaged.passUnretained(texture).toOpaque(), UInt32(width), UInt32(height),
            insets, scale)
    }

    /// Whether `frame` at this size would draw now. `false` while an idle console holds its
    /// last frame: the tick then takes no drawable.
    public func wantsFrame(width: Int, height: Int) -> Bool {
        punktfunk_console_wants_frame(handle, UInt32(width), UInt32(height))
    }

    /// Whether a Back would leave the console rather than pop a screen. A TV host binds the
    /// Menu button only while this is false, so at the root the press reaches the system.
    public var atRoot: Bool { punktfunk_console_at_root(handle) }

    /// The console's launch hold is up: it covers the session it dialled until `ShowStream`.
    public var holdsLaunch: Bool { punktfunk_console_holds_launch(handle) }

    /// `false` = the shell let the press go: it belongs to the system (tvOS Menu at the root).
    @discardableResult
    public func menu(_ event: Menu, from source: Source) -> Bool {
        punktfunk_console_menu(handle, event.rawValue, source.rawValue)
    }

    @discardableResult
    public func pointer(_ kind: Pointer, x: Float, y: Float, wheel: Float = 0) -> Bool {
        punktfunk_console_pointer(handle, kind.rawValue, x, y, wheel)
    }

    @discardableResult
    public func key(_ key: Key, shift: Bool = false, repeated: Bool = false) -> Bool {
        punktfunk_console_key(handle, key.rawValue, shift, repeated)
    }

    public func text(_ text: String) {
        punktfunk_console_text(handle, text)
    }

    public func phase(_ phase: Phase, message: String = "") {
        punktfunk_console_phase(handle, phase.rawValue, message)
    }

    /// The password the console's prompt typed for the `Launch` it just raised, moved out of the
    /// console into a secret that wipes; nil when it holds none. Take it before anything else
    /// the `Launch` does: one left in the console is wiped by the next.
    public func takeUnlock() -> ProfileUnlock? {
        var stay = false
        let secret = UnlockSecret(capacity: Int(PUNKTFUNK_CONSOLE_UNLOCK_MAX)) { out in
            Int(punktfunk_console_take_unlock(handle, out.baseAddress, UInt(out.count), &stay))
        }
        return secret.count > 0 ? ProfileUnlock.password(secret, staySignedIn: stay) : nil
    }

    public func push(_ kind: Push, _ json: String) {
        punktfunk_console_push(handle, kind.rawValue, json)
    }

    /// A profile's picture, encoded, under the URL `FetchAvatar` named.
    public func avatar(url: String, bytes: Data) {
        bytes.withUnsafeBytes { raw in
            punktfunk_console_avatar(
                handle, url, raw.bindMemory(to: UInt8.self).baseAddress, UInt(raw.count))
        }
    }

    /// One title's poster, encoded; the shell decodes it at the size it draws.
    public func art(id: String, bytes: Data) {
        bytes.withUnsafeBytes { raw in
            punktfunk_console_art(
                handle, id, raw.bindMemory(to: UInt8.self).baseAddress, UInt(raw.count))
        }
    }

    /// The wide pictures and logos the pages wait for since the last call. `kind` is the art
    /// field that serves one: `hero`, `header` or `logo`.
    public func pictureAsks() -> [(id: String, kind: String)] {
        guard let raw = punktfunk_console_picture_asks(handle) else { return [] }
        defer { punktfunk_console_string_free(raw) }
        let json = try? JSONSerialization.jsonObject(with: Data(String(cString: raw).utf8))
        return (json as? [[String: String]] ?? []).compactMap { ask in
            guard let id = ask["id"], let kind = ask["kind"] else { return nil }
            return (id, kind)
        }
    }

    /// The answer to one of `pictureAsks`; nil where there is no such picture.
    public func picture(id: String, kind: String, bytes: Data?) {
        (bytes ?? Data()).withUnsafeBytes { raw in
            punktfunk_console_picture(
                handle, id, kind, raw.bindMemory(to: UInt8.self).baseAddress, UInt(raw.count))
        }
    }

    /// The next event the shell raised, or nil when there is none.
    public func nextEvent() -> String? {
        guard let raw = punktfunk_console_next_event(handle) else { return nil }
        defer { punktfunk_console_string_free(raw) }
        return String(cString: raw)
    }

    /// Every `ConsoleCmd` queued since the last call, as a JSON array, or nil when none.
    public func drainCmds() -> String? {
        guard let raw = punktfunk_console_drain_cmds(handle) else { return nil }
        defer { punktfunk_console_string_free(raw) }
        return String(cString: raw)
    }

    // MARK: - the map of the sides

    /// Who the map is open for: nobody, the keyboard, or a controller by its handle.
    public enum MapWho: Equatable, Sendable {
        case none, keyboard, pad(Int32)

        /// Whether a press from wire pad `press` steers a map open for this: only the controller
        /// it was opened for, playing on wire pad `index`. One open for the keyboard hears `back`
        /// from any controller, since there may be no keyboard to close it. Nobody's hears none.
        public func hears(press: UInt32?, index: UInt32?, back: Bool = false) -> Bool {
            if case .keyboard = self { return back }
            guard case .pad = self, let press, let index else { return false }
            return press == index
        }

        /// Whether a map open for this turns away the controller on wire pad `press`: it is the
        /// keyboard's and the press is not `back`, or another controller's still on `board`. One
        /// whose controller left hears any, so that a press can close it.
        public func ignores(press: UInt32, on board: PlayerBoard, back: Bool = false) -> Bool {
            switch self {
            case .none: false
            case .keyboard: !back
            case .pad(let pad): board.card(pad) != nil && !hears(press: press, index: board.index(pad))
            }
        }
    }

    /// The window's sides changed, or this console first hears them; `side` is the one it draws.
    public func setSides(_ sides: SidesBridge, side: UInt32) {
        punktfunk_console_set_sides(handle, sides.handle, side)
    }

    /// Opens the map over this console for `who` (`.none` opens nothing).
    public func openMap(_ sides: SidesBridge, for who: MapWho) {
        switch who {
        case .none: break
        case .keyboard: punktfunk_console_open_map(handle, sides.handle, true, 0)
        case .pad(let pad): punktfunk_console_open_map(handle, sides.handle, false, pad)
        }
    }

    /// Holds the compact map for controller `pad`: menu events go to it until it answers.
    public func openCompact(_ sides: SidesBridge, pad: Int32) {
        punktfunk_console_open_compact(handle, sides.handle, pad)
    }

    /// Who the open map is for, the compact map first.
    public var mapWho: MapWho {
        var pad: Int32 = 0
        switch punktfunk_console_map_who(handle, &pad) {
        case 1: return .keyboard
        case 2: return .pad(pad)
        default: return .none
        }
    }

    /// What the map asked since the last call, carried out on `sides`: the board after it, or
    /// nil when nothing changed.
    public func takeMap(_ sides: SidesBridge) -> SidesBridge.Board? {
        guard let raw = punktfunk_console_take_map(handle, sides.handle) else { return nil }
        defer { punktfunk_console_string_free(raw) }
        return SidesBridge.Board.parse(String(cString: raw))
    }

    /// Draws only the map over a clear `texture`. `false`: present nothing this tick.
    public func frameMap(texture: MTLTexture, width: Int, height: Int) -> Bool {
        punktfunk_console_frame_map(
            handle, Unmanaged.passUnretained(texture).toOpaque(), UInt32(width), UInt32(height))
    }

    /// Words the text Rust writes with no console built (the palette names, the PyroWave
    /// warning) in the OS languages. The app calls it once at start, before any of it is read.
    public nonisolated static func setLanguages() {
        guard let json = try? JSONEncoder().encode(Locale.preferredLanguages),
            let tags = String(data: json, encoding: .utf8)
        else { return }
        punktfunk_console_set_languages(tags)
    }

    /// The console's background palettes in cycle order: the `ui_palette` choices.
    public static let palettes: [(id: String, name: String)] = {
        guard let raw = punktfunk_console_palettes() else { return [] }
        defer { punktfunk_console_string_free(raw) }
        let data = Data(String(cString: raw).utf8)
        let rows = (try? JSONSerialization.jsonObject(with: data)) as? [[String: String]] ?? []
        return rows.compactMap { row in
            guard let id = row["id"], let name = row["name"] else { return nil }
            return (id, name)
        }
    }()
}
