// Replays `clients/shared/codec-vectors.json` against the Swift codec names, bits and
// `VideoCodec`. Core's `quic::caps::tests::codec_vectors` reads the same file, so a codec core
// adds and Swift lacks fails here.

import Foundation
import XCTest

@testable import PunktfunkKit

final class CodecVectorTests: XCTestCase {
    private typealias Obj = [String: Any]

    /// Read from the source tree, never copied into the bundle: a copy drifts.
    private static func rows() throws -> [Obj] {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent() // PunktfunkKitTests
            .deletingLastPathComponent() // Tests
            .deletingLastPathComponent() // apple
            .deletingLastPathComponent() // clients
            .appendingPathComponent("shared/codec-vectors.json")
        let raw = try JSONSerialization.jsonObject(with: Data(contentsOf: url))
        let file = try XCTUnwrap(raw as? Obj)
        return try XCTUnwrap(file["codecs"] as? [Obj], "codecs section")
    }

    private static let constants: [String: UInt8] = [
        "h264": PunktfunkConnection.codecH264, "hevc": PunktfunkConnection.codecHEVC,
        "av1": PunktfunkConnection.codecAV1, "pyrowave": PunktfunkConnection.codecPyroWave,
    ]
    private static let cases: [String: VideoCodec] = [
        "h264": .h264, "hevc": .hevc, "av1": .av1, "pyrowave": .pyrowave,
    ]

    func testEveryRowHasItsSettingBitAndCase() throws {
        let rows = try Self.rows()
        XCTAssertEqual(rows.count, Self.constants.count)
        for row in rows {
            let name = try XCTUnwrap(row["name"] as? String)
            let bit = try XCTUnwrap((row["bit"] as? NSNumber)?.uint8Value)
            XCTAssertEqual(PunktfunkConnection.codecByte(name), bit, name)
            XCTAssertEqual(Self.constants[name], bit, name)
            XCTAssertEqual(VideoCodec(wire: bit), Self.cases[name], name)
        }
    }

    func testAByteNoRowHasIsHEVC() throws {
        let bits = Set(try Self.rows().compactMap { ($0["bit"] as? NSNumber)?.uint8Value })
        for byte in UInt8.min...UInt8.max where !bits.contains(byte) {
            XCTAssertEqual(VideoCodec(wire: byte), .hevc, "\(byte)")
        }
    }
}
