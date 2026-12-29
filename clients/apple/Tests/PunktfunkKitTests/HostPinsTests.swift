// Which fingerprints a dial holds its host to (`[StoredHost].pins(for:stated:)`): a row per rule.

import PunktfunkShared
import XCTest

@testable import PunktfunkKit

final class HostPinsTests: XCTestCase {
    private let fp = Data(repeating: 1, count: 32)
    private let other = Data(repeating: 2, count: 32)
    private let held = PQPin(sha256: Data(repeating: 3, count: 32), confirmed: true)
    private let claimed = PQPin(sha256: Data(repeating: 4, count: 32), confirmed: false)

    private func host(_ pin: Data?, _ pq: PQPin? = nil) -> StoredHost {
        StoredHost(name: "Desk", address: "192.168.1.70", pinnedSHA256: pin, pqPin: pq)
    }

    /// A saved host is dialed on its own pins, whatever an advert says of it.
    func testASavedPinSpeaksAlone() {
        let paired = host(fp, held)
        let stated = HostPins(name: fp, pq: claimed)
        XCTAssertEqual([paired].pins(for: paired, stated: stated), HostPins(name: fp, pq: held))
    }

    /// An advert proves nothing, so a host saved without an ML-DSA-87 pin is dialed without one
    /// and has to pair again.
    func testAnAdvertNeverFillsAMissingPin() {
        let old = host(fp)
        let stated = HostPins(name: fp, pq: claimed)
        XCTAssertEqual([old].pins(for: old, stated: stated), HostPins(name: fp, pq: nil))
    }

    /// The copy a screen holds may predate the pairing, or its record may have folded away.
    func testThePinIsTheSavedRecordsOfNow() {
        let copy = host(fp)
        var now = copy
        now.pqPin = held
        XCTAssertEqual([now].pins(for: copy), HostPins(name: fp, pq: held))
        XCTAssertEqual([host(fp, held)].pins(for: copy), HostPins(name: fp, pq: held))
        XCTAssertEqual([].pins(for: now), HostPins(name: fp, pq: held))
        now.pqPin = PQPin(sha256: Data([1]), confirmed: true)
        XCTAssertEqual([now].pins(for: copy), HostPins(name: fp, pq: nil), "no fingerprint")
    }

    /// A host with no saved pin is dialed on what its advert states, both fingerprints.
    func testAnUnpinnedHostTakesTheAdvertsPins() {
        let new = host(nil)
        let stated = HostPins(name: fp, pq: claimed)
        XCTAssertEqual([new, host(other, held)].pins(for: new, stated: stated), stated)
        XCTAssertNil([new].pins(for: new))
    }

    /// An advert with a paired host's name and a certificate of its own is held to the paired
    /// host's: accepted, it would fold into that record and replace its pin.
    func testAnAdvertWithAPairedHostsNameIsHeldToItsPin() {
        let (new, paired) = (host(nil), host(fp, held))
        let stated = HostPins(name: fp, pq: claimed)
        XCTAssertEqual(
            [new, paired].pins(for: new, stated: stated), HostPins(name: fp, pq: held))
        XCTAssertEqual(
            [new, host(fp)].pins(for: new, stated: stated), HostPins(name: fp, pq: nil))
    }

    /// Only a whole `fp` names a host. A `pq` that isn't one is left out.
    func testAnAdvertStatesWholeFingerprintsOnly() {
        let (hex, pq) = (fp.hexLower, claimed.sha256.hexLower)
        XCTAssertEqual(HostPins(fp: hex.uppercased(), pq: pq), HostPins(name: fp, pq: claimed))
        XCTAssertEqual(HostPins(fp: hex, pq: nil), HostPins(name: fp, pq: nil))
        XCTAssertEqual(HostPins(fp: hex, pq: "zz"), HostPins(name: fp, pq: nil))
        for bad in [nil, "", "zz", String(hex.dropLast(2))] {
            XCTAssertNil(HostPins(fp: bad, pq: pq))
        }
    }

    /// A pairing's new pin replaces the saved one; a connect that ran on the saved one keeps it.
    func testAPinnedRecordKeepsItsMLDSA87PinUnlessANewOneCame() {
        var hosts = [host(fp, held), host(nil)]
        XCTAssertEqual(hosts.pin(hosts[1].id, fingerprint: fp, pqPin: nil), hosts[0].id)
        XCTAssertEqual(hosts.map(\.pqPin), [held])
        XCTAssertNotNil(hosts.pin(hosts[0].id, fingerprint: fp, pqPin: nil))
        XCTAssertEqual(hosts[0].pqPin, held)
        XCTAssertNotNil(hosts.pin(hosts[0].id, fingerprint: fp, pqPin: claimed))
        XCTAssertEqual(hosts[0].pqPin, claimed)
        XCTAssertNotNil(hosts.pin(hosts[0].id, fingerprint: other, pqPin: nil))
        XCTAssertNil(hosts[0].pqPin, "another host's pin")
    }
}
