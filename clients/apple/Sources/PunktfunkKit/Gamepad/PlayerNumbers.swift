// Player numbers on Apple devices: which controller is Player 1, 2, 3. The rules and the
// remembered order live once, in Rust (`pf_client_core::players::table`), behind
// `punktfunk_players_step`. `GamepadManager` feeds them what GameController sees, and in a stream
// a controller plays on wire pad index number − 1.
//
// The rules name a controller by a handle this process gives it: positive for a GameController
// pad, negative for a pad with no GameController device (a Steam Controller on iOS, visionOS and
// tvOS, the on-screen pad). GameController reports no serial, so the rules know a controller by
// `vendorName|productCategory` and its place among connected twins. A Steam Controller keeps its
// handle from the menus into the stream that captures it.
//
// With the console up, no stream and the app in front, each numbered controller shows its number:
// the number's colour on its light and the number on its player lights (1 to 4). Otherwise the
// lights are the stream's, or what they were before.

import Combine
import CoreHaptics
import Foundation
import GameController
import PunktfunkCore
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// The rules' answer to every event: `pf_client_core::players::table::Board`.
public struct PlayerBoard: Decodable, Equatable, Sendable {
    /// A connected controller, or a held number with `pad` nil.
    public struct Card: Decodable, Equatable, Sendable {
        public let pad: Int32?
        /// The console's `PadInfo::id`: the handle as text, or `held:{number}`.
        public let id: String
        public let name: String
        /// Nil while it rests.
        public let number: UInt8?
        public let placed: Bool
        /// Seconds a held number still waits.
        public let held: UInt32?
        public let acting: Bool
        /// Change order waits for this controller's first press, which goes to the rules alone.
        public let awaits: Bool
        public let colour: [UInt8]?
        /// In use in a running game with no number: every wire pad is taken. Absent is false.
        public let leftOut: Bool?
        /// No serial, and another controller, connected or held, shares its key: a held
        /// place it took may be its twin's. Absent is false.
        public let twin: Bool?
    }

    public let controllers: [Card]
    /// Numbers whose wire pad leaves the host now. A drop in a game not listed here is held.
    public let removed: [UInt8]
    public let waitsOn: UInt8?
    /// Something a card shows moved.
    public let board: Bool

    public static let empty = PlayerBoard(controllers: [], removed: [], waitsOn: nil, board: false)

    public func card(_ pad: Int32) -> Card? { controllers.first { $0.pad == pad } }

    /// The wire pad index `pad` plays on, its number minus one; nil while it rests.
    public func index(_ pad: Int32) -> UInt32? {
        card(pad)?.number.map { UInt32($0) - 1 }
    }

    /// Wire pad `index` belongs to a held number: the host keeps it at rest.
    public func holds(_ index: UInt32) -> Bool {
        controllers.contains { $0.pad == nil && $0.number.map(UInt32.init) == index + 1 }
    }

    /// Change order runs and `pad` has not pressed in it: its next press belongs to Change
    /// order, not to a menu. A controller the rules do not count waits as well.
    public func awaits(_ pad: Int32) -> Bool {
        waitsOn != nil && (card(pad)?.awaits ?? true)
    }

    /// Each held number a stream on `side` shows, with the seconds it still waits: those its
    /// host keeps, and those no side's host keeps. `holding` is each side's kept wire pads.
    func held(on side: UUID, holding: [UUID: Set<UInt32>]) -> [(number: UInt8, seconds: UInt32)] {
        controllers.compactMap { card in
            guard card.pad == nil, let number = card.number, let seconds = card.held else { return nil }
            let index = UInt32(number) - 1
            let kept = holding.contains { $0.value.contains(index) }
            return !kept || holding[side]?.contains(index) == true ? (number, seconds) : nil
        }
    }

    /// Each of `pads` back on a held number, paired with the side `holder` names for that
    /// number's wire pad. A twin is left out: the rules cannot tell the place is its own.
    public func landings(_ pads: [Int32], holder: (UInt32) -> UInt32?) -> [[Int64]] {
        pads.compactMap { pad in
            guard card(pad)?.twin != true, let index = index(pad), let side = holder(index)
            else { return nil }
            return [Int64(pad), Int64(side)]
        }
    }

    /// The number of wire pad `index` is in the remembered order.
    public func placed(_ index: UInt32) -> Bool {
        controllers.contains { $0.number.map(UInt32.init) == index + 1 && $0.placed }
    }

    static func parse(_ text: String) -> PlayerBoard? {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try? decoder.decode(PlayerBoard.self, from: Data(text.utf8))
    }

    /// One event into the process's table; nil when it does not encode or the answer does not
    /// parse.
    static func step(_ event: [String: Any]) -> PlayerBoard? {
        guard let data = try? JSONSerialization.data(withJSONObject: event),
              let text = String(data: data, encoding: .utf8),
              let raw = punktfunk_players_step(text) else { return nil }
        defer { punktfunk_console_string_free(raw) }
        return parse(String(cString: raw))
    }
}

/// The wire pads one stream keeps on the host for held numbers, and the kind each declared. The
/// capture asks it as slots close and open, and sends what it answers.
struct HeldPads {
    private(set) var kinds: [UInt32: PunktfunkConnection.GamepadType] = [:]

    /// A slot on `index` closes. True when its number is held: the host keeps the pad at rest and
    /// no remove goes out. Only a controller that left is held, never a slot closed to reopen.
    mutating func keep(
        _ index: UInt32, kind: PunktfunkConnection.GamepadType, leaves: Bool, board: PlayerBoard
    ) -> Bool {
        guard leaves, board.holds(index) else { return false }
        kinds[index] = kind
        return true
    }

    /// The kind a slot opening on `index` declares. On a held index it is the kind the host
    /// already built there, which it keeps, so the game keeps its pad.
    mutating func resume(
        _ index: UInt32, detected: PunktfunkConnection.GamepadType
    ) -> PunktfunkConnection.GamepadType {
        kinds.removeValue(forKey: index) ?? detected
    }

    /// The held indices `board` removes. Each owes the host its remove before any arrival.
    mutating func ended(_ board: PlayerBoard) -> [UInt32] {
        let gone = board.removed.map { UInt32($0) - 1 }.filter { kinds[$0] != nil }
        for index in gone { kinds[index] = nil }
        return gone.sorted()
    }

    /// After the slots of `side` open, each hold whose number a controller carries again. One
    /// with no side yet keeps the hold for the side it lands on. One on another side owes this
    /// host the remove. Any other, such as the passthrough, which declares its own kind, needs
    /// neither a remove nor a resume. Answers the removes owed.
    mutating func settle(_ board: PlayerBoard, sides: PadSides, side: UUID) -> [UInt32] {
        var owed: [UInt32] = []
        for index in kinds.keys.sorted() where !board.holds(index) {
            let carrier = board.controllers.first { $0.number.map(UInt32.init) == index + 1 }?.pad
            if let pad = carrier, pad > 0 {
                guard let on = sides.side(of: pad, beside: side) else { continue }
                if on != side { owed.append(index) }
            }
            kinds[index] = nil
        }
        return owed
    }

    /// The stream ends: every held index owes its remove.
    mutating func endAll() -> [UInt32] {
        defer { kinds = [:] }
        return kinds.keys.sorted()
    }
}

/// The consoles on screen. Change order belongs to the console that started it last, until a
/// Done or Back from any console.
struct ShownConsoles {
    private var count = 0
    private var ordering: ObjectIdentifier?

    /// Some console shows: the numbers go on the lights.
    var up: Bool { count > 0 }

    mutating func shows() { count += 1 }

    /// `console` asks `ask` of Change order: `start`, `done` or `back`.
    mutating func order(_ ask: String, by console: AnyObject) {
        ordering = ask == "start" ? ObjectIdentifier(console) : nil
    }

    /// `console` leaves the screen. True when its Change order still runs: it owes the Back.
    mutating func leaves(_ console: AnyObject) -> Bool {
        count = max(0, count - 1)
        guard ordering == ObjectIdentifier(console) else { return false }
        ordering = nil
        return true
    }
}

extension GamepadManager {
    /// One light this manager wrote, and what it found there first.
    struct ShownLight {
        var number: UInt8?
        let colour: GCColor?
        let playerIndex: GCControllerPlayerIndex
    }

    /// Where the remembered order is kept. Files outside the caches are not kept on Apple TV.
    static var tableDirectory: URL? {
        #if os(tvOS)
        let base = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first
        #else
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
        #endif
        return base?.appendingPathComponent(Bundle.main.bundleIdentifier ?? "io.unom.punktfunk")
    }

    /// Open the process's table on the remembered order, hear the time once a second, and follow
    /// the app to and from the foreground for the lights.
    func openTable() {
        if let dir = Self.tableDirectory {
            feed(["event": "open", "dir": dir.path])
        }
        let timer = Timer(timeInterval: 1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tickTable() }
        }
        RunLoop.main.add(timer, forMode: .common)
        #if os(macOS)
        let names = [(NSApplication.didBecomeActiveNotification, true),
                     (NSApplication.willResignActiveNotification, false)]
        #else
        let names = [(UIApplication.didBecomeActiveNotification, true),
                     (UIApplication.willResignActiveNotification, false)]
        #endif
        for (name, active) in names {
            observers.append(NotificationCenter.default.addObserver(
                forName: name, object: nil, queue: .main
            ) { [weak self] _ in
                MainActor.assumeIsolated {
                    self?.appActive = active
                    self?.syncLights()
                }
            })
        }
    }

    /// One event into the table. A board that moved or removed a number is published, and
    /// `boards` hears it first.
    @discardableResult
    func feed(_ event: [String: Any]) -> PlayerBoard {
        guard let next = PlayerBoard.step(event) else { return board }
        if next.board || !next.removed.isEmpty {
            board = next
            boards.send(next)
        }
        return next
    }

    /// The table hears every counted controller that connected or left since the last call. A
    /// stored "Use controller" pin places its controller first, once, and is cleared.
    func count(_ counted: [DiscoveredController]) {
        let live = Set(counted.map { ObjectIdentifier($0.controller) })
        let present = Set(controllers.map { ObjectIdentifier($0.controller) })
        sc2Lent = sc2Lent.filter { present.contains($0.key) }
        for (key, pad) in handles where !live.contains(key) {
            handles[key] = nil
            pressedAt[pad] = nil
            feed(["event": "gone", "pad": pad])
        }
        for dc in counted where handles[ObjectIdentifier(dc.controller)] == nil {
            if let lent = sc2Lent.removeValue(forKey: ObjectIdentifier(dc.controller)),
               board.card(lent) != nil {
                handles[ObjectIdentifier(dc.controller)] = lent
                continue
            }
            let pad = nextHandle
            nextHandle += 1
            handles[ObjectIdentifier(dc.controller)] = pad
            feed([
                "event": "connected", "pad": pad, "name": dc.name, "at_start": !opened,
                "key": "\(dc.controller.vendorName ?? "Controller")|\(dc.productCategory)",
            ])
            if Self.placesPin(pin, id: dc.id) {
                feed(["event": "place", "pad": pad])
                pin = ""
                UserDefaults.standard.removeObject(forKey: DefaultsKey.gamepadID)
            }
        }
    }

    /// A stored pin names this controller: its `vendorName|productCategory` fingerprint, with
    /// `#n` for the nth connected twin, as the old setting stored it.
    nonisolated static func placesPin(_ pin: String, id: String) -> Bool {
        !pin.isEmpty && pin == id
    }

    /// Numbers moved: the captures and feedback reconcile against `forwarded` again.
    func publishNumbers() {
        let list = forwarded
        forwarded = list
        syncLights()
    }

    private func tickTable() {
        let next = feed(["event": "tick"])
        if next.board || !next.removed.isEmpty { publishNumbers() }
    }

    /// The table's handle for a controller, while it is counted.
    public func handle(for controller: DiscoveredController) -> Int32? {
        handles[ObjectIdentifier(controller.controller)]
    }

    /// The controller with the table's handle `pad`, while it is counted.
    func controller(_ pad: Int32) -> DiscoveredController? {
        controllers.first { handles[ObjectIdentifier($0.controller)] == pad }
    }

    /// The controller's card on the board.
    public func card(for controller: DiscoveredController) -> PlayerBoard.Card? {
        handle(for: controller).flatMap(board.card)
    }

    /// The wire pad index a controller streams on, its number minus one; nil while it rests.
    public func padIndex(for controller: DiscoveredController) -> UInt8? {
        handle(for: controller).flatMap(board.index).map(UInt8.init)
    }

    /// The arrival's `flags` word for wire pad `index`, with the placed mark when it applies.
    func arrival(_ index: UInt32) -> UInt32 {
        GamepadWire.arrival(index: index, placed: board.placed(index))
    }

    /// Each held number a stream on `side` shows, with the seconds it still waits.
    public func held(on side: UUID) -> [(number: UInt8, seconds: UInt32)] {
        board.held(on: side, holding: holding)
    }

    /// The side whose host keeps wire pad `index` for a held number holds it here.
    public func holds(_ index: UInt32, on side: UUID) -> Bool {
        holding[side]?.contains(index) == true
    }

    /// Change order waits for `pad`'s first press: until then it steers no menu.
    func awaits(_ pad: Int32) -> Bool { board.awaits(pad) }

    /// A button, or a stick past half its travel, on a controller. A numbered controller that
    /// pressed within the last second tells the rules nothing new, so it is not sent. During a
    /// split a press off every stream says it is no game's.
    public func pressed(_ controller: GCController) {
        if let pad = handles[ObjectIdentifier(controller)] { pressed(handle: pad) }
    }

    func pressed(handle pad: Int32) {
        guard pad != 0 else { return }
        if pad == sc2Pad { sc2Used = true }
        let now = Date()
        if let c = board.card(pad), c.number != nil, !c.awaits,
           let last = pressedAt[pad], now.timeIntervalSince(last) < 1 { return }
        pressedAt[pad] = now
        var event: [String: Any] = ["event": "pressed", "pad": pad]
        if sides.outOfGame(pad) { event["in_game"] = false }
        if feed(event).board { publishNumbers() }
    }

    /// The console's Player row: swap with whoever holds number `to`.
    public func step(_ id: String, to: Int) {
        guard let pad = Int32(id) else { return }
        if feed(["event": "step", "pad": pad, "to": to]).board { publishNumbers() }
    }

    public func forget(_ id: String) {
        guard let pad = Int32(id) else { return }
        if feed(["event": "forget", "pad": pad]).board { publishNumbers() }
    }

    /// Change order from `console`: `start`, `done` or `back`.
    public func order(_ ask: String, by console: AnyObject) {
        consoles.order(ask, by: console)
        if feed(["event": "order", "ask": ask]).board { publishNumbers() }
    }

    /// A stream starts on `side`, and its window comes to the front. Numbers hold still until
    /// the last stream ends, and the lights are the host's: what this manager wrote is let go
    /// without a restore.
    func streamStarted(side: UUID) {
        let first = streams == 0
        moveSides { $0.streamStarts(side) }
        guard first else { return }
        limitSc2Scan()
        countSc2Pad()
        lights.removeAll()
        if feed(["event": "playing", "on": true]).board { publishNumbers() }
    }

    /// The stream on `side` ends. Beside another stream on its split window, the numbers its
    /// host `held` (wire indices) give up their places; a stream in another window keeps them
    /// held. With none left every hold ends, and the numbers' lights come back once the
    /// stream's feedback has put its own out.
    func streamEnded(side: UUID, held: [UInt32]) {
        moveSides { $0.streamEnds(side) }
        guard streams == 0 else {
            guard sides.holdsOwn(side) else { return }
            for index in held { feed(["event": "hold_ends", "number": index + 1]) }
            if !held.isEmpty { publishNumbers() }
            return
        }
        feed(["event": "playing", "on": false])
        limitSc2Scan()
        countSc2Pad()
        publishNumbers()
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                for key in self.lights.keys { self.lights[key]?.number = nil }
                self.syncLights()
            }
        }
    }

    /// `console` is on screen (`true`) or gone: its numbers show on the lights meanwhile. A
    /// console that goes with its Change order running sends the Back.
    public func consoleShowing(_ on: Bool, by console: AnyObject) {
        if on {
            consoles.shows()
        } else if consoles.leaves(console) {
            order("back", by: console)
        }
        syncLights()
    }

    /// Each numbered controller shows its number while a console is up, no stream runs and the
    /// app is in front. Otherwise a light this manager wrote goes back to what it found.
    func syncLights() {
        let show = consoles.up && streams == 0 && appActive
        for dc in controllers {
            let key = ObjectIdentifier(dc.controller)
            let c = dc.controller
            if show, let card = handles[key].flatMap(board.card), let number = card.number {
                var lit = lights[key] ?? ShownLight(number: nil, colour: c.light?.color,
                                                    playerIndex: c.playerIndex)
                guard lit.number != number else { continue }
                lit.number = number
                lights[key] = lit
                Self.paint(c, card.colour ?? [255, 255, 255])
                c.playerIndex = GCControllerPlayerIndex(rawValue: Int(number) - 1) ?? .indexUnset
            } else if let lit = lights.removeValue(forKey: key) {
                if let colour = lit.colour { c.light?.color = colour }
                c.playerIndex = lit.playerIndex
            }
        }
        let live = Set(controllers.map { ObjectIdentifier($0.controller) })
        lights = lights.filter { live.contains($0.key) }
    }

    private static func paint(_ c: GCController, _ rgb: [UInt8]) {
        guard rgb.count == 3 else { return }
        c.light?.color = GCColor(red: Float(rgb[0]) / 255, green: Float(rgb[1]) / 255,
                                 blue: Float(rgb[2]) / 255)
    }

    /// The console's Identify: a rumble, and with no stream three white flashes over about a
    /// second, then the number's light again.
    public func identify(_ id: String) {
        guard let dc = Int32(id).flatMap(controller) else { return }
        try? Self.pulse(dc.controller)
        guard streams == 0, let light = dc.controller.light else { return }
        let before = light.color
        let key = ObjectIdentifier(dc.controller)
        for step in 0..<Self.flashes {
            DispatchQueue.main.asyncAfter(deadline: .now() + Double(step) * Self.flashEvery) {
                MainActor.assumeIsolated {
                    let on: Float = step % 2 == 0 ? 1 : 0
                    light.color = GCColor(red: on, green: on, blue: on)
                }
            }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + Double(Self.flashes) * Self.flashEvery) {
            [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                if self.lights[key] != nil {
                    self.lights[key]?.number = nil
                    self.syncLights()
                } else {
                    light.color = before
                }
            }
        }
    }

    /// Identify's light changes this often, this many times: on, off, on…
    private static let flashEvery = 0.15
    private static let flashes = 6

    /// One firm 0.35 s rumble on `controller`.
    public static func pulse(_ controller: GCController) throws {
        guard let engine = controller.haptics?.createEngine(withLocality: .default) else { return }
        try engine.start()
        let pulse = CHHapticEvent(
            eventType: .hapticContinuous,
            parameters: [CHHapticEventParameter(parameterID: .hapticIntensity, value: 1)],
            relativeTime: 0, duration: 0.35)
        try engine.makePlayer(with: CHHapticPattern(events: [pulse], parameters: []))
            .start(atTime: CHHapticTimeImmediate)
        // The closure holds the engine until the pulse has played.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { engine.stop() }
    }

    /// A pad with no GameController device joins the rules, in use at once. Its handle and wire
    /// index; nil when every number is taken.
    public func reserveExternalPad(key: String) -> (handle: Int32, index: UInt32)? {
        let pad = connectExternal(key: key)
        guard let index = board.index(pad) else {
            feed(["event": "gone", "pad": pad])
            return nil
        }
        return (pad, index)
    }

    /// A pad with no GameController device joins the rules, in use at once or, `atStart`, at
    /// rest until its first press.
    func connectExternal(key: String, atStart: Bool = false) -> Int32 {
        let pad = nextExternal
        nextExternal -= 1
        feed(["event": "connected", "pad": pad, "key": key, "name": "", "at_start": atStart])
        return pad
    }

    /// `controller` plays after a placed Steam Controller that a capture is still opening. The
    /// host builds the pads as they are declared and a game counts them in that order, so this
    /// one is declared after it.
    func waitsForSc2(_ controller: DiscoveredController) -> Bool {
        guard let number = card(for: controller)?.number else { return false }
        return awaitedSc2.contains { pad in
            board.card(pad).map { $0.placed && ($0.number ?? .max) < number } ?? false
        }
    }

    /// The external pad left; its owner sends the remove. A Steam Controller's card that its
    /// GameController twin took back stays.
    public func releaseExternalPad(_ handle: Int32) {
        guard !handles.values.contains(handle) else { return }
        feed(["event": "gone", "pad": handle])
    }
}
