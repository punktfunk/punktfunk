// The names in the host's copy, as the Mac's files extension reads them.

#if os(macOS)
import XCTest

@testable import PunktfunkShared

final class CopyListingTests: XCTestCase {
    private var asked: [String] = []
    private var answers: [CopyListing.Answer] = []
    private lazy var listing = CopyListing { [unowned self] path, answer in
        asked.append(path)
        answers.append(answer)
    }
    private let file = CopiedItem(name: "a.pdf", folder: false, size: 3)
    private let folder = CopiedItem(name: "Trip", folder: true, size: 0)

    func testAFolderIsAskedForOnce() {
        var got: [[CopiedItem]?] = []
        listing.items("Trip") { got.append($0) }
        listing.items("Trip") { got.append($0) }
        XCTAssertEqual(asked, ["Trip"])
        answers[0]([file])
        listing.items("Trip") { got.append($0) }
        XCTAssertEqual(asked, ["Trip"])
        XCTAssertEqual(got, [[file], [file], [file]])
    }

    func testAHostThatDoesNotAnswerIsAskedAgain() {
        var got: [CopiedItem??] = []
        listing.item("Trip/a.pdf") { got.append($0) }
        answers[0](nil)
        listing.item("Trip/a.pdf") { got.append($0) }
        answers[1]([file])
        listing.item("Trip/b.pdf") { got.append($0) }
        XCTAssertEqual(asked, ["Trip", "Trip"])
        XCTAssertEqual(got, [.none, .some(.some(file)), .some(.none)])
    }

    /// The names become files on this Mac.
    func testANameThatIsAPathIsLeftOut() {
        var got: [CopiedItem]?
        listing.items("") { got = $0 }
        answers[0](["..", ".", "", "a/b", "a\0b"].map { CopiedItem(name: $0, folder: true, size: 0) } + [folder])
        XCTAssertEqual(got, [folder])
    }

    func testAPathGoesIntoAnIdentifierAndBack() {
        for path in ["a.pdf", "Trip/NSFileProviderRootContainerItemIdentifier", "/odd"] {
            XCTAssertEqual(CopyLink.path(CopyLink.identifier(path)), path)
        }
        XCTAssertNil(CopyLink.path("NSFileProviderRootContainerItemIdentifier"))
        XCTAssertEqual(CopyListing.split("Trip/sub/a.pdf").folder, "Trip/sub")
        XCTAssertEqual(CopyListing.join("", "a.pdf"), "a.pdf")
        XCTAssertEqual(CopyListing.join("Trip", "a.pdf"), "Trip/a.pdf")
    }
}
#endif
