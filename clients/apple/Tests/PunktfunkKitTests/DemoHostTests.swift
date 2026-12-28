// The demo host end to end: `DemoHost` draws and encodes, the core serves it on 127.0.0.1, and a
// real pinned connection receives an H.264 IDR whose in-band SPS/PPS describe the asked size.

import CoreMedia
import PunktfunkCore
import XCTest
@testable import PunktfunkKit

final class DemoHostTests: XCTestCase {
    func testAPinnedConnectionReceivesAnIDR() throws {
        let host = try XCTUnwrap(DemoHost(titles: ["custom:aurora": "Aurora Drift"]))
        defer { host.stop() }
        let connection = try PunktfunkConnection(
            host: "127.0.0.1", port: host.port, width: 1280, height: 720, refreshHz: 60,
            pinSHA256: host.fingerprint, videoCodecs: PunktfunkConnection.codecH264,
            launchID: "custom:aurora")
        defer { connection.close() }

        var first: AccessUnit?
        for _ in 0..<50 where first == nil {
            first = try connection.nextAU(timeoutMs: 100)
        }
        let au = try XCTUnwrap(first, "the demo host streams within five seconds")
        let format = try XCTUnwrap(
            AnnexB.formatDescription(fromIDR: au.data, codec: .h264),
            "the first access unit is an IDR carrying SPS/PPS")
        let dims = CMVideoFormatDescriptionGetDimensions(format)
        XCTAssertEqual(Int(dims.width), 1280)
        XCTAssertEqual(Int(dims.height), 720)
    }

    /// Connects a device with both identities to `host`, on a name and an ML-DSA-87 pin.
    private func dialer(
        of host: DemoHost
    ) throws -> (Data?, PQPin?) throws -> (learned: PQPin?, pins: HostPins) {
        let (p256, own) = (try generateIdentity(), try generateIdentityMLDSA87())
        return { name, pin in
            let connection = try PunktfunkConnection(
                host: "127.0.0.1", port: host.port, width: 1280, height: 720, refreshHz: 60,
                pinSHA256: name, identity: p256, pq: PQTrust(identity: own, hostPin: pin),
                videoCodecs: PunktfunkConnection.codecH264)
            defer { connection.close() }
            return (connection.pqPin, connection.hostPins)
        }
    }

    /// A device shows its ML-DSA-87 certificate alone. It gets in on the host's ML-DSA-87 pin, and
    /// is told to pair again when it holds only the P-256 one.
    func testADialIsHeldToTheHostsMLDSA87Pin() throws {
        let host = try XCTUnwrap(DemoHost(titles: [:]))
        defer { host.stop() }
        let dial = try dialer(of: host)

        // Named by nothing, the host is whoever answers.
        let first = try dial(nil, nil)
        var pin = try XCTUnwrap(first.learned)
        XCTAssertEqual(first.pins.name, pin.sha256)
        XCTAssertNotEqual(first.pins.name, host.fingerprint)

        // A record or an advert has both. The name stays the P-256 one.
        pin.confirmed = false
        let second = try dial(host.fingerprint, pin)
        XCTAssertEqual(second.pins.name, host.fingerprint)
        XCTAssertEqual(second.learned, PQPin(sha256: pin.sha256, confirmed: true))

        XCTAssertThrowsError(try dial(host.fingerprint, nil)) {
            XCTAssertEqual(($0 as? PunktfunkClientError)?.pairsAgain, true, "\($0)")
        }
        let another = PQPin(sha256: Data(repeating: 7, count: 32), confirmed: true)
        XCTAssertThrowsError(try dial(host.fingerprint, another)) {
            guard case PunktfunkClientError.connectFailed = $0 else { return XCTFail("\($0)") }
        }
    }

    /// An advert can carry another host's `fp` beside its sender's own `pq`. The trust card shows
    /// the sender's certificate, which that other host's does not match. Accepted, both are saved.
    func testAForgedAdvertShowsItsOwnCertificate() throws {
        let sender = try XCTUnwrap(DemoHost(titles: [:]))
        defer { sender.stop() }
        let dial = try dialer(of: sender)
        let own = try XCTUnwrap(dial(nil, nil).learned).sha256
        let genuine = Data(repeating: 9, count: 32)
        var hosts = [StoredHost(name: "Desk", address: "127.0.0.1", port: sender.port)]
        let stated = HostPins(fp: genuine.hexLower, pq: own.hexLower)
        let pins = try XCTUnwrap(hosts.pins(for: hosts[0], stated: stated))

        let asked = try dial(pins.name, pins.pq).pins
        XCTAssertEqual(asked.certificate, own)
        XCTAssertNotNil(hosts.pin(hosts[0].id, fingerprint: asked.name, pqPin: asked.pq))
        XCTAssertEqual(hosts[0].pinnedSHA256, genuine)
        XCTAssertEqual(hosts[0].pqPin, PQPin(sha256: own, confirmed: true))

        // A pin confirmed before is not learned again. It is still the certificate to show.
        let again = try dial(genuine, hosts[0].pqPin)
        XCTAssertNil(again.learned)
        XCTAssertEqual(again.pins.certificate, own)
    }

    /// The picture names a scroll by its axis, from either scroll kind.
    func testTheSceneNamesTheScrollAxis() {
        let scene = DemoScene()
        func scroll(_ kind: UInt32, axis: UInt32, _ delta: Int32) -> String {
            scene.apply(
                PunktfunkInputEvent(kind: UInt8(kind), _pad: (0, 0, 0), code: axis, x: delta, y: 0, flags: 0),
                now: 0)
            return scene.lastInput
        }
        let legacy = PUNKTFUNK_INPUT_KIND_MOUSE_SCROLL.rawValue
        let normalized = PUNKTFUNK_INPUT_KIND_SCROLL.rawValue
        XCTAssertEqual(scroll(legacy, axis: 0, 120), "Scroll up")
        XCTAssertEqual(scroll(legacy, axis: 1, 120), "Scroll right")
        XCTAssertEqual(scroll(normalized, axis: 1, -256), "Scroll left")
        XCTAssertEqual(scroll(normalized, axis: 0, -256), "Scroll down")
        XCTAssertEqual(scroll(legacy, axis: 1, 0), "Scroll down", "a zero delta names nothing")
    }
}
