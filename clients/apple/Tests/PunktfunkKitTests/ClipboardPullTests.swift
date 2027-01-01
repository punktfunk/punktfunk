import XCTest
@testable import PunktfunkKit

/// A host copy on a device whose pasteboard takes bytes and no promise, as on an iPhone.
final class ClipboardPullTests: XCTestCase {
    private static let text = "text/plain;charset=utf-8"
    private static let html = "text/html"
    private static let png = "image/png"

    /// Answers a fetch with what `answers` holds for its format, and leaves any other waiting.
    private final class FakeHost: ClipboardWire, @unchecked Sendable {
        private let lock = NSLock()
        private var events: [PunktfunkConnection.ClipEvent] = []
        private var fetches: [String] = []
        private var cancels: [UInt32] = []
        private var offers = 0
        private var answers: [String: String]
        init(_ answers: [String: String]) { self.answers = answers }

        var fetched: [String] { lock.withLock { fetches } }
        var cancelled: [UInt32] { lock.withLock { cancels } }
        /// How many offers named a format.
        var offered: Int { lock.withLock { offers } }
        func copies(_ seq: UInt32, _ mimes: [String], _ answers: [String: String]? = nil) {
            lock.withLock {
                if let answers { self.answers = answers }
                events.append(.remoteOffer(seq: seq, kinds: mimes.map { .init(mime: $0) }))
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
                    events.append(.data(xferId: id, chunk: Data(answer.utf8), last: true))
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

    private final class FakePasteboard: ClipboardPasteboard, @unchecked Sendable {
        private let lock = NSLock()
        // Apart from every other test's: a sync skips the count of the last host offer any wrote.
        private var count = Int.random(in: 1_000_000_001...2_000_000_000)
        private var content: [String: String] = [:]

        var holds: [String: String] { lock.withLock { content } }
        func put(_ items: [String: String]) -> Int {
            lock.withLock {
                content = items
                count += 1
                return count
            }
        }

        let takesPromises = false
        var changeCount: Int { lock.withLock { count } }
        var typeIdentifiers: [String] { Array(holds.keys) }
        func read(wire: String) -> Data? { nil }
        func installResolved(_ items: [(uti: String, data: Data)]) -> Int {
            put(Dictionary(uniqueKeysWithValues: items.map {
                ($0.uti, String(decoding: $0.data, as: UTF8.self))
            }))
        }
        func clear() -> Int { put([:]) }
        func startObserving(onActivate: @escaping () -> Void) {}
        func stopObserving() {}
    }

    private func sync(
        _ answers: [String: String], _ body: (FakeHost, FakePasteboard, ClipboardSync) -> Void
    ) {
        let (host, board) = (FakeHost(answers), FakePasteboard())
        let sync = ClipboardSync(wire: host, pasteboard: board)
        sync.start()
        body(host, board, sync)
        sync.stop()
    }

    private func wait(_ done: () -> Bool) {
        let deadline = Date(timeIntervalSinceNow: 2)
        while !done(), Date() < deadline { Thread.sleep(forTimeInterval: 0.005) }
    }

    /// The bytes come over the thread that hears of the offer, so that thread must not wait for
    /// them: this would take the ten seconds of a fetch that nobody answers.
    func testAHostCopyIsOnThePasteboardAtOnce() {
        sync([Self.text: "words", Self.html: "<b>words</b>"]) { host, board, _ in
            host.copies(1, [Self.text, Self.html])
            wait { !board.holds.isEmpty }
            XCTAssertEqual(
                board.holds, ["public.utf8-plain-text": "words", "public.html": "<b>words</b>"])
            Thread.sleep(forTimeInterval: 0.7)
            XCTAssertEqual(host.offered, 0, "the host's own copy is not offered back to it")
        }
    }

    /// Leaving the app to paste ends the session. The copy stays, without the picture that was
    /// still on its way.
    func testACopyOutlivesTheSessionWithWhatHasCome() {
        sync([Self.text: "words"]) { host, board, sync in
            host.copies(1, [Self.text, Self.png])
            wait { host.fetched.count == 2 }
            XCTAssertEqual(board.holds, [:])
            sync.stop()
            XCTAssertEqual(board.holds, ["public.utf8-plain-text": "words"])
        }
    }

    /// A picture that takes its time does not hold up the text copied after it.
    func testANewerHostCopyEndsTheOlderPull() {
        sync([:]) { host, board, _ in
            host.copies(1, [Self.png])
            wait { host.fetched == [Self.png] }
            host.copies(2, [Self.text], [Self.text: "newer"])
            wait { !board.holds.isEmpty }
            XCTAssertEqual(board.holds, ["public.utf8-plain-text": "newer"])
            XCTAssertEqual(host.cancelled, [1])
        }
    }

    /// The person copied something on the device while the bytes were on their way.
    func testANewerLocalCopyStays() {
        sync([:]) { host, board, sync in
            host.copies(1, [Self.png])
            wait { host.fetched == [Self.png] }
            _ = board.put(["public.utf8-plain-text": "mine"])
            wait { host.offered == 1 }
            XCTAssertEqual(host.offered, 1)
            sync.stop()
            XCTAssertEqual(board.holds, ["public.utf8-plain-text": "mine"])
        }
    }
}
