// The menu's Resolution and Refresh choices, and the mode a pick asks the host for. Pure, so
// `swift test` checks it (`RingNavModeTests`).

extension RingNav {
    /// A stream mode: pixels and refresh rate.
    public struct Mode: Equatable, Sendable {
        public var width: UInt32
        public var height: UInt32
        public var hz: UInt32

        public init(width: UInt32, height: UInt32, hz: UInt32) {
            self.width = width
            self.height = height
            self.hz = hz
        }
    }

    /// The sizes offered after Native, by name.
    public static let resolutions: [(name: String, width: UInt32, height: UInt32)] = [
        ("1440p", 2560, 1440), ("1080p", 1920, 1080), ("720p", 1280, 720),
    ]
    /// The rates offered after Native's.
    public static let refreshRates: [UInt32] = [120, 60]

    /// The sizes and the rates to choose from: Native's first, then the presets, none twice. A
    /// Native of 0×0, a session read after its handle went, is no choice.
    public static func choices(
        native: Mode
    ) -> (sizes: [(width: UInt32, height: UInt32)], rates: [UInt32]) {
        let own = (width: native.width, height: native.height)
        let sizes = resolutions.map { (width: $0.width, height: $0.height) }.filter { $0 != own }
        let rates = refreshRates.filter { $0 != native.hz }
        return (native.width > 0 && native.height > 0 ? [own] + sizes : sizes,
                native.hz > 0 ? [native.hz] + rates : rates)
    }

    /// A mode the menu asked the host for: the live mode it asked from, the one it asked for,
    /// and the switches the host had refused by then (`PunktfunkConnection.modeRefusals`).
    public struct ModeAsk: Equatable, Sendable {
        public var from: Mode
        public var to: Mode
        public var refusals: UInt32

        public init(from: Mode, to: Mode, refusals: UInt32 = 0) {
            self.from = from
            self.to = to
            self.refusals = refusals
        }

        /// Whether the host refused a switch since: the mode asked for is not coming.
        public func refused(by now: UInt32) -> Bool { now != refusals }
    }

    /// The mode a pick changes: the last ask's target while the host still runs the mode it was
    /// asked from, so a rate picked right after a size keeps that size; else the live mode.
    public static func origin(live: Mode, asked: ModeAsk?) -> Mode {
        guard let asked, asked.from == live else { return live }
        return asked.to
    }
}
