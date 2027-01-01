// Copied files: what a copy on this device tells the host, and that the host's own copy of files
// places only what this device can paste.

#if !os(tvOS)
import PunktfunkCore
import XCTest

#if os(macOS)
import AppKit
#endif

@testable import PunktfunkKit

final class ClipboardFilesTests: XCTestCase {
    /// A host that logs what the sync tells it, in order.
    private final class FakeHost: ClipboardWire, @unchecked Sendable {
        private let lock = NSLock()
        private var log: [String] = []
        private var events: [PunktfunkConnection.ClipEvent] = []
        private var polls = 0
        var refusal: PunktfunkConnection.FileRefusal?
        var takesPaths = true

        var said: [String] { lock.withLock { log } }
        var polled: Int { lock.withLock { polls } }
        func send(_ event: PunktfunkConnection.ClipEvent) { lock.withLock { events.append(event) } }
        private func note(_ line: String) { lock.withLock { log.append(line) } }

        var fileRefusal: PunktfunkConnection.FileRefusal? { refusal }
        func clipControl(enabled: Bool, files: Bool) { note("control \(enabled) files \(files)") }
        func clipFiles(seq: UInt32, paths: [String]) -> Bool {
            note("files \(seq) \(paths.joined(separator: " "))")
            return takesPaths
        }
        func clipOffer(seq: UInt32, kinds: [PunktfunkConnection.ClipKind]) {
            note("offer \(seq) \(kinds.map(\.mime).joined(separator: " "))")
        }
        func clipFetch(seq: UInt32, mime: String, fileIndex: UInt32) -> UInt32? { nil }
        func clipServe(reqId: UInt32, data: Data, last: Bool) {}
        func clipCancel(id: UInt32) {}
        func nextClipboard(timeoutMs: UInt32) throws -> PunktfunkConnection.ClipEvent? {
            Thread.sleep(forTimeInterval: 0.005)
            return lock.withLock {
                polls += 1
                return events.isEmpty ? nil : events.removeFirst()
            }
        }
    }

    private final class FakePasteboard: ClipboardPasteboard, @unchecked Sendable {
        // Apart from every other test's: a sync skips the count of the last host offer any wrote.
        var changeCount = Int.random(in: 1_000...1_000_000_000)
        var typeIdentifiers: [String]
        var offersFiles = true
        var files: [URL]
        var fileReads = 0
        /// Runs once, while the files are read.
        var duringRead: (() -> Void)?
        var placed: [[String]] = []
        var clears = 0

        init(types: [String], files: [String] = []) {
            typeIdentifiers = types
            self.files = files.map { URL(fileURLWithPath: $0) }
        }
        var fileURLs: [URL] {
            fileReads += 1
            let read = files
            duringRead?()
            duringRead = nil
            return read
        }
        func read(wire: String) -> Data? { nil }
        func installLazy(utis: [String], fetch: @escaping ClipboardFetch) -> Int {
            placed.append(utis)
            changeCount += 1
            return changeCount
        }
        func installFiles(
            _ urls: [URL], utis: [String], fetch: @escaping ClipboardFetch
        ) -> Int {
            placed.append(urls.map(\.lastPathComponent) + utis)
            changeCount += 1
            return changeCount
        }
        func installResolved(_ items: [(uti: String, data: Data)]) -> Int { changeCount }
        func clear() -> Int {
            clears += 1
            changeCount += 1
            return changeCount
        }
        let resolvesPendingOfferOnTeardown = false
        func startObserving(onActivate: @escaping () -> Void) {}
        func stopObserving() {}
    }

    /// Keeps what a sync asks it to show. A test answers when it likes.
    private final class FakeShow: CopyShow, @unchecked Sendable {
        private let lock = NSLock()
        private var asked: [UInt32: @Sendable (ShownFiles) -> Void] = [:]
        private var ended = false
        var stopped: Bool { lock.withLock { ended } }
        func show(_ seq: UInt32, _ shown: @escaping @Sendable (ShownFiles) -> Void) {
            lock.withLock { asked[seq] = shown }
        }
        func offerSwitch() async {}
        func stop() { lock.withLock { ended = true } }
        /// Answers for offer `seq` once the sync has asked.
        func answer(_ seq: UInt32, _ files: ShownFiles) {
            let deadline = Date(timeIntervalSinceNow: 5)
            while lock.withLock({ asked[seq] }) == nil, Date() < deadline {
                Thread.sleep(forTimeInterval: 0.005)
            }
            lock.withLock { asked[seq] }?(files)
        }
    }

    private static let offered: ([String]) -> Bool = { $0.contains { $0.hasPrefix("offer") } }
    private let text = "text/plain;charset=utf-8"
    private let copied = ["public.file-url", "public.utf8-plain-text"]

    /// What a sync told `host`, start to stop, once it had looked at `pasteboard` and `enough` holds.
    private func said(
        _ host: FakeHost, _ pasteboard: FakePasteboard, until enough: ([String]) -> Bool = { _ in true }
    ) -> [String] {
        let sync = ClipboardSync(wire: host, pasteboard: pasteboard)
        sync.start()
        let deadline = Date(timeIntervalSinceNow: 5)
        // The first look at the pasteboard comes between the first poll and the second.
        while host.polled < 3 || !enough(host.said), Date() < deadline {
            Thread.sleep(forTimeInterval: 0.005)
        }
        sync.stop()
        return host.said
    }

    func testCopiedFilesAreNamedBeforeTheOfferThatAnnouncesThem() {
        let pasteboard = FakePasteboard(types: copied, files: ["/tmp/a.pdf", "/tmp/Trip"])
        let said = said(FakeHost(), pasteboard, until: Self.offered)
        XCTAssertEqual(
            said,
            [
                "control true files true", "files 1 /tmp/a.pdf /tmp/Trip",
                "offer 1 \(text) application/x-punktfunk-files", "control false files false",
            ])
    }

    func testAConcealedCopyIsNeitherReadNorAnnounced() {
        for marker in [ClipboardFormats.concealed, ClipboardFormats.transient] {
            let pasteboard = FakePasteboard(types: copied + [marker], files: ["/tmp/a.pdf"])
            let said = said(FakeHost(), pasteboard)
            XCTAssertEqual(said, ["control true files true", "control false files false"])
            XCTAssertEqual(pasteboard.fileReads, 0)
        }
    }

    func testAHostThatTakesNoFilesHearsOnlyTheRest() {
        let host = FakeHost()
        host.refusal = .hostOff
        let pasteboard = FakePasteboard(types: copied, files: ["/tmp/a.pdf"])
        XCTAssertEqual(said(host, pasteboard)[1], "offer 1 \(text)")
        XCTAssertEqual(pasteboard.fileReads, 0)
    }

    func testFilesTheCoreDoesNotTakeAreNotAnnounced() {
        let host = FakeHost()
        host.takesPaths = false
        let pasteboard = FakePasteboard(types: copied, files: ["/tmp/a.pdf"])
        let said = said(host, pasteboard, until: Self.offered)
        XCTAssertEqual(Array(said[1...2]), ["files 1 /tmp/a.pdf", "offer 1 \(text)"])
    }

    /// The next look announces what replaced the copy.
    func testACopyThatIsReplacedDuringTheReadIsNotAnnounced() {
        let pasteboard = FakePasteboard(types: copied, files: ["/tmp/a.pdf"])
        pasteboard.duringRead = {
            pasteboard.files = []
            pasteboard.typeIdentifiers = ["public.utf8-plain-text"]
            pasteboard.changeCount += 1
        }
        let said = said(FakeHost(), pasteboard, until: Self.offered)
        XCTAssertEqual(said[1], "offer 1 \(text)")
        XCTAssertFalse(said.contains { $0.hasPrefix("files") })
    }

    /// macOS can hold the read behind an alert for as long as the person takes. The host's next
    /// copy still arrives, and the sync still stops.
    func testAReadThatWaitsHoldsNothingUp() {
        let answered = DispatchSemaphore(value: 0)
        let reading = expectation(description: "the files are read")
        let pasteboard = FakePasteboard(types: copied, files: ["/tmp/a.pdf"])
        pasteboard.duringRead = {
            reading.fulfill()
            answered.wait()
        }
        let host = FakeHost()
        let sync = ClipboardSync(wire: host, pasteboard: pasteboard)
        sync.start()
        wait(for: [reading], timeout: 5)
        host.send(.remoteOffer(seq: 1, kinds: [.init(mime: text)]))
        let deadline = Date(timeIntervalSinceNow: 5)
        while pasteboard.placed.isEmpty, Date() < deadline { Thread.sleep(forTimeInterval: 0.005) }
        XCTAssertEqual(pasteboard.placed, [["public.utf8-plain-text"]])
        let stopped = expectation(description: "the sync stopped")
        DispatchQueue.global().async {
            sync.stop()
            stopped.fulfill()
        }
        wait(for: [stopped], timeout: 5)
        answered.signal()
        Thread.sleep(forTimeInterval: 0.05)
        XCTAssertEqual(host.said, ["control true files true", "control false files false"])
    }

    /// A device that offers no files, as an iPhone, asks the host for none.
    func testOnlyAPasteboardThatOffersFilesAsksForThem() {
        let pasteboard = FakePasteboard(types: copied, files: ["/tmp/a.pdf"])
        pasteboard.offersFiles = false
        XCTAssertEqual(
            said(FakeHost(), pasteboard),
            ["control true files false", "offer 1 \(text)", "control false files false"])
    }

    /// The Mac places the text of the host's copy and leaves its files, and tells the host of
    /// neither again.
    func testAHostOfferOfFilesPlacesTheOtherKinds() {
        let host = FakeHost()
        let kinds = [text, ClipboardFormats.files].map { PunktfunkConnection.ClipKind(mime: $0) }
        host.send(.remoteOffer(seq: 1, kinds: kinds))
        let pasteboard = FakePasteboard(types: [])
        XCTAssertEqual(said(host, pasteboard), ["control true files true", "control false files false"])
        XCTAssertEqual(pasteboard.placed, [["public.utf8-plain-text"]])
    }

    func testAHostOfferOfFilesAlonePlacesNothing() {
        let host = FakeHost()
        host.send(.remoteOffer(seq: 1, kinds: [.init(mime: ClipboardFormats.files)]))
        let pasteboard = FakePasteboard(types: [])
        _ = said(host, pasteboard)
        XCTAssertEqual(pasteboard.placed, [])
    }

    private let shown = ShownFiles.files(["/shown/a.pdf", "/shown/Trip"].map { URL(fileURLWithPath: $0) })

    private func hostCopies(_ seq: UInt32, _ mimes: [String], on host: FakeHost) {
        host.send(.remoteOffer(seq: seq, kinds: mimes.map { .init(mime: $0) }))
    }

    /// Waits until the sync has looked for shown files and placed them.
    private func looked(_ host: FakeHost) {
        let (seen, deadline) = (host.polled, Date(timeIntervalSinceNow: 5))
        while host.polled < seen + 3, Date() < deadline { Thread.sleep(forTimeInterval: 0.005) }
    }

    /// The text is there at once, for a paste before the files are, and stays for a text field.
    /// The host hears of neither.
    func testShownFilesJoinTheTextOfTheirOffer() {
        let (host, pasteboard, show) = (FakeHost(), FakePasteboard(types: []), FakeShow())
        let sync = ClipboardSync(wire: host, pasteboard: pasteboard, copies: show)
        sync.start()
        hostCopies(1, [text, ClipboardFormats.files], on: host)
        show.answer(1, shown)
        looked(host)
        XCTAssertEqual(
            pasteboard.placed,
            [["public.utf8-plain-text"], ["a.pdf", "Trip", "public.utf8-plain-text"]])
        sync.stop()
        // Nothing can read the files after the stream.
        XCTAssertEqual(pasteboard.clears, 1)
        XCTAssertTrue(show.stopped)
        XCTAssertEqual(host.said, ["control true files true", "control false files false"])
    }

    func testFilesShownLateReplaceNoNewerCopy() {
        let (host, pasteboard, show) = (FakeHost(), FakePasteboard(types: []), FakeShow())
        let sync = ClipboardSync(wire: host, pasteboard: pasteboard, copies: show)
        sync.start()
        // The host copies again.
        hostCopies(1, [ClipboardFormats.files], on: host)
        hostCopies(2, [ClipboardFormats.files], on: host)
        show.answer(2, .files([]))
        show.answer(1, shown)
        looked(host)
        XCTAssertEqual(pasteboard.placed, [])
        // The person copies on this device.
        pasteboard.changeCount += 1
        show.answer(2, shown)
        looked(host)
        XCTAssertEqual(pasteboard.placed, [])
        sync.stop()
        show.answer(2, shown)
        XCTAssertEqual(pasteboard.placed, [])
    }

    /// The person is told once the files can't be shown, and pastes them once they can.
    func testFilesMacOSKeepsOffAreSaidAndPlacedLater() {
        let (host, pasteboard, show) = (FakeHost(), FakePasteboard(types: []), FakeShow())
        let sync = ClipboardSync(wire: host, pasteboard: pasteboard, copies: show)
        let said = expectation(description: "the person is told")
        sync.onFilesOff = { said.fulfill() }
        sync.start()
        hostCopies(1, [ClipboardFormats.files], on: host)
        show.answer(1, .off)
        wait(for: [said], timeout: 5)
        XCTAssertEqual(pasteboard.placed, [])
        show.answer(1, shown)
        looked(host)
        XCTAssertEqual(pasteboard.placed, [["a.pdf", "Trip"]])
        sync.stop()
    }

    /// A pull's events name the pull, and a drag's answer is no event of a transfer.
    func testAPullsEventsNameThePull() {
        var event = PunktfunkFileEvent()
        event.send = 7
        event.kind = UInt8(PUNKTFUNK_FILE_PULLING)
        (event.sent, event.total) = (3, 9)
        XCTAssertEqual(
            PunktfunkConnection.decodeFileEvent(event), .pulling(pull: 7, got: 3, total: 9))
        event.kind = UInt8(PUNKTFUNK_FILE_PULLED)
        event.end = UInt8(PUNKTFUNK_FILE_END_CANCELLED)
        XCTAssertEqual(PunktfunkConnection.decodeFileEvent(event), .pulled(pull: 7, end: .cancelled))
        event.kind = UInt8(PUNKTFUNK_FILE_DRAGGED)
        XCTAssertNil(PunktfunkConnection.decodeFileEvent(event))
        event.kind = UInt8(PUNKTFUNK_FILE_PROGRESS)
        XCTAssertEqual(
            PunktfunkConnection.decodeFileEvent(event), .progress(send: 7, sent: 3, total: 9))
    }

    #if os(macOS)
    /// On a pasteboard of its own: the person's clipboard is not touched.
    func testTheMacReadsFileURLsAndNothingElseAsFiles() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let pasteboard = AppKitPasteboard(board)
        let folder = FileManager.default.temporaryDirectory
        let file = folder.appendingPathComponent("a b.txt")

        board.clearContents()
        XCTAssertTrue(board.writeObjects([file as NSURL, folder as NSURL]))
        XCTAssertEqual(pasteboard.fileURLs.map(\.path), [file.path, folder.path])

        board.clearContents()
        let link = try XCTUnwrap(NSURL(string: "https://punktfunk.unom.io"))
        XCTAssertTrue(board.writeObjects([link, "text" as NSString]))
        XCTAssertEqual(pasteboard.fileURLs, [])
    }
    #endif
}
#endif
