// The order of a VR stream's space, window and stream on a Vision Pro, with fakes for all three: every order
// of the events, and nothing left behind by any. No time passes: the tests say when a wait is over.

#if os(macOS)
import XCTest
@testable import PunktfunkKit

@MainActor
final class VisionVrRunTests: XCTestCase {
    func testAStreamFromTheWindowIntoTheSpaceAndBack() async {
        let rig = RunRig()
        await rig.send(.opened, .layer, .streamEnds)
        XCTAssertEqual(rig.log, [
            "space.open", "window.dismiss", "stream.active true", "stream.start", "window.open", "space.dismiss", "over",
        ])
        XCTAssertEqual(rig.ends, [.hostEnded])
    }

    /// The space is up and black, and the app's window is gone.
    func testASpaceThatGetsNoLayerEnds() async {
        for way in [RunEvent.limit, .window] {
            let rig = RunRig()
            await rig.send(.opened)
            XCTAssertFalse(rig.hasWindow)
            await rig.send(way)
            XCTAssertEqual(rig.ends, [.spaceUnavailable], "\(way)")
            XCTAssertEqual(rig.log.last, "over")
            XCTAssertTrue(rig.hasWindow)
        }
        XCTAssertEqual(VisionVrRun<Int>.layerLimit, .seconds(5))
    }

    /// The wearer opened the app to leave the space. No second window opens.
    func testAWindowDuringAStreamEndsIt() async {
        let rig = RunRig()
        await rig.send(.opened, .layer, .window)
        XCTAssertEqual(rig.log.suffix(3), ["stream.stop", "space.dismiss", "over"])
        XCTAssertFalse(rig.log.contains("window.open"))
        XCTAssertEqual(rig.ends, [.stopped])
    }

    /// The next stream's space would go with the second.
    func testAnEndToldTwiceCountsOnce() async {
        let rig = RunRig()
        await rig.send(.opened, .layer, .streamEnds)
        await rig.onEnd?(.hostEnded)
        XCTAssertEqual(rig.ends, [.hostEnded])
        XCTAssertEqual(rig.log.suffix(2), ["space.dismiss", "over"])
        XCTAssertEqual(rig.log.filter { $0 == "space.dismiss" }.count, 1)
    }

    /// The layer came first, so a stream runs: it ends by itself, and says how.
    func testASpaceThatIsRefusedAfterItsLayerStopsTheStream() async {
        for (answer, asked, end) in [(RunEvent.failed, "stream.spaceFailed", VrStreamEnd.spaceClosed),
                                     (.cancelled, "stream.stop", .stopped)] {
            let rig = RunRig()
            await rig.send(.layer, answer)
            XCTAssertEqual(rig.log, [
                "space.open", "stream.active true", "stream.start", asked, "space.dismiss", "over",
            ])
            XCTAssertEqual(rig.ends, [end])
        }
    }

    func testASpaceThatIsRefusedLeavesTheWindow() async {
        let rig = RunRig()
        await rig.send(.failed)
        XCTAssertEqual(rig.log, ["space.open", "space.dismiss", "over"])
        XCTAssertEqual(rig.ends, [.spaceUnavailable])
    }

    /// It could not be dismissed yet, and would come up after the end.
    func testAnEndWaitsForTheSpaceThatStillOpens() async {
        let rig = RunRig()
        await rig.send(.layer, .streamEnds)
        XCTAssertEqual(rig.log.last, "stream.start")
        await rig.send(.opened)
        XCTAssertEqual(rig.log.suffix(2), ["space.dismiss", "over"])
        XCTAssertFalse(rig.log.contains("window.dismiss"))
    }

    /// The next stream could never start.
    func testASpaceThatIsNeverAnsweredEnds() async {
        let rig = RunRig()
        await rig.send(.answerLimit)
        XCTAssertEqual(rig.log, ["space.open", "space.dismiss", "over"])
        XCTAssertEqual(rig.ends, [.spaceUnavailable])
        XCTAssertTrue(rig.hasWindow)
        XCTAssertEqual(VisionVrRun<Int>.answerLimit, .seconds(30))
    }

    /// Its layer shows that the space is there, so the stream goes on, and its end waits no longer.
    func testAStreamWhoseSpaceIsNeverAnsweredGoesOnToItsEnd() async {
        for order in [[RunEvent.layer, .answerLimit, .streamEnds], [.layer, .streamEnds, .answerLimit]] {
            let rig = RunRig()
            for event in order.dropLast() { await rig.send(event) }
            XCTAssertEqual(rig.log.last, "stream.start", "\(order)")
            await rig.send(order[2])
            XCTAssertEqual(rig.log.suffix(2), ["space.dismiss", "over"], "\(order)")
            XCTAssertEqual(rig.ends, [.hostEnded], "\(order)")
        }
    }

    func testASpaceThatIsAnsweredLateDuringItsStreamClosesTheWindow() async {
        let rig = RunRig()
        await rig.send(.layer, .answerLimit, .opened)
        XCTAssertEqual(rig.log.suffix(2), ["stream.start", "window.dismiss"])
        await rig.send(.streamEnds)
        XCTAssertEqual(rig.log.suffix(3), ["window.open", "space.dismiss", "over"])
    }

    /// It is black, and in front of the wearer.
    func testASpaceThatOpensAfterItsRunGoes() async {
        for order in [[RunEvent.answerLimit], [.layer, .answerLimit, .streamEnds]] {
            let rig = RunRig()
            for event in order { await rig.send(event) }
            await rig.send(.opened)
            XCTAssertEqual(rig.log.suffix(3), ["space.dismiss", "over", "space.dismiss"], "\(order)")
            XCTAssertFalse(rig.hasSpace, "\(order)")
            XCTAssertTrue(rig.hasWindow, "\(order)")
            XCTAssertEqual(rig.ends.count, 1, "\(order)")
        }
        let refused = RunRig()
        await refused.send(.answerLimit, .failed)
        XCTAssertEqual(refused.log.suffix(2), ["space.dismiss", "over"])
    }

    /// The app has one space: with a newer run it is that one's, until that one is over.
    func testASpaceThatOpensLateStaysForANewerRun() async {
        for isOver in [false, true] {
            let first = RunRig()
            await first.send(.answerLimit)
            let next = RunRig()
            await next.send(.opened, .layer)
            if isOver { await next.send(.streamEnds) }
            await first.send(.opened)
            XCTAssertEqual(first.log.last, isOver ? "space.dismiss" : "over")
        }
    }

    func testALayerThatCannotBeDrawnToEnds() async {
        let rig = RunRig(makes: false)
        await rig.send(.opened, .layer)
        XCTAssertEqual(rig.ends, [.spaceUnavailable])
        XCTAssertEqual(rig.log.suffix(3), ["window.open", "space.dismiss", "over"])
    }

    /// The wearer opens the app again later, and has a window then.
    func testAWindowThatDoesNotComeHoldsNothingUp() async {
        let rig = RunRig(windowComes: false)
        await rig.send(.opened, .layer, .streamEnds)
        XCTAssertEqual(rig.shortPauses, 30)
        XCTAssertEqual(rig.log.suffix(3), ["window.open", "space.dismiss", "over"])
    }

    func testTheStreamHearsOfARecentringAndOfTheAppsActivity() async {
        let rig = RunRig(isActive: false)
        rig.run.recentred()
        rig.run.setActive(true)
        await rig.send(.opened, .layer)
        rig.run.recentred()
        rig.run.setActive(false)
        XCTAssertEqual(rig.log.suffix(4), ["stream.active true", "stream.start", "stream.recentred", "stream.active false"])
        await rig.send(.streamEnds)
        let log = rig.log
        rig.run.recentred()
        rig.run.setActive(true)
        XCTAssertEqual(rig.log, log)
    }

    /// Without the setting only while the wearer is there, and never past the end.
    func testTheDisplayIsHeldAwakeAsTheSettingSays() async {
        for keepAwake in [true, false] {
            let rig = RunRig(keepAwake: keepAwake)
            await rig.send(.opened, .layer)
            XCTAssertEqual(rig.isAwake, true)
            rig.run.setActive(false)
            XCTAssertEqual(rig.isAwake, keepAwake)
            rig.run.setActive(true)
            XCTAssertEqual(rig.isAwake, true)
            await rig.send(.streamEnds)
            XCTAssertEqual(rig.isAwake, false)
            rig.run.setActive(true)
            XCTAssertEqual(rig.isAwake, false)
        }
    }

    /// Whatever the order, a run ends once, the wearer has the window or the space at every moment, and what
    /// comes late does nothing. The events come one by one, and at each place in the order two in one go.
    func testEveryOrderOfTheEvents() async {
        for answer in [RunEvent.opened, .failed, .cancelled, .answerLimit] {
            for (order, twin) in Self.orders([answer, .layer, .limit, .window, .streamEnds]).flatMap({ o in o.indices.map { (o, $0) } }) {
                let rig = RunRig()
                for (i, event) in order.enumerated() { await rig.send(event, settles: i != twin) }
                // The limit and the stream may have started after their turn.
                await rig.send(.limit, .streamEnds)
                XCTAssertEqual(rig.ends.count, 1, "\(order)")
                XCTAssertTrue(rig.hasWindow, "\(order)")
                XCTAssertEqual(rig.isAwake, false, "\(order)")
                XCTAssertEqual(rig.log.suffix(2), ["space.dismiss", "over"], "\(order)")
                XCTAssertEqual(rig.log.filter { $0 == "space.dismiss" }.count, 1, "\(order)")
                XCTAssertEqual(rig.problems, [], "\(order)")
                XCTAssertFalse(rig.streams, "\(order)")
                let log = rig.log
                for event in order { await rig.send(event, settles: event == order.last) }
                XCTAssertEqual(rig.log, log, "\(order)")
            }
        }
    }

    private static func orders(_ events: [RunEvent]) -> [[RunEvent]] {
        guard events.count > 1 else { return [events] }
        return events.indices.flatMap { i -> [[RunEvent]] in
            var rest = events
            let first = rest.remove(at: i)
            return orders(rest).map { [first] + $0 }
        }
    }
}

private enum RunEvent {
    /// What came of the ask for the space.
    case opened, failed, cancelled
    /// The time for that answer is over.
    case answerLimit
    case layer
    /// The time for the layer is over.
    case limit
    /// The wearer opens the app.
    case window
    case streamEnds
}

/// One run over fakes, which keep the app's window and note each moment without window and space.
@MainActor
private final class RunRig {
    private(set) var log: [String] = []
    private(set) var ends: [VrStreamEnd] = []
    private(set) var problems: [String] = []
    private(set) var hasWindow = true
    private(set) var isAwake: Bool?
    private(set) var shortPauses = 0
    private(set) var run: VisionVrRun<Int>!
    /// How the stream tells the run of its end.
    private(set) var onEnd: (@MainActor (VrStreamEnd) async -> Void)?
    private let windowComes: Bool
    private(set) var hasSpace = false
    private var stream: FakeRunStream?
    private var answer: UnsafeContinuation<VrStreamEnd?, Never>?
    private var limit: UnsafeContinuation<Void, Never>?
    private var answerLimit: UnsafeContinuation<Void, Never>?

    init(keepAwake: Bool = true, isActive: Bool = true, makes: Bool = true, windowComes: Bool = true) {
        self.windowComes = windowComes
        run = VisionVrRun<Int>(
            scenes: VisionVrScenes(
                openSpace: { [unowned self] in
                    log.append("space.open")
                    let failure = await withUnsafeContinuation { answer = $0 }
                    hasSpace = failure == nil
                    return failure
                },
                dismissSpace: { [unowned self] in
                    log.append("space.dismiss")
                    if answer != nil, answerLimit != nil { problems.append("dismissed a space that still opens") }
                    await Task.yield()
                    hasSpace = false
                    check()
                },
                openWindow: { [unowned self] in
                    log.append("window.open")
                    if windowComes { Task { self.windowCame() } }
                },
                dismissWindow: { [unowned self] in
                    log.append("window.dismiss")
                    hasWindow = false
                    check()
                },
                holdAwake: { [unowned self] in isAwake = $0 }),
            keepAwake: keepAwake, isActive: isActive,
            makeStream: { [unowned self] _, onEnd in
                self.onEnd = onEnd
                guard makes else { return nil }
                stream = FakeRunStream(log: { [unowned self] in log.append($0) }, onEnd: onEnd)
                return stream
            },
            pause: { [unowned self] duration in
                switch duration {
                case VisionVrRun<Int>.layerLimit: await withUnsafeContinuation { self.limit = $0 }
                case VisionVrRun<Int>.answerLimit: await withUnsafeContinuation { self.answerLimit = $0 }
                default:
                    shortPauses += 1
                    await Task.yield()
                }
            },
            onOver: { [unowned self] end in
                log.append("over")
                ends.append(end)
            })
        run.open()
    }

    private func check() { if !hasWindow, !hasSpace { problems.append("neither window nor space") } }

    private func windowCame() {
        hasWindow = true
        run.windowCame()
    }

    /// The stream runs.
    var streams: Bool { stream?.runs == true }

    /// Each event, once the main queue has run dry after the last one, unless that one says not to.
    func send(_ events: RunEvent..., settles: Bool = true) async {
        if log.isEmpty { await settle() }
        for event in events {
            switch event {
            case .opened: say(nil)
            case .failed: say(.spaceUnavailable)
            case .cancelled: say(.stopped)
            case .answerLimit:
                answerLimit?.resume()
                answerLimit = nil
            case .layer: run.layerCame(1)
            case .limit:
                limit?.resume()
                limit = nil
            case .window: windowCame()
            case .streamEnds: stream?.end(.hostEnded)
            }
            if settles { await settle() }
        }
    }

    private func say(_ failure: VrStreamEnd?) {
        let waiting = answer
        answer = nil
        waiting?.resume(returning: failure)
    }

    /// Everything here runs on the main queue, and its longest chain is the way back, with 30 short pauses when
    /// no window comes.
    private func settle() async { for _ in 0..<(windowComes ? 25 : 100) { await Task.yield() } }
}

private final class FakeRunStream: VisionVrStream {
    private let log: (String) -> Void
    private var onEnd: (@MainActor (VrStreamEnd) async -> Void)?

    init(log: @escaping (String) -> Void, onEnd: @escaping @MainActor (VrStreamEnd) async -> Void) {
        (self.log, self.onEnd) = (log, onEnd)
    }

    private(set) var runs = false

    /// Once, as `VisionVrSession` does.
    func end(_ how: VrStreamEnd) {
        guard let onEnd else { return }
        (self.onEnd, runs) = (nil, false)
        Task { @MainActor in await onEnd(how) }
    }

    func start() {
        log("stream.start")
        runs = true
    }
    func stop() {
        log("stream.stop")
        end(.stopped)
    }
    func spaceFailed() {
        log("stream.spaceFailed")
        end(.spaceClosed)
    }
    func recentred() { log("stream.recentred") }
    func setActive(_ isActive: Bool) { log("stream.active \(isActive)") }
}
#endif
