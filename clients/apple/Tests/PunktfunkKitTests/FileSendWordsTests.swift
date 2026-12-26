// FileSendWords: the sentence for each way a file send goes.

import XCTest

@testable import PunktfunkKit

final class FileSendWordsTests: XCTestCase {
    private typealias End = PunktfunkConnection.FileSendEnd

    func testAnEndedSendSaysWhatLandedAndWhere() {
        let one = End.done(items: 1, first: "a.pdf", folder: "Downloads")
        XCTAssertEqual(
            FileSendWords.ended(one, host: "Desk"),
            L10n.filesLandedOne(name: "a.pdf", folder: "Downloads", host: "Desk"))
        let three = End.done(items: 3, first: "a.pdf", folder: "Downloads")
        XCTAssertEqual(
            FileSendWords.ended(three, host: "Desk"),
            L10n.filesLandedMany(count: 3, folder: "Downloads", host: "Desk"))
        // An empty folder sends nothing, and the line says so.
        XCTAssertEqual(
            FileSendWords.ended(.done(items: 0, first: "", folder: ""), host: "Desk"),
            String(localized: L10n.filesNone))
    }

    func testARefusalReadsTheSameBeforeASendAndAfterIt() {
        XCTAssertEqual(
            FileSendWords.ended(.refused(.noRoom), host: "Desk"),
            FileSendWords.refused(.noRoom, host: "Desk"))
        // A status this build has no case for reads as the host's failure.
        XCTAssertEqual(PunktfunkConnection.FileRefusal(status: 200), .hostFailed)
    }

    func testProgressIsAWholePercentUpToAHundred() {
        let line = { (percent: String) in L10n.filesSending(host: "Desk", percent: percent) }
        XCTAssertEqual(FileSendWords.progress(sent: 1, total: 3, host: "Desk"), line("33"))
        XCTAssertEqual(FileSendWords.progress(sent: 9, total: 3, host: "Desk"), line("100"))
        XCTAssertEqual(FileSendWords.progress(sent: 0, total: 0, host: "Desk"), line("100"))
    }
}
