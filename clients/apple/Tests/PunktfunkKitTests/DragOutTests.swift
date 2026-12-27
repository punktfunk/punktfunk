// DragOut: what this device tells the host as a drag leaves the picture, comes back and ends.

import XCTest

@testable import PunktfunkKit

final class DragOutTests: XCTestCase {
    private typealias Effect = DragOut.Effect

    /// A drag that left the picture, was answered with the files 9 and began here.
    private func dragging() -> DragOut {
        var out = DragOut()
        out.left { 4 }
        XCTAssertEqual(out.answered(ask: 4, seq: 9), [.begin(seq: 9)])
        XCTAssertTrue(out.begins(9))
        return out
    }

    func testFilesTakenHereEndTheHostsDragAsACopy() {
        var out = dragging()
        XCTAssertTrue(out.dragging)
        XCTAssertEqual(out.ended(taken: true), [.end(ask: 4, .taken), .release])
        XCTAssertFalse(out.dragging)
    }

    func testADragNothingTookEndsTheHostsWithNothingCopied() {
        var out = dragging()
        XCTAssertEqual(out.ended(taken: false), [.end(ask: 4, .dropped), .release])
    }

    func testBackOnThePictureTheHostsDragGoesOnAndEndsAtTheRelease() {
        var out = dragging()
        XCTAssertEqual(out.returned(), [.end(ask: 4, .back)])
        XCTAssertEqual(out.returned(), [])
        // No drag begins on the picture: the host's own is under the pointer.
        XCTAssertFalse(out.begins(9))
        XCTAssertEqual(out.ended(taken: true), [.release])
    }

    func testLeavingAgainAsksAgainAndTheNewAskIsTheOneEnded() {
        var out = dragging()
        _ = out.returned()
        out.left { 5 }
        // The answer to the second ask begins nothing new.
        XCTAssertEqual(out.answered(ask: 5, seq: 9), [])
        XCTAssertEqual(out.ended(taken: true), [.end(ask: 5, .taken), .release])
    }

    func testAHostWithNoFilesIsNotAskedAgainUntilThePointerIsBack() {
        var out = DragOut()
        var asks = 0
        let ask: () -> UInt32? = {
            asks += 1
            return 4
        }
        out.left(ask: ask)
        out.left(ask: ask)
        XCTAssertEqual(out.answered(ask: 4, seq: 0), [])
        out.left(ask: ask)
        XCTAssertEqual(asks, 1)
        XCTAssertEqual(out.returned(), [])
        out.left(ask: ask)
        XCTAssertEqual(asks, 2)
    }

    func testAHostThatShowsNoDragIsAskedOncePerLeave() {
        var out = DragOut()
        var asks = 0
        let ask: () -> UInt32? = {
            asks += 1
            return nil
        }
        out.left(ask: ask)
        out.left(ask: ask)
        XCTAssertEqual(asks, 1)
        XCTAssertEqual(out.answered(ask: 4, seq: 9), [])
    }

    func testThePointerBackBeforeTheAnswerGivesTheDragBack() {
        var out = DragOut()
        out.left { 4 }
        XCTAssertEqual(out.returned(), [.end(ask: 4, .back)])
        // The late answer begins nothing.
        XCTAssertEqual(out.answered(ask: 4, seq: 9), [])
    }

    func testAReleaseBeforeTheAnswerIsLeftToTheHost() {
        var out = DragOut()
        out.left { 4 }
        out.released()
        XCTAssertEqual(out.answered(ask: 4, seq: 9), [])
        XCTAssertEqual(out.ended(taken: true), [])
    }

    func testADragThatCouldNotBeginGivesTheHostsBack() {
        var out = dragging()
        XCTAssertEqual(out.failed(), [.end(ask: 4, .back)])
        XCTAssertFalse(out.dragging)
        // The pointer is still off the picture: nothing more is asked there.
        out.left { XCTFail("asked again"); return 5 }
    }

    func testTheHostsNamesArePlainOrLeftOut() {
        let records = "f12\ta b.txt\0d0\tPhotos\0f3\t../up\0f3\tin/side\0x1\todd\0f\tno size\0f7\t..\0"
        XCTAssertEqual(
            PunktfunkConnection.draggedItems(records: Data(records.utf8)),
            [
                .init(name: "a b.txt", folder: false, size: 12),
                .init(name: "Photos", folder: true, size: 0),
            ])
        XCTAssertEqual(PunktfunkConnection.draggedItems(records: Data()), [])
    }

    func testACopyFromTheHostSaysHowFarItIsAndHowItStopped() {
        XCTAssertEqual(
            FileSendWords.copying(got: 1, total: 4, host: "Desk"),
            L10n.filesCopying(host: "Desk", percent: "25"))
        XCTAssertNil(FileSendWords.copyEnded(.done(items: 1, first: "", folder: ""), host: "Desk"))
        XCTAssertEqual(
            FileSendWords.copyEnded(.cancelled, host: "Desk"),
            String(localized: L10n.filesCopyStopped))
        XCTAssertEqual(
            FileSendWords.copyEnded(.lost, host: "Desk"), L10n.filesCopyLost(host: "Desk"))
    }
}
