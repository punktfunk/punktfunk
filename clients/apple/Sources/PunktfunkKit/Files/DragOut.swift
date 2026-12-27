// Files dragged out of the host onto this device (design/clipboard-and-file-transfer.md §9).

import Foundation

/// Where a drag out of the host stands on this device.
///
/// The pointer leaves the picture with the button held: the host is asked what is dragged
/// there. With files, this device begins a drag of its own for them, and the host's drag
/// waits until this one ends. While the pointer is back on the picture the host's drag goes
/// on by itself, and this device's drag only follows it.
public struct DragOut: Equatable {
    public typealias End = PunktfunkConnection.DragEnd

    enum State: Equatable {
        case idle
        /// The host has not answered `ask`.
        case asking(ask: UInt32)
        /// The host's drag carries no files. Nothing more is asked until the pointer is back.
        case nothing
        /// This device drags the files `seq`. `ask` is nil while the pointer is on the picture.
        case dragging(seq: UInt32, ask: UInt32?)
    }

    public enum Effect: Equatable, Sendable {
        /// Tell the host how `ask` ended.
        case end(ask: UInt32, End)
        /// Begin this device's drag of the files `seq`.
        case begin(seq: UInt32)
        /// Send the button's release.
        case release
    }

    private(set) var state = State.idle

    public init() {}

    /// This device's drag runs. The system sends the stream no mouse event meanwhile.
    public var dragging: Bool {
        if case .dragging = state { return true }
        return false
    }

    /// This device may begin its drag of `seq` now: the pointer is still off the picture.
    public func begins(_ seq: UInt32) -> Bool {
        if case .dragging(seq, .some) = state { return true }
        return false
    }

    /// The pointer is off the picture with the button held. `ask` asks the host and gives the
    /// ask's id, or nil when the host shows no drag.
    public mutating func left(ask: () -> UInt32?) {
        switch state {
        case .idle: state = ask().map { .asking(ask: $0) } ?? .nothing
        case .dragging(let seq, nil): state = .dragging(seq: seq, ask: ask())
        default: break
        }
    }

    /// The host answered `ask`: the files `seq` are dragged there, or none for 0.
    public mutating func answered(ask: UInt32, seq: UInt32) -> [Effect] {
        guard state == .asking(ask: ask) else { return [] }
        guard seq != 0 else {
            state = .nothing
            return []
        }
        state = .dragging(seq: seq, ask: ask)
        return [.begin(seq: seq)]
    }

    /// The pointer is on the picture.
    public mutating func returned() -> [Effect] {
        switch state {
        case .asking(let ask):
            state = .idle
            return [.end(ask: ask, .back)]
        case .nothing:
            state = .idle
            return []
        case .dragging(let seq, let ask?):
            state = .dragging(seq: seq, ask: nil)
            return [.end(ask: ask, .back)]
        default: return []
        }
    }

    /// The button went up with no drag of this device's running. The host ends an open ask
    /// at the release by itself.
    public mutating func released() {
        if !dragging { state = .idle }
    }

    /// This device's drag of the files could not begin.
    public mutating func failed() -> [Effect] {
        switch state {
        case .dragging(_, let ask?):
            state = .nothing
            return [.end(ask: ask, .back)]
        case .dragging:
            state = .idle
            return []
        default: return []
        }
    }

    /// This device's drag ended: something took the files, or nothing did. On the picture
    /// the host's drag ends at the release, where the pointer is.
    public mutating func ended(taken: Bool) -> [Effect] {
        guard case .dragging(_, let ask) = state else { return [] }
        state = .idle
        guard let ask else { return [.release] }
        return [.end(ask: ask, taken ? .taken : .dropped), .release]
    }

    /// This device drags the host's files. The stream takes no drop meanwhile: the files
    /// would go back where they came from.
    @MainActor public static var underWay = false

    /// Whether `name`, which the host sent, is one name and no path: this device writes a
    /// file under it.
    static func plain(_ name: String) -> Bool {
        !name.isEmpty && name != "." && name != ".." && !name.contains("/") && !name.contains("\0")
    }
}
