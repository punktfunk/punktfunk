// The in-stream menu's tabs, and the tiles each one holds on this device over this stream. Pure, so
// `swift test` checks it (`RingMenuTests`). `RingSheet` draws them; `RingNav.step` walks them.

import PunktfunkShared

public enum RingMenu {
    /// In the order the strip shows them. A tab without a tile is not shown.
    public enum Tab: String, CaseIterable, Sendable {
        case stream, view, input, controller, host, keys
    }

    public enum Tile: Equatable, Sendable {
        case slot(SlotId)
        case resolution, refresh, invertScroll
        /// The map of the window's sides.
        case split
        /// The system's file picker, and the stop of a send or a copy that runs.
        case sendFiles, stopSending

        public var id: String {
            if case .slot(let slot) = self { return slot.id }
            return "\(self)"
        }
    }

    /// What decides the tiles, besides the kind of device.
    public struct Facts: Sendable {
        /// The stream plays a game this device launched.
        public var game = false
        public var split = false
        public var sending = false
        /// A mouse or a keyboard is captured, or can be.
        public var capture = false
        /// The window can go to the Dock. A fullscreen one cannot.
        public var minimizes = true
        /// The host's action ids and the key combinations' ids, in their own order.
        public var host: [String] = []
        public var keys: [String] = []

        public init() {}
    }

    /// `tab`'s tiles. One that can never work on `device` is left out; one the host refuses stays,
    /// and the sheet dims it.
    public static func tiles(_ tab: Tab, on device: RingDevice, _ facts: Facts) -> [Tile] {
        let all: [Tile?] = switch tab {
        case .stream:
            [.slot(.endStream), facts.game ? .slot(.endGame) : nil, .slot(.disconnectLinger),
             facts.split ? .split : nil, .slot(.mic), .slot(.streamMute),
             device == .phone || device == .vision ? .sendFiles : nil,
             facts.sending ? .stopSending : nil]
        case .view:
            [.resolution, .refresh, .slot(.stats), .slot(.fullscreen),
             facts.minimizes ? .slot(.minimize) : nil]
        case .input:
            [.slot(.keyboard), .slot(.touchMode), .invertScroll, .slot(.mouseMode),
             facts.capture ? .slot(.releaseInput) : nil, .slot(.sendText), .slot(.clipboard)]
        case .controller:
            [.slot(.guide), .slot(.qam), .slot(.padMouse), .slot(.padType), .slot(.pad)]
        case .host: facts.host.map { .slot(.host($0)) }
        case .keys: facts.keys.map { .slot(.shortcut($0)) }
        }
        return all.compactMap { $0 }.filter {
            if case .slot(let slot) = $0 { return slot.runs(on: device) }
            return true
        }
    }
}
