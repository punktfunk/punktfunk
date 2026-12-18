// A window's sides as Swift holds them (`clients/apple/native/src/sides.rs`): one handle per
// window, an event in as JSON and the board out, as the player numbers do. The rules are
// pf-client-core's `sides`; Swift only lays the board out.

import Foundation
import PunktfunkCore

@MainActor
public final class SidesBridge {
    let handle: OpaquePointer

    /// The board after an event: each side's part of the window and its controllers.
    public struct Board: Decodable, Equatable, Sendable {
        public struct Side: Decodable, Equatable, Sendable {
            public let id: UInt32
            /// x, y, width, height, in the units the last `size` named.
            public let rect: [UInt32]
            public let pads: [Int32]
        }

        public struct Opened: Decodable, Equatable, Sendable {
            public let side: UInt32
            /// Nil: the keyboard asked.
            public let pad: Int32?
        }

        public let sides: [Side]
        /// The side of every controller no side lists; nil during a split.
        public let rest: UInt32?
        public let keyboard: UInt32
        /// No new side can open.
        public let full: Bool
        /// Controllers in use with no side, each waiting to pick one.
        public let sideless: [Int32]
        public let opened: Opened?
        public let closed: UInt32?

        public static func parse(_ text: String) -> Board? {
            try? JSONDecoder().decode(Board.self, from: Data(text.utf8))
        }
    }

    /// A player's tag as the console draws it: the number's colour, and whether the number on
    /// it is in dark ink. A held place's tag also carries the share of its ink it keeps and the
    /// sentence with the time it still waits.
    public struct Tag: Decodable, Equatable, Sendable {
        public let number: UInt8
        public let rgb: [UInt8]
        public let dark: Bool
        public let alpha: Double?
        public let line: String?
    }

    /// What a side's stream shows of its players: their tags for a while after a change, the
    /// places held for it, and whether it lost its last controller.
    public struct Players: Equatable, Sendable {
        public var tags: [Tag] = []
        public var held: [Tag] = []
        public var lost = false
        public init() {}
    }

    /// The tags of the places a stream shows held, from each number and the seconds it still
    /// waits.
    public nonisolated static func held(_ held: [(number: UInt8, seconds: UInt32)]) -> [Tag] {
        guard !held.isEmpty else { return [] }
        let text = "[" + held.map { "[\($0.number),\($0.seconds)]" }.joined(separator: ",") + "]"
        guard let raw = punktfunk_sides_held(text) else { return [] }
        defer { punktfunk_console_string_free(raw) }
        return (try? JSONDecoder().decode([Tag].self, from: Data(String(cString: raw).utf8))) ?? []
    }

    /// The map's words Swift shows itself, in the console's language.
    public struct Words: Decodable, Sendable {
        public let title: String
        public let lostTitle: String
        public let lostBody: String

        enum CodingKeys: String, CodingKey {
            case title, lostTitle = "lost_title", lostBody = "lost_body"
        }
    }

    /// A side's smallest size in points: the console lays out down to 710 × 600 dp at its
    /// smallest scale, 0.75.
    public nonisolated static let sideFloor = CGSize(width: 533, height: 450)

    /// The smallest a split window's content may be, for its sides' `rects` (x, y, width,
    /// height): two side by side are two floors wide, two stacked two high, three or four a
    /// grid of two by two. Nil with one side.
    public nonisolated static func smallest(_ rects: [[UInt32]]) -> CGSize? {
        guard rects.count > 1 else { return nil }
        let stacked = rects.count == 2 && rects[0].first == rects[1].first
        let (columns, rows): (CGFloat, CGFloat) = rects.count > 2 ? (2, 2) : stacked ? (1, 2) : (2, 1)
        return CGSize(width: sideFloor.width * columns, height: sideFloor.height * rows)
    }

    /// `least` held to the `room` the window's screen has for content: a split never grows
    /// the window past the screen's edge. No room known: `least`.
    public nonisolated static func within(_ least: CGSize?, room: CGSize?) -> CGSize? {
        guard let least, let room else { return least }
        return CGSize(width: min(least.width, room.width), height: min(least.height, room.height))
    }

    /// `mac`: this device is a Mac, the only Apple device that offers more than one side.
    public init(mac: Bool) {
        handle = punktfunk_sides_new(mac)
    }

    isolated deinit { punktfunk_sides_free(handle) }

    /// One event, `nil` for the time passing; the board after it.
    @discardableResult
    public func step(_ event: [String: Any]?) -> Board? {
        let text = event.flatMap { try? JSONSerialization.data(withJSONObject: $0) }
            .flatMap { String(data: $0, encoding: .utf8) }
        guard let raw = punktfunk_sides_step(handle, text) else { return nil }
        defer { punktfunk_console_string_free(raw) }
        return Board.parse(String(cString: raw))
    }

    /// What `side` streams, which the consoles' map names; nil when it shows its console.
    public func plays(_ side: UInt32, _ plays: [String: Any]?) {
        let text = plays.flatMap { try? JSONSerialization.data(withJSONObject: $0) }
            .flatMap { String(data: $0, encoding: .utf8) }
        punktfunk_sides_plays(handle, side, text)
    }

    /// The profile `side`'s call to the host pinned as `fpHex` names (`as`); nil for none.
    public func seatProfile(_ side: UInt32, host fpHex: String) -> String? {
        guard let raw = punktfunk_sides_seat_profile(handle, side, fpHex) else { return nil }
        defer { punktfunk_console_string_free(raw) }
        return String(cString: raw)
    }

    /// The player numbers on `side`'s stream now (`nil`: as before), and what it shows of them.
    public func players(_ side: UInt32, numbers: [UInt8]?) -> Players {
        let text = numbers.map { "[" + $0.map(String.init).joined(separator: ",") + "]" }
        guard let raw = punktfunk_sides_players(handle, side, text) else { return Players() }
        defer { punktfunk_console_string_free(raw) }
        struct Shown: Decodable {
            let tags: [Tag]
            let lost: Bool
        }
        guard let shown = try? JSONDecoder().decode(Shown.self, from: Data(String(cString: raw).utf8))
        else { return Players() }
        var out = Players()
        (out.tags, out.lost) = (shown.tags, shown.lost)
        return out
    }

    public static var words: Words? {
        guard let raw = punktfunk_sides_words() else { return nil }
        defer { punktfunk_console_string_free(raw) }
        return try? JSONDecoder().decode(Words.self, from: Data(String(cString: raw).utf8))
    }
}
