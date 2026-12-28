import XCTest
#if os(macOS)
import AppKit
#endif
@testable import PunktfunkKit

final class ClipboardPasteboardTests: XCTestCase {
    /// A pasteboard whose read takes a while, like iOS's paste alert: `copyDuringRead` lands
    /// while it waits, and the read then returns that newer content.
    private final class SlowPasteboard: ClipboardPasteboard {
        var changeCount = 7
        var content = "offered"
        var copyDuringRead: String?
        var typeIdentifiers: [String] { [] }
        func read(wire: String) -> Data? {
            if let newer = copyDuringRead {
                content = newer
                changeCount += 1
            }
            return Data(content.utf8)
        }
        func installLazy(utis: [String], fetch: @escaping ClipboardFetch) -> Int { changeCount }
        func installResolved(_ items: [(uti: String, data: Data)]) -> Int { changeCount }
        func clear() -> Int { changeCount }
        var resolvesPendingOfferOnTeardown: Bool { false }
        func startObserving(onActivate: @escaping () -> Void) {}
        func stopObserving() {}
    }

    func testAReadServesWhatWasOffered() {
        let pasteboard = SlowPasteboard()
        XCTAssertEqual(
            pasteboard.read(wire: "text/plain", unchangedSince: 7), Data("offered".utf8))
    }

    /// The host asked for the offer at change count 7. A copy that lands while the read waits
    /// on the paste alert is not that offer, and may be a password: nothing is served.
    func testACopyDuringTheReadServesNothing() {
        let pasteboard = SlowPasteboard()
        pasteboard.copyDuringRead = "a password"
        XCTAssertNil(pasteboard.read(wire: "text/plain", unchangedSince: 7))
    }

    #if os(macOS)
    /// A host that leaves every fetch open, or answers it at once.
    private final class StallingHost: ClipboardWire, @unchecked Sendable {
        private let lock = NSLock()
        private var events: [PunktfunkConnection.ClipEvent] = []
        private var fetches: UInt32 = 0
        private var cancels: [UInt32] = []
        private var offers = 0
        private var answer: Data?

        var cancelled: [UInt32] { lock.withLock { cancels } }
        /// How many offers named a format.
        var offered: Int { lock.withLock { offers } }
        func send(_ event: PunktfunkConnection.ClipEvent) { lock.withLock { events.append(event) } }
        func answerAtOnce(with data: Data) { lock.withLock { answer = data } }

        let fileRefusal: PunktfunkConnection.FileRefusal? = nil
        func clipControl(enabled: Bool, files: Bool) {}
        func clipFiles(seq: UInt32, paths: [String]) -> Bool { false }
        func clipOffer(seq: UInt32, kinds: [PunktfunkConnection.ClipKind]) {
            lock.withLock { offers += kinds.isEmpty ? 0 : 1 }
        }
        func clipFetch(seq: UInt32, mime: String, fileIndex: UInt32) -> UInt32? {
            lock.withLock {
                fetches += 1
                if let answer { events.append(.data(xferId: fetches, chunk: answer, last: true)) }
                return fetches
            }
        }
        func clipServe(reqId: UInt32, data: Data, last: Bool) {}
        func clipCancel(id: UInt32) { lock.withLock { cancels.append(id) } }
        func nextClipboard(timeoutMs: UInt32) throws -> PunktfunkConnection.ClipEvent? {
            Thread.sleep(forTimeInterval: 0.005)
            return lock.withLock { events.isEmpty ? nil : events.removeFirst() }
        }
    }

    /// Runs `body` on a pasteboard of its own, once it carries a host copy of text and RTF: the
    /// person's clipboard is not touched.
    private func withHostCopy(_ body: (StallingHost, NSPasteboard) -> Void) {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let host = StallingHost()
        let sync = ClipboardSync(wire: host, pasteboard: AppKitPasteboard(board))
        sync.start()
        defer { sync.stop() }
        host.send(.remoteOffer(
            seq: 1, kinds: [.init(mime: "text/plain;charset=utf-8"), .init(mime: "text/rtf")]))
        poll { board.types?.contains(.string) == true }
        body(host, board)
    }

    private func poll(until done: () -> Bool) {
        let deadline = Date(timeIntervalSinceNow: 5)
        while !done(), Date() < deadline { Thread.sleep(forTimeInterval: 0.005) }
    }

    /// The paste asks for both formats and blocks the main thread for one wait. Bytes that come
    /// after it reach no paste, and the same copy pastes once the host answers.
    func testAPasteFromAStalledHostGivesUpSoonAndTheNextOneWorks() {
        withHostCopy { host, board in
            let placed = board.changeCount
            let pressed = ProcessInfo.processInfo.systemUptime
            XCTAssertNil(board.data(forType: .string))
            XCTAssertNil(board.data(forType: .rtf))
            XCTAssertEqual(ProcessInfo.processInfo.systemUptime - pressed, 2, accuracy: 0.5)
            poll { !host.cancelled.isEmpty }
            XCTAssertEqual(host.cancelled, [1], "the host stops sending what nobody waits for")

            host.send(.data(xferId: 1, chunk: Data("late".utf8), last: true))
            poll { board.changeCount != placed }
            host.answerAtOnce(with: Data("fresh".utf8))
            XCTAssertEqual(board.data(forType: .string), Data("fresh".utf8))
            XCTAssertEqual(host.offered, 0, "the host's own copy is not offered back to it")
        }
    }

    /// A clipboard manager reads each new pasteboard at once. A host that stays silent must not
    /// have it freeze the app again and again.
    func testAHostCopyIsPlacedAgainOnlyOnce() {
        withHostCopy { host, board in
            var placed = board.changeCount
            XCTAssertNil(board.data(forType: .string))
            poll { board.changeCount != placed }
            XCTAssertNotEqual(board.changeCount, placed)
            placed = board.changeCount
            XCTAssertNil(board.data(forType: .string))
            poll { host.cancelled.count == 2 }
            Thread.sleep(forTimeInterval: 1)
            XCTAssertEqual(board.changeCount, placed)
        }
    }
    #endif
}
