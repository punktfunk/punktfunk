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
        answers[0](["..", ".", "", "a/b", "a\0b", "../\u{301}b"].map { CopiedItem(name: $0, folder: true, size: 0) } + [folder])
        XCTAssertEqual(got, [folder])
    }

    func testAPathGoesIntoAnIdentifierAndBack() throws {
        for path in ["a.pdf", "Trip/sub/a.pdf", "\u{FE0F} a.mp3"] {
            let sealed = try CopyLink.identifier(path, in: "7-copy")
            XCTAssertEqual(CopyLink.path(sealed, in: "7-copy"), path)
            XCTAssertEqual(try CopyLink.identifier(path, in: "7-copy"), sealed)
            // The logs of macOS hold it, for whoever reads them.
            XCTAssertNil(CopyLink.path(sealed, in: "7-other"))
        }
        // A combining mark joins the slash before it into one `Character`.
        XCTAssertTrue(CopyListing.split("Trip/\u{301}a.pdf") == ("Trip", "\u{301}a.pdf"))
        XCTAssertNil(CopyLink.path("NSFileProviderRootContainerItemIdentifier", in: "7-copy"))
        XCTAssertEqual(CopyListing.split("Trip/sub/a.pdf").folder, "Trip/sub")
        XCTAssertEqual(CopyListing.join("", "a.pdf"), "a.pdf")
        XCTAssertEqual(CopyListing.join("Trip", "a.pdf"), "Trip/a.pdf")
    }
}
#endif
