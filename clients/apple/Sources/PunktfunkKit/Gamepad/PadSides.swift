// Which side of which window each controller steers (CONTEXT.md, *Side*), and which window the
// controllers follow. The window says which side each controller is on; the rules that decide it
// are pf-client-core's `sides.rs`, never Swift. A window with one side puts every controller on it.
//
// The controllers follow the front window. There, a capture forwards the controllers on its side
// and a console reads the controllers on its side, both at once. A capture in another window is
// parked: its slots stay open on its host, and nothing is sent. A console in another window reads
// the controllers on its own side that no stream holds.
//
// `PadSides` is plain state, so `PadSidesTests` can table the routing. `GamepadManager` keeps the
// one copy and tells every listener when it moves: first to let go, then to take.

import Combine
import Foundation

/// Every window's sides, the side each controller is on, and which sides stream.
public struct PadSides: Equatable, Sendable {
    /// One window's sides and the side each controller is on.
    public struct Window: Equatable, Sendable {
        public var sides: [UUID]
        /// The side of each controller, by the player rules' handle.
        public var pads: [Int32: UUID]
        /// The side of every controller `pads` leaves out. Nil during a split: such a controller
        /// steers nothing until it is placed.
        public var rest: UUID?

        public init(sides: [UUID], pads: [Int32: UUID] = [:], rest: UUID?) {
            self.sides = sides
            self.pads = pads
            self.rest = rest
        }

        /// A window of `side` alone, with every controller on it.
        public static func one(_ side: UUID) -> Window { Window(sides: [side], rest: side) }

        func side(of pad: Int32) -> UUID? { pads[pad] ?? rest }
    }

    /// Each window by the id it placed itself under.
    public private(set) var windows: [UUID: Window] = [:]
    /// The window the controllers follow: the window brought to the front last (on a Mac, the
    /// key window) or whose stream started last, whichever came later. Nil before either.
    public private(set) var front: UUID?
    /// The window brought to the front last. A stream that starts in another moves only `front`.
    private var key: UUID?
    /// The sides whose stream runs.
    public private(set) var streams: Set<UUID> = []

    public init() {}

    /// `window` has these sides now. A side belongs to one window: another that held one of
    /// them goes, and the front moves with its sides.
    public mutating func place(_ window: UUID, _ placed: Window) {
        let others = windows.filter { $0.key != window && !Set($0.value.sides).isDisjoint(with: placed.sides) }
        for key in others.keys { windows[key] = nil }
        if let front, others[front] != nil { self.front = window }
        if let key, others[key] != nil { self.key = window }
        windows[window] = placed
    }

    public mutating func bringToFront(_ window: UUID) { (front, key) = (window, window) }

    /// `window` closed: its sides go, and the front with them. It goes back to a window that stayed
    /// key while a stream started in this one, since nothing brings that window to the front again.
    public mutating func remove(_ window: UUID) {
        windows[window] = nil
        if key == window { key = nil }
        if front == window { front = key }
    }

    /// A stream starts on `side`, and its window comes to the front. A side no window placed is a
    /// window of its own.
    public mutating func streamStarts(_ side: UUID) {
        streams.insert(side)
        if window(of: side) == nil { windows[side] = .one(side) }
        front = window(of: side)
    }

    public mutating func streamEnds(_ side: UUID) { streams.remove(side) }

    func window(of side: UUID) -> UUID? { windows.first { $0.value.sides.contains(side) }?.key }

    /// A capture on `side` is parked: its window is not in front.
    public func parked(_ side: UUID) -> Bool { front == nil || window(of: side) != front }

    /// Controller `pad` is on `side`, as that side's window placed it.
    public func on(_ pad: Int32, _ side: UUID) -> Bool {
        self.side(of: pad, beside: side) == side
    }

    /// The side controller `pad` is on in the window of `side`; nil while it has none there.
    public func side(of pad: Int32, beside side: UUID) -> UUID? {
        window(of: side).flatMap { windows[$0]?.side(of: pad) }
    }

    /// The side whose stream holds controller `pad`: its side in the front window, while that
    /// side streams.
    public func stream(holding pad: Int32) -> UUID? {
        guard let front, let side = windows[front]?.side(of: pad), streams.contains(side) else { return nil }
        return side
    }

    /// During a split, controller `pad` plays in no game: its side shows the console, or it has
    /// no side yet. Its press tells the player rules so (`in_game: false`).
    public func outOfGame(_ pad: Int32) -> Bool { split && stream(holding: pad) == nil }

    /// A console on `side` reads controller `pad`: no stream holds it, and it is on that side. A
    /// console with no side placed reads every controller no stream holds.
    public func menuReads(_ pad: Int32, side: UUID?) -> Bool {
        guard stream(holding: pad) == nil else { return false }
        guard let side, window(of: side) != nil else { return true }
        return on(pad, side)
    }

    /// A controller its window has not placed yet steers `side`: the window has that side alone.
    public func newcomersLand(on side: UUID) -> Bool {
        guard let window = window(of: side) else { return true }
        return windows[window]?.rest == side
    }

    /// The controllers `side`'s stream held are its own: `side`'s window is split, and every
    /// stream still running plays on a side of it. A stream in another window shares them all.
    public func holdsOwn(_ side: UUID) -> Bool {
        guard let window = window(of: side), let sides = windows[window]?.sides, sides.count > 1
        else { return false }
        return streams.allSatisfy(sides.contains)
    }

    /// The controllers with no side that `window` offers its compact map, of the board's
    /// `sideless`: only the front window offers it, and never for a controller another window
    /// placed on a side.
    public func sideless(_ pads: [Int32], in window: UUID) -> [Int32] {
        guard front == window else { return [] }
        return pads.filter { pad in
            !windows.contains { $0.key != window && $0.value.pads[pad] != nil }
        }
    }

    /// Some window shows more than one side.
    public var split: Bool { windows.values.contains { $0.sides.count > 1 } }
}

extension GamepadManager {
    /// The two halves of one move of `sides`. Every listener hears `letGo` before any hears
    /// `take`, so a controller that changes side is let go on its old host before its new side
    /// opens it.
    public enum SidesMove: Sendable { case letGo, take }

    /// A window's sides and the side each controller is on. The window calls it whenever either
    /// changes.
    public func place(window: UUID, _ placed: PadSides.Window) { moveSides { $0.place(window, placed) } }

    /// `window` closed: no controller follows it.
    public func forget(window: UUID) { moveSides { $0.remove(window) } }

    /// The controllers follow `side`'s window now: on a Mac, the key window.
    public func bringToFront(side: UUID) {
        moveSides { sides in
            if let window = sides.window(of: side) { sides.bringToFront(window) }
        }
    }

    /// Change `sides`, tell the rules when the split opens or closes, then the listeners.
    func moveSides(_ change: (inout PadSides) -> Void) {
        var next = sides
        change(&next)
        guard next != sides else { return }
        let split = next.split
        let wasSplit = sides.split
        sides = next
        if split != wasSplit, feed(["event": "split", "on": split]).board { publishNumbers() }
        sidesMoved.send(.letGo)
        sidesMoved.send(.take)
    }
}
