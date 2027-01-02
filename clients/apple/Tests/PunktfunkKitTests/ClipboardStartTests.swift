#if os(macOS)
import AppKit
import XCTest
@testable import PunktfunkKit

/// Which copy pastes where once a stream has started, and once it has ended.
final class ClipboardStartTests: XCTestCase {
    private static let text = "text/plain;charset=utf-8"

    /// A host that held `copy` before the stream. It offers that right behind its answer, as
    /// `pf_clipboard` does.
    private final class Host: ClipboardWire, @unchecked Sendable {
        private let lock = NSLock()
        private var events: [PunktfunkConnection.ClipEvent] = []
        private var offers: [UInt32] = []
        private var served: [String] = []
        private var copy: String
        private var seq: UInt32 = 0
        init(_ copy: String) { self.copy = copy }

        var offered: [UInt32] { lock.withLock { offers } }
        var pasted: [String] { lock.withLock { served } }
        func copies(_ text: String) {
            lock.withLock {
                copy = text
                seq += 1
                events.append(
                    .remoteOffer(seq: seq, kinds: [.init(mime: ClipboardStartTests.text)]))
            }
        }
        /// An app on the host pastes the device's offer `seq`.
        func paste(_ seq: UInt32) {
            lock.withLock {
                events.append(.fetchRequest(
                    reqId: 1 << 31, seq: seq, fileIndex: .max, mime: ClipboardStartTests.text))
            }
        }

        let fileRefusal: PunktfunkConnection.FileRefusal? = nil
        func clipControl(enabled: Bool, files: Bool) {
            guard enabled else { return }
            lock.withLock { events.append(.state(enabled: true, policy: 0, reason: 0)) }
            copies(copy)
        }
        func clipFiles(seq: UInt32, paths: [String]) -> Bool { false }
        func clipOffer(seq: UInt32, kinds: [PunktfunkConnection.ClipKind]) {
            lock.withLock { if !kinds.isEmpty { offers.append(seq) } }
        }
        func clipFetch(seq: UInt32, mime: String, fileIndex: UInt32) -> UInt32? {
            lock.withLock {
                events.append(.data(xferId: seq, chunk: Data(copy.utf8), last: true))
                return seq
            }
        }
        func clipServe(reqId: UInt32, data: Data, last: Bool) {
            lock.withLock { served.append(String(decoding: data, as: UTF8.self)) }
        }
        func clipCancel(id: UInt32) { lock.withLock { served.append("nothing") } }
        func nextClipboard(timeoutMs: UInt32) throws -> PunktfunkConnection.ClipEvent? {
            Thread.sleep(forTimeInterval: 0.005)
            return lock.withLock { events.isEmpty ? nil : events.removeFirst() }
        }
    }

    /// Runs `body` during a stream on a pasteboard of its own that holds `copy`, ends the stream
    /// with `end`, and returns what then pastes on the Mac.
    private func afterAStream(
        from copy: String?, with host: Host, end: (ClipboardSync) -> Void = { $0.stop() },
        _ body: () -> Void = {}
    ) -> String? {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        board.clearContents()
        if let copy { board.setString(copy, forType: .string) }
        let sync = ClipboardSync(wire: host, pasteboard: AppKitPasteboard(board))
        sync.start()
        Thread.sleep(forTimeInterval: 0.3)
        body()
        end(sync)
        return board.string(forType: .string)
    }

    /// The person copies on the host, then leaves the stream to paste on the Mac.
    func testAHostCopyPastesAfterTheStream() {
        XCTAssertEqual(afterAStream(from: nil, with: Host("the PC's")), "the PC's")
    }

    /// The same as the app quits, which ends no stream by itself.
    func testAHostCopyPastesAfterTheAppQuits() {
        let after = afterAStream(from: nil, with: Host("the PC's"), end: { _ in
            ClipboardSync.stopAll()
        })
        XCTAssertEqual(after, "the PC's")
    }

    /// The person copies on the Mac, then starts a stream to paste on the host.
    func testACopyFromBeforeTheStreamPastesOnTheHost() {
        let host = Host("the PC's")
        let after = afterAStream(from: "the Mac's", with: host) {
            host.paste(1)
            Thread.sleep(forTimeInterval: 0.2)
        }
        XCTAssertEqual(host.offered, [1])
        XCTAssertEqual(host.pasted, ["the Mac's"])
        XCTAssertEqual(after, "the Mac's", "the Mac keeps its own copy")
    }

    /// A copy made on the host during the stream is the newest, whatever the Mac held.
    func testACopyDuringTheStreamReplacesTheMacs() {
        let host = Host("the PC's")
        let after = afterAStream(from: "the Mac's", with: host) {
            Thread.sleep(forTimeInterval: 0.9)
            host.copies("newer")
            Thread.sleep(forTimeInterval: 0.2)
        }
        XCTAssertEqual(after, "newer")
    }
}
#endif
