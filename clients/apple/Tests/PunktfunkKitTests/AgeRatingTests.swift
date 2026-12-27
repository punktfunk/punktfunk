// Age ratings (`AgeRating`): `clients/shared/age-rating-vectors.json`, the rule Rust and Kotlin
// replay too, and the lenient list a title carries.

import XCTest
@testable import PunktfunkKit

final class AgeRatingTests: XCTestCase {
    private func ratings(_ names: Any?) throws -> [AgeRating] {
        let data = try JSONSerialization.data(withJSONObject: try XCTUnwrap(names))
        return try JSONDecoder().decode(AgeRatings.self, from: data).known
    }

    func testTheTableAndTheRuleFollowTheSharedVectors() throws {
        let doc = try SharedVector.load("age-rating-vectors.json")
        let table = try XCTUnwrap(doc["ratings"] as? [[String: Any]])
        XCTAssertEqual(AgeRating.all.map(\.name), table.map { $0["name"] as? String })
        XCTAssertEqual(AgeRating.all.map(\.age), table.map { $0["age"] as? Int })

        let admits = try XCTUnwrap(doc["admits"] as? [[String: Any]])
        XCTAssertFalse(admits.isEmpty)
        for c in admits {
            let limit = try XCTUnwrap(AgeRating.parse(c["limit"] as? String ?? ""), "\(c)")
            XCTAssertEqual(limit.admits(try ratings(c["ratings"])), c["admits"] as? Bool, "\(c)")
        }
        let limits = try XCTUnwrap(doc["limits"] as? [[String: Any]])
        XCTAssertFalse(limits.isEmpty)
        for c in limits {
            XCTAssertEqual(
                AgeRating.limits(try ratings(c["present"])).map(\.name), c["limits"] as? [String],
                "\(c)")
        }
    }

    /// An unknown name is left out, a value that is no list of names reads as no rating, and
    /// neither costs the title. The disk cache writes what was read.
    func testATitleKeepsTheRatingsThisBuildKnows() throws {
        func title(_ ratings: String) throws -> GameEntry {
            let json = #"{"id": "a", "store": "steam", "title": "A", "art": {}\#(ratings)}"#
            let read = try JSONDecoder().decode(GameEntry.self, from: Data(json.utf8))
            let cached = try JSONDecoder().decode(
                GameEntry.self, from: JSONEncoder().encode(read))
            XCTAssertEqual(cached, read)
            return read
        }
        let mixed = try title(#", "age_ratings": ["ESRB T", "CERO B", "pegi 12", "PEGI 12"]"#)
        XCTAssertEqual(mixed.ageRatings?.text, "PEGI 12, ESRB T")
        for bad in [#", "age_ratings": 12"#, #", "age_ratings": [12]"#, #", "age_ratings": []"#] {
            XCTAssertEqual(try title(bad).ageRatings?.known, [], bad)
        }
        XCTAssertNil(try title(#", "age_ratings": null"#).ageRatings)
        XCTAssertNil(try title("").ageRatings)
    }
}
