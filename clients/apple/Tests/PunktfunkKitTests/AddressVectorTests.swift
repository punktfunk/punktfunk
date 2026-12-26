// `clients/shared/address-vectors.json` against the Apple client's rules for a host's addresses
// (`HostAddresses.swift`): where a paired host is asked, what a move, a given address and an edit
// leave behind, and how a typed address, a card with no pin that answers and a pairing end in one
// card per host — the same rows the Rust `trust::hosts` / `trust::probe` and the Android client
// run.

import PunktfunkShared
import XCTest

final class AddressVectorTests: XCTestCase {
    private func cases(_ section: String, atLeast: Int) throws -> [[String: Any]] {
        let all = try XCTUnwrap(
            try SharedVector.load("address-vectors.json")[section] as? [[String: Any]])
        XCTAssertGreaterThanOrEqual(all.count, atLeast, "the vector file is the contract")
        return all
    }

    private func endpoint(_ raw: Any?) -> HostEndpoint? {
        guard let v = raw as? [String: Any], let address = v["addr"] as? String,
              let port = v["port"] as? Int else { return nil }
        return HostEndpoint(address: address, port: UInt16(port))
    }

    /// A pin as the vectors write one: hex, any case, and "" for none.
    private func pin(_ hex: String?) -> Data? {
        guard let hex = hex?.lowercased(), !hex.isEmpty else { return nil }
        let digits = Array(hex)
        return Data(stride(from: 0, to: digits.count, by: 2).compactMap {
            UInt8(String(digits[$0...$0 + 1]), radix: 16)
        })
    }

    /// A host as the vectors write one. A host with no `fp` key is paired.
    private func host(_ raw: Any?) throws -> StoredHost {
        let v = try XCTUnwrap(raw as? [String: Any])
        let at = try XCTUnwrap(endpoint(v))
        let added = (v["added"] as? [Any] ?? []).compactMap(endpoint)
        let left = v["left"] as? [String] ?? []
        return StoredHost(
            name: "", address: at.address, port: at.port,
            pinnedSHA256: pin(v["fp"] as? String ?? "ab12"),
            previousAddresses: left.isEmpty ? nil : left,
            keepAddress: v["keep"] as? Bool == true ? true : nil,
            addedAddresses: added.isEmpty ? nil : added)
    }

    /// A card as the vectors expect one back, as JSON text so two compare by value.
    private func card(_ h: StoredHost, withPin: Bool) -> [String: Any] {
        var card: [String: Any] = [
            "addr": h.address, "port": Int(h.port),
            "added": (h.addedAddresses ?? []).map { ["addr": $0.address, "port": Int($0.port)] },
            "left": h.previousAddresses ?? [],
        ]
        if withPin { card["fp"] = h.pinnedSHA256.map { $0.map { String(format: "%02x", $0) }.joined() } ?? "" }
        return card
    }

    private func assertSame(_ got: Any, _ want: Any?, _ name: Any?) throws {
        let text = { (v: Any) in
            String(decoding: try JSONSerialization.data(withJSONObject: v, options: .sortedKeys), as: UTF8.self)
        }
        XCTAssertEqual(try text(got), try text(try XCTUnwrap(want)), "\(name ?? "")")
    }

    func testEverySharedPickAgrees() throws {
        for c in try cases("pick", atLeast: 10) {
            let h = try host(c["host"])
            let answers = (c["answers"] as? [Any] ?? []).compactMap(endpoint)
            let order = h.probeOrder(advert: endpoint(c["advert"]))
            let found = order.first.first(where: answers.contains)
                ?? order.rest.first(where: answers.contains)
            XCTAssertEqual(found, endpoint(c["expect"]), "\(c["name"] ?? "")")
        }
    }

    /// A dial's own address comes first, or an answer from a better one would end a healthy dial.
    func testADialIsAskedAtItsOwnAddressFirst() throws {
        let at = { HostEndpoint(address: $0, port: 9777) }
        var h = StoredHost(
            name: "", address: "100.64.0.2", port: 9777, previousAddresses: ["10.0.0.2"])
        XCTAssertEqual(
            h.asksBesideDial(advert: at("10.0.0.9")),
            [at("100.64.0.2"), at("10.0.0.9"), at("10.0.0.2")])
        h.previousAddresses = nil
        XCTAssertEqual(h.asksBesideDial(advert: at("100.64.0.2")), [], "nowhere else to ask")
        h.keepAddress = true
        XCTAssertEqual(h.asksBesideDial(advert: at("10.0.0.9")), [], "it keeps its address")
    }

    func testEverySharedMoveGiveAndEditAgrees() throws {
        for c in try cases("move", atLeast: 5) {
            var h = try host(c["host"])
            let to = try XCTUnwrap(endpoint(c["to"]))
            h.move(to: to.address, port: to.port)
            try assertSame(card(h, withPin: false), c["expect"], c["name"])
        }
        for c in try cases("give", atLeast: 4) {
            var h = try host(c["host"])
            let give = try XCTUnwrap(endpoint(c["give"]))
            h.addAddress(give.address, port: give.port)
            try assertSame(card(h, withPin: false), c["expect"], c["name"])
        }
        for c in try cases("edit", atLeast: 4) {
            var h = try host(c["host"])
            let to = try XCTUnwrap(endpoint(c["to"]))
            h.retype(address: to.address, port: to.port)
            try assertSame(card(h, withPin: false), c["expect"], c["name"])
        }
    }

    func testEverySharedAddressListAgrees() throws {
        for c in try cases("list", atLeast: 3) {
            let rows: [[String: Any]] = try host(c["host"]).addressRows.map {
                [
                    "text": $0.text, "addr": $0.address, "port": Int($0.port),
                    "in_use": $0.inUse, "added": $0.added,
                ]
            }
            try assertSame(rows, c["expect"], c["name"])
        }
        // A typed address: a paired host keeps it and stays, one with no pin moves there.
        var h = try host(try cases("list", atLeast: 3)[0]["host"])
        h.giveAddress("100.64.0.9", port: 9777)
        XCTAssertEqual(h.address, "192.168.1.50")
        XCTAssertTrue(h.isAdded("100.64.0.9", port: 9777))
        h.pinnedSHA256 = nil
        h.giveAddress("192.168.1.60", port: 9778)
        XCTAssertEqual(
            HostEndpoint(address: h.address, port: h.port),
            HostEndpoint(address: "192.168.1.60", port: 9778))
        XCTAssertFalse((h.previousAddresses ?? []).contains("192.168.1.50"))
    }

    private func store(_ raw: Any?) throws -> [StoredHost] {
        try XCTUnwrap(raw as? [Any]).map(host)
    }

    /// A typed address: a saved host's pin joins it to that host, anything else is a new card
    /// whose address the player gave, as the Add host form saves one.
    func testEverySharedTypedAddressAgrees() throws {
        for c in try cases("typed", atLeast: 7) {
            var hosts = try store(c["saved"])
            let typed = try XCTUnwrap(endpoint(c["typed"]))
            let answered = pin(c["answered"] as? String)
            let joined = answered.flatMap {
                hosts.join(pin: $0, address: typed.address, port: typed.port)
            }
            if joined == nil {
                var new = StoredHost(name: "", address: "")
                new.retype(address: typed.address, port: typed.port)
                hosts.append(new)
            }
            XCTAssertEqual(joined != nil, c["joined"] as? Bool, "\(c["name"] ?? "")")
            try assertSame(hosts.map { card($0, withPin: true) }, c["expect"], c["name"])
        }
    }

    func testEverySharedFoldAndPairingAgrees() throws {
        for c in try cases("fold", atLeast: 3) {
            var hosts = try store(c["saved"])
            let at = try XCTUnwrap(endpoint(c["at"]))
            let answered = try XCTUnwrap(pin(c["answered"] as? String))
            hosts.foldAnswered(
                pin: answered, address: at.address, port: at.port,
                moveThere: c["host_up"] as? Bool == false)
            try assertSame(hosts.map { card($0, withPin: true) }, c["expect"], c["name"])
        }
        for c in try cases("pair", atLeast: 4) {
            var hosts = try store(c["saved"])
            let at = try XCTUnwrap(endpoint(c["at"]))
            let fingerprint = try XCTUnwrap(pin(c["pin"] as? String))
            // The pairing runs on the card with no pin at that address, else on a new record
            // there, as a tap on a discovered host saves one.
            let unpinned = hosts.first {
                $0.pinnedSHA256 == nil && $0.address == at.address && $0.port == at.port
            }
            let paired = unpinned ?? StoredHost(name: "", address: at.address, port: at.port)
            if unpinned == nil { hosts.append(paired) }
            _ = hosts.pin(paired.id, fingerprint: fingerprint, pqPin: nil)
            try assertSame(hosts.map { card($0, withPin: true) }, c["expect"], c["name"])
        }
    }

    /// Two records with one pin are one host saved twice: they merge on load, and the folded
    /// record's address stays as one the player gave.
    func testRecordsThatShareAPinMergeIntoTheFirst() throws {
        let pin = Data([0xab, 0x12])
        var hosts = [
            StoredHost(name: "Desk", address: "192.168.1.50", pinnedSHA256: pin),
            StoredHost(name: "", address: "10.0.0.9", pinnedSHA256: Data([0xcd, 0x34])),
            StoredHost(name: "", address: "100.64.0.7", pinnedSHA256: pin),
        ]
        let folded = hosts.mergeSamePin()
        XCTAssertEqual(folded.count, 1)
        XCTAssertEqual(hosts.map(\.address), ["192.168.1.50", "10.0.0.9"])
        XCTAssertEqual(hosts[0].addedAddresses, [HostEndpoint(address: "100.64.0.7", port: 9777)])
        XCTAssertNil(hosts[0].previousAddresses)
        XCTAssertTrue(hosts.mergeSamePin().isEmpty)
    }
}
