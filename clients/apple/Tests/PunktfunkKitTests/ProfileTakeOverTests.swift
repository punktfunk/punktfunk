// Taking a profile over: the rule on the five profiles every app is tested on, and what the
// device that lost its stream reads.

import Foundation
import PunktfunkKit
import XCTest

@testable import PunktfunkShared

final class ProfileTakeOverTests: XCTestCase {
    private static let listed = """
        [
         {"id":"kid","display_name":"Kid","seat":{"state":"occupied","port":9778,"occupant":"iPad",
           "in_use":{"by":"device","last_used_s":720,"may_take":true}}},
         {"id":"kid","display_name":"Kid","seat":{"state":"occupied","port":9778,
           "in_use":{"by":"device","last_used_s":null,"may_take":true}}},
         {"id":"kid","display_name":"Kid","seat":{"state":"occupied","port":9778,"occupant":"iPad",
           "in_use":{"by":"device","last_used_s":30,"may_take":false}}},
         {"id":"ben","display_name":"Ben","unlock":"key","seat":{"state":"ready","port":9779,
           "in_use":{"by":"desk","last_used_s":null,"may_take":true}}},
         {"id":"ben","display_name":"Ben","unlock":"key","seat":{"state":"ready","port":9779,
           "in_use":{"by":"desk","last_used_s":null,"may_take":false}}}
        ]
        """

    private func decode(_ json: String) throws -> [ListedProfile] {
        try JSONDecoder().decode([ListedProfile].self, from: Data(json.utf8))
    }

    func testTheFiveProfiles() throws {
        let rows = try decode(Self.listed)
        let kid = " is playing as Kid. The game keeps running and moves to this device."
        let desk = "Ben's desktop is open at the host. Its monitors turn off while you play."
        let expected: [(question: String?, note: String?, lastUsed: String?)] = [
            ("iPad" + kid, "In use by iPad", "Last used 12 min ago"),
            ("Another device" + kid, "In use", nil),
            (nil, "In use by iPad", "Last used just now"),
            (desk, "Open at the host", nil),
            (nil, "Open at the host", nil),
        ]
        XCTAssertEqual(rows.count, expected.count)
        for (i, (row, want)) in zip(rows, expected).enumerated() {
            let got = HostProfiles.takeOver(row)
            XCTAssertEqual(got.question, want.question, "profile \(i)")
            XCTAssertEqual(got.lastUsed, want.lastUsed, "profile \(i)")
            XCTAssertEqual(row.note, want.note, "profile \(i)")
        }
        // The console bridge gets the list as this app re-encodes it.
        let again = try JSONDecoder().decode(
            [ListedProfile].self, from: JSONEncoder().encode(rows))
        XCTAssertEqual(again, rows)
    }

    func testAHostWithoutItOrAnUnknownWordAsksNothing() throws {
        let rows = try decode("""
            [{"id":"a","seat":{"state":"occupied"}},
             {"id":"b","seat":{"state":"occupied","in_use":null}},
             {"id":"c","seat":{"state":"occupied","in_use":{}}},
             {"id":"d","seat":{"state":"occupied","in_use":{"by":"robot","may_take":true}}},
             {"id":"e"}]
            """)
        for row in rows { XCTAssertNil(HostProfiles.takeOver(row).question, row.id) }
    }

    func testTheLastUsedLineStepsFromSecondsToDays() throws {
        let lines = [
            (59, "Last used just now"), (60, "Last used 1 min ago"),
            (3599, "Last used 59 min ago"), (3600, "Last used 1 h ago"),
            (86399, "Last used 23 h ago"), (86400, "Last used 1 d ago"),
        ]
        for (seconds, want) in lines {
            let row = try decode(
                #"[{"id":"a","seat":{"in_use":{"by":"device","last_used_s":\#(seconds)}}}]"#)[0]
            XCTAssertEqual(HostProfiles.takeOver(row).lastUsed, want, "\(seconds) s")
        }
    }

    /// The losing device shows the host's sentence and dials nothing again, however the link
    /// was filed.
    func testTheDeviceThatLostItsStreamSaysWhoTookOver() {
        let said = HostText.message(lines: """
            close_taken_over_by
            Living room TV took over this profile.
            device\tLiving room TV
            """)
        XCTAssertEqual(said, "Living room TV took over this profile.")
        for reason: PunktfunkConnection.SessionEndReason in [.hostError, .hostEnded, .lost] {
            let route = SessionEndRoute.decide(
                phase: .streaming, reason: reason, rejection: .takenOver, said: said,
                wakeDelay: nil, dialed: StoredHost(name: "Den", address: "10.0.0.2"),
                live: Data([7]), shelf: true)
            XCTAssertEqual(route, .message(.rejected(.takenOver, said: said)), "\(reason)")
        }
    }
}
