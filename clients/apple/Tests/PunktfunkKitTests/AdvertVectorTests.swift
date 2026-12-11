// `clients/shared/advert-vectors.json` against what the Apple client makes of an mDNS advert:
// which saved host it is (`DiscoveredHost.matches`), before and after the host's pin moved to
// ML-DSA-87, and the OS chain it carries — the same rows the Rust `discovery::same_host` / `os`
// and the Android client run, so a dual-boot box and a junk `os` TXT read the same on every
// client.

import PunktfunkKit
import PunktfunkShared
import XCTest

@MainActor
final class AdvertVectorTests: XCTestCase {
    private func vectors() throws -> [String: Any] {
        try SharedVector.load("advert-vectors.json")
    }

    func testEverySharedMatchAgrees() throws {
        let cases = try XCTUnwrap(try vectors()["match"] as? [[String: Any]])
        XCTAssertGreaterThanOrEqual(cases.count, 10, "the vector file is the contract; keep it rich")
        for c in cases { try assertAgrees(c) }
    }

    /// Once a host's pin has moved: the saved record holds its ML-DSA-87 pin as well as its name,
    /// and the advert carries both. The names agreeing or the ML-DSA-87 pins agreeing makes one
    /// machine.
    func testEverySharedRolloverAgrees() throws {
        let cases = try XCTUnwrap(try vectors()["rollover"] as? [[String: Any]])
        XCTAssertGreaterThanOrEqual(cases.count, 9, "the vector file is the contract; keep it rich")
        for c in cases { try assertAgrees(c) }
    }

    /// `wake_mac`: the wake MACs a saved host keeps after an advert.
    func testEveryWakeMacRowAgrees() throws {
        let rows = try XCTUnwrap(try vectors()["wake_mac"] as? [[String: Any]])
        XCTAssertFalse(rows.isEmpty)
        for row in rows {
            var host = StoredHost(name: "Desk", address: "10.0.0.2")
            host.macAddresses = try XCTUnwrap(row["saved"] as? [String])
            _ = host.learnMacs(try XCTUnwrap(row["advert"] as? [String]))
            XCTAssertEqual(host.wakeMacs, try XCTUnwrap(row["expect"] as? [String]), row["name"] as? String ?? "?")
        }
    }

    /// One case: whether its advert is its saved host, by `DiscoveredHost.matches`. A side with
    /// no `pq` key, or an empty one, has no ML-DSA-87 pin.
    private func assertAgrees(_ c: [String: Any]) throws {
        let name = try XCTUnwrap(c["name"] as? String)
        let saved = try XCTUnwrap(c["saved"] as? [String: Any])
        let advert = try XCTUnwrap(c["advert"] as? [String: Any])
        func hex(_ side: [String: Any], _ key: String) -> String? {
            (side[key] as? String).flatMap { $0.isEmpty ? nil : $0 }
        }
        let host = HostDiscovery.debugAdvert(
            id: name, name: name, host: try XCTUnwrap(advert["addr"] as? String),
            port: UInt16(try XCTUnwrap(advert["port"] as? Int)),
            fingerprintHex: hex(advert, "fp"), pqFingerprintHex: hex(advert, "pq"))
        let got = host.matches(
            pin: hex(saved, "fp"), pq: hex(saved, "pq"),
            address: try XCTUnwrap(saved["addr"] as? String),
            port: UInt16(try XCTUnwrap(saved["port"] as? Int)))
        XCTAssertEqual(got, c["same"] as? Bool, name)
    }

    func testEverySharedOsChainAgrees() throws {
        let file = try vectors()
        let chains = try XCTUnwrap(file["os_chain"] as? [[String: Any]])
        XCTAssertGreaterThanOrEqual(chains.count, 10, "the vector file is the contract; keep it rich")
        for c in chains {
            let raw = try XCTUnwrap(c["raw"] as? String)
            XCTAssertEqual(sanitizeOsChain(raw), c["expect"] as? String, raw)
        }
        for c in try XCTUnwrap(file["os_icon_tokens"] as? [[String: Any]]) {
            let chain = try XCTUnwrap(c["chain"] as? String)
            XCTAssertEqual(osIconTokens(chain), c["expect"] as? [String], chain)
        }
    }
}
