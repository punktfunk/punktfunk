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
    /// A host that answers a fetch at once, when the test says so, or never.
    private final class StallingHost: ClipboardWire, @unchecked Sendable {
        private let lock = NSLock()
        private var events: [PunktfunkConnection.ClipEvent] = []
        private var fetches: [String] = []
        private var cancels: [UInt32] = []
        private var offers = 0
        private var answers: [String: Data] = [:]

        /// The format of each fetch it got. Fetches are numbered from 1.
        var fetched: [String] { lock.withLock { fetches } }
        var cancelled: [UInt32] { lock.withLock { cancels } }
        /// How many offers named a format.
        var offered: Int { lock.withLock { offers } }
        func send(_ event: PunktfunkConnection.ClipEvent) { lock.withLock { events.append(event) } }
        func answer(_ xferId: UInt32, with text: String) {
            send(.data(xferId: xferId, chunk: Data(text.utf8), last: true))
        }
        func answerTextAtOnce(with text: String) {
            lock.withLock { answers[ClipboardPasteboardTests.text] = Data(text.utf8) }
        }
        /// Ends every fetch so far without bytes.
        func refuseAll() {
            lock.withLock {
                for id in fetches.indices { events.append(.cancelled(id: UInt32(id) + 1)) }
            }
        }

        let fileRefusal: PunktfunkConnection.FileRefusal? = nil
        func clipControl(enabled: Bool, files: Bool) {}
        func clipFiles(seq: UInt32, paths: [String]) -> Bool { false }
        func clipOffer(seq: UInt32, kinds: [PunktfunkConnection.ClipKind]) {
            lock.withLock { offers += kinds.isEmpty ? 0 : 1 }
        }
        func clipFetch(seq: UInt32, mime: String, fileIndex: UInt32) -> UInt32? {
            lock.withLock {
                fetches.append(mime)
                let id = UInt32(fetches.count)
                if let answer = answers[mime] {
                    events.append(.data(xferId: id, chunk: answer, last: true))
                }
                return id
            }
        }
        func clipServe(reqId: UInt32, data: Data, last: Bool) {}
        func clipCancel(id: UInt32) { lock.withLock { cancels.append(id) } }
        func nextClipboard(timeoutMs: UInt32) throws -> PunktfunkConnection.ClipEvent? {
            Thread.sleep(forTimeInterval: 0.005)
            return lock.withLock { events.isEmpty ? nil : events.removeFirst() }
        }
    }

    private static let text = "text/plain;charset=utf-8"
    private static let rtf = "text/rtf"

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
            seq: 1, kinds: [.init(mime: Self.text), .init(mime: Self.rtf)]))
        poll { board.types?.contains(.string) == true }
        body(host, board)
    }

    private func poll(for limit: TimeInterval = 5, until done: () -> Bool) {
        let deadline = Date(timeIntervalSinceNow: limit)
        while !done(), Date() < deadline { Thread.sleep(forTimeInterval: 0.005) }
    }

    /// Waits for a copy newer than change count `count`, until it can be pasted: the pasteboard is
    /// empty for a moment after its count went up.
    private func pollCopy(on board: NSPasteboard, after count: Int) {
        poll { board.changeCount != count && board.types?.contains(.string) == true }
    }

    /// How long `paste` holds the thread, which is the main thread for another app's paste.
    private func seconds(_ paste: () -> Void) -> TimeInterval {
        let pressed = ProcessInfo.processInfo.systemUptime
        paste()
        return ProcessInfo.processInfo.systemUptime - pressed
    }

    /// The paste asks for both formats, and only the first gets the long wait. The transfer runs
    /// for 10 s, and then the same copy pastes once the host answers.
    func testAPasteFromAStalledHostGivesUpSoonAndTheNextOneWorks() {
        withHostCopy { host, board in
            let placed = board.changeCount
            XCTAssertEqual(seconds {
                XCTAssertNil(board.data(forType: .string))
                XCTAssertNil(board.data(forType: .rtf))
            }, 2.25, accuracy: 0.5)
            let rest = seconds { poll(for: 12) { !host.cancelled.isEmpty } }
            XCTAssertEqual(rest, 8.25, accuracy: 1)
            XCTAssertEqual(host.cancelled.first, 1, "the host stops sending what nobody waits for")

            pollCopy(on: board, after: placed)
            host.answerTextAtOnce(with: "fresh")
            XCTAssertEqual(board.data(forType: .string), Data("fresh".utf8))
            XCTAssertEqual(host.offered, 0, "the host's own copy is not offered back to it")
        }
    }

    /// The app prefers the RTF, which never comes. The same paste still gets the text.
    func testAFormatThatNeverComesLeavesTheNextOneToPaste() {
        withHostCopy { host, board in
            host.answerTextAtOnce(with: "text")
            XCTAssertLessThan(seconds {
                XCTAssertNil(board.data(forType: .rtf))
                XCTAssertEqual(board.data(forType: .string), Data("text".utf8))
            }, 2.5)
        }
    }

    /// Bytes that take longer than the paste waits are there for the next one.
    func testBytesThatCameTooLateAreInTheNextPaste() {
        withHostCopy { host, board in
            let placed = board.changeCount
            XCTAssertNil(board.data(forType: .string))
            Thread.sleep(forTimeInterval: 1)
            host.answer(1, with: "late")
            pollCopy(on: board, after: placed)
            XCTAssertEqual(seconds {
                XCTAssertEqual(board.data(forType: .string), Data("late".utf8))
            }, 0, accuracy: 0.2)
            XCTAssertEqual(host.fetched.filter { $0 == Self.text }.count, 1)
            XCTAssertEqual(host.cancelled, [])
            Thread.sleep(forTimeInterval: 1)
            XCTAssertEqual(host.offered, 0, "the host's own copy is not offered back to it")
        }
    }

    /// The person copied something on the Mac while the bytes were on their way.
    func testLateBytesLeaveANewerLocalCopyAlone() {
        withHostCopy { host, board in
            XCTAssertNil(board.data(forType: .string))
            board.clearContents()
            board.setString("mine", forType: .string)
            let copied = board.changeCount
            host.answer(1, with: "late")
            Thread.sleep(forTimeInterval: 1.5)
            XCTAssertEqual(board.changeCount, copied)
            XCTAssertEqual(board.string(forType: .string), "mine")
        }
    }

    /// The person copied something else on the host while the bytes were on their way.
    func testLateBytesAreNotPastedForANewerHostCopy() {
        withHostCopy { host, board in
            XCTAssertNil(board.data(forType: .string))
            var placed = board.changeCount
            host.send(.remoteOffer(seq: 2, kinds: [.init(mime: Self.text)]))
            pollCopy(on: board, after: placed)
            placed = board.changeCount
            host.answer(1, with: "late")
            Thread.sleep(forTimeInterval: 1.5)
            XCTAssertEqual(board.changeCount, placed)
            host.answerTextAtOnce(with: "newer")
            XCTAssertEqual(board.data(forType: .string), Data("newer".utf8))
        }
    }

    /// The text misses its short wait, then puts the copy back while the RTF is still on its way. A
    /// paste of the RTF waits for that transfer, and the text stays at hand.
    func testAPasteJoinsATransferThatStillRuns() {
        withHostCopy { host, board in
            let placed = board.changeCount
            XCTAssertNil(board.data(forType: .rtf))
            XCTAssertNil(board.data(forType: .string))
            XCTAssertEqual(host.fetched, [Self.rtf, Self.text])
            Thread.sleep(forTimeInterval: 0.6)
            host.answer(2, with: "text")
            pollCopy(on: board, after: placed)
            DispatchQueue.global().asyncAfter(deadline: .now() + 0.5) {
                host.answer(1, with: "rtf")
            }
            XCTAssertEqual(board.data(forType: .rtf), Data("rtf".utf8))
            XCTAssertEqual(board.data(forType: .string), Data("text".utf8))
            XCTAssertEqual(host.fetched, [Self.rtf, Self.text])
        }
    }

    /// A clipboard manager reads each new pasteboard at once. A host that has nothing to give must
    /// not have it freeze the app again and again.
    func testAHostCopyIsPlacedAgainOnlyOnceWithoutBytes() {
        withHostCopy { host, board in
            var placed = board.changeCount
            XCTAssertNil(board.data(forType: .string))
            host.refuseAll()
            pollCopy(on: board, after: placed)
            XCTAssertNotEqual(board.changeCount, placed)
            placed = board.changeCount
            XCTAssertNil(board.data(forType: .string))
            XCTAssertEqual(host.fetched.filter { $0 == Self.text }.count, 2)
            host.refuseAll()
            Thread.sleep(forTimeInterval: 1.5)
            XCTAssertEqual(board.changeCount, placed)
        }
    }
    #endif
}
