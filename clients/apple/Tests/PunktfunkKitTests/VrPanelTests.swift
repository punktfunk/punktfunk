// Frames and the waiting room as codes of the headset's panel, held to CoreGraphics' own
// conversion. Everything is drawn off screen.

#if os(macOS)
import CoreGraphics
import CoreVideo
import Metal
import simd
import XCTest
@testable import PunktfunkKit

final class VrPanelTests: XCTestCase {
    /// How a frame reaches `convert`: 4:2:0 in two planes from VideoToolbox or three from the
    /// PyroWave decoder, 10 bits in the top of 16.
    private struct Kind {
        let planes: Int, tenBit: Bool
        var pq = false
        static let pq = [Kind(planes: 2, tenBit: true, pq: true), Kind(planes: 3, tenBit: true, pq: true)]
        static let all = [Kind(planes: 2, tenBit: false), Kind(planes: 2, tenBit: true),
                          Kind(planes: 3, tenBit: false), Kind(planes: 3, tenBit: true)]
        var name: String { "\(planes) planes, \(pq ? "PQ" : "\(tenBit ? 10 : 8) bits")" }
        var depth: Int { tenBit ? 10 : 8 }
        var rows: CscUniform {
            CscRows.rows(.init(matrix: pq ? 9 : 1, fullRange: false), depth: depth, msbPacked: tenBit)
        }
        /// A code as the shader samples it.
        func sample(_ code: Int) -> Double { tenBit ? Double(code << 6) / 65535 : Double(code) / 255 }
    }

    /// The headset's display as macOS 27.3 describes it: its primaries in D50 XYZ and the sRGB curve.
    static let headsetPrimaries = [
        SIMD3(0.60719, 0.28862, -0.00055), SIMD3(0.22549, 0.66612, 0.04385), SIMD3(0.1315, 0.04526, 0.7816),
    ]
    static let srgbCurve = [2.4, 1 / 1.055, 0.055 / 1.055, 1 / 12.92, 0.04045]

    /// A display profile with one parametric curve for all three colours.
    static func profile(_ primaries: [SIMD3<Double>], curve: [Double]) throws -> CGColorSpace {
        func be32(_ v: UInt32) -> [UInt8] { (0..<4).map { UInt8(truncatingIfNeeded: v >> (24 - 8 * $0)) } }
        func fixed(_ v: Double) -> [UInt8] { be32(UInt32(bitPattern: Int32((v * 65536).rounded()))) }
        func xyz(_ v: SIMD3<Double>) -> [UInt8] { Array("XYZ ".utf8) + be32(0) + fixed(v.x) + fixed(v.y) + fixed(v.z) }
        let para = Array("para".utf8) + be32(0) + be32(curve.count == 1 ? 0 : 3 << 16) + curve.flatMap(fixed)
        let tags = [("wtpt", xyz(SIMD3(0.9642, 1, 0.8249)))]
            + zip(["rXYZ", "gXYZ", "bXYZ"], primaries.map(xyz)) + ["rTRC", "gTRC", "bTRC"].map { ($0, para) }
        var table = be32(UInt32(tags.count)), data: [UInt8] = []
        for (name, tag) in tags {
            table += Array(name.utf8) + be32(UInt32(132 + 12 * tags.count + data.count)) + be32(UInt32(tag.count))
            data += tag
        }
        var header = be32(UInt32(128 + table.count + data.count)) + be32(0) + be32(0x0430_0000)
        header += Array("mntrRGB XYZ ".utf8) + [UInt8](repeating: 0, count: 12) + Array("acsp".utf8)
        header += [UInt8](repeating: 0, count: 28) + fixed(0.9642) + fixed(1) + fixed(0.8249)
        header += [UInt8](repeating: 0, count: 128 - header.count)
        return try XCTUnwrap(CGColorSpace(iccData: Data(header + table + data) as CFData))
    }

    private func renderer() throws -> VrRenderer {
        try XCTUnwrap(VrRenderer(optics: VrPresenterTests.optics, meshes: VrPresenterTests.plainMeshes), "no Metal device")
    }

    /// A pixel of `VrPresenterTests.draw` as whole codes, 0...1023.
    private static func codes(_ px: SIMD3<Float>) -> SIMD3<Double> {
        (SIMD3<Double>(px) * 1023).rounded(.toNearestOrAwayFromZero)
    }

    /// The nearest studio-range Y′CbCr code of a colour, BT.709, or BT.2020 where it is PQ.
    private func codes(_ c: SIMD3<Double>, _ kind: Kind) -> SIMD3<Int> {
        let (red, blue) = kind.pq ? (0.2627, 0.0593) : (0.2126, 0.0722)
        let step = Double(1 << (kind.depth - 8)), y = red * c.x + (1 - red - blue) * c.y + blue * c.z
        func code(_ v: Double) -> Int { Int((v * step).rounded()) }
        return SIMD3(code(16 + 219 * y), code(128 + 112 * (c.z - y) / (1 - blue)), code(128 + 112 * (c.x - y) / (1 - red)))
    }

    /// What a Y′CbCr code decodes to, before the shader rounds anything.
    private func decoded(_ code: SIMD3<Int>, _ kind: Kind) -> SIMD3<Double> {
        let v = SIMD4(kind.sample(code.x), kind.sample(code.y), kind.sample(code.z), 1), r = kind.rows
        let rgb = SIMD3(simd_dot(SIMD4<Double>(r.r0), v), simd_dot(SIMD4<Double>(r.r1), v), simd_dot(SIMD4<Double>(r.r2), v))
        return simd_clamp(rgb, .zero, .one)
    }

    /// The codes 0...1023 `convert` gives a frame of 8 × 8 patches, one for each Y′CbCr code.
    private func converted(_ codes: [SIMD3<Int>], _ kind: Kind, white: Float = 1,
                           by r: VrRenderer) throws -> [SIMD3<Double>] {
        let across = 72, w = across * 8, h = (codes.count + across - 1) / across * 8
        // One plane's samples, at 1 or 2 bytes each, its patches `patch` pixels wide.
        func plane(_ patch: Int, _ channels: [Int]) -> [UInt8] {
            var out: [UInt8] = []
            for y in 0..<(h * patch / 8) {
                for x in 0..<(w * patch / 8) {
                    let i = y / patch * across + x / patch
                    for c in channels {
                        let v = i < codes.count ? codes[i][c] : 0
                        out += kind.tenBit ? [UInt8(v << 6 & 0xFF), UInt8(v >> 2)] : [UInt8(v)]
                    }
                }
            }
            return out
        }
        let bytes = kind.tenBit ? 2 : 1
        let image: ReadyImage
        if kind.planes == 2 {
            var pb: CVPixelBuffer?
            CVPixelBufferCreate(
                nil, w, h, kind.tenBit ? kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange : kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                [kCVPixelBufferMetalCompatibilityKey: true, kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &pb)
            let buffer = try XCTUnwrap(pb)
            CVPixelBufferLockBaseAddress(buffer, [])
            for (p, samples) in [plane(8, [0]), plane(4, [1, 2])].enumerated() {
                let base = try XCTUnwrap(CVPixelBufferGetBaseAddressOfPlane(buffer, p))
                let row = w * bytes // the chroma plane has half the pixels, two samples each
                for y in 0..<CVPixelBufferGetHeightOfPlane(buffer, p) {
                    samples.withUnsafeBytes {
                        (base + y * CVPixelBufferGetBytesPerRowOfPlane(buffer, p)).copyMemory(from: $0.baseAddress! + y * row, byteCount: row)
                    }
                }
            }
            CVPixelBufferUnlockBaseAddress(buffer, [])
            if kind.pq {
                CVBufferSetAttachment(buffer, kCVImageBufferYCbCrMatrixKey, kCVImageBufferYCbCrMatrix_ITU_R_2020, .shouldPropagate)
            }
            image = .video(buffer, isHDR: kind.pq)
        } else {
            let t = try [(8, 0), (4, 1), (4, 2)].map { patch, channel in
                let d = MTLTextureDescriptor.texture2DDescriptor(
                    pixelFormat: kind.tenBit ? .r16Unorm : .r8Unorm, width: w * patch / 8, height: h * patch / 8, mipmapped: false)
                let t = try XCTUnwrap(r.device.makeTexture(descriptor: d))
                t.replace(region: MTLRegionMake2D(0, 0, t.width, t.height), mipmapLevel: 0,
                          withBytes: plane(patch, [channel]), bytesPerRow: t.width * bytes)
                return t
            }
            image = .planar(WaveletPlanes(y: t[0], cb: t[1], cr: t[2], csc: kind.rows, pq: kind.pq))
        }
        let texture = try XCTUnwrap(r.convert(image, white: white))
        XCTAssertEqual(texture.pixelFormat, .bgr10a2Unorm)
        guard texture.pixelFormat == VrRenderer.pixelFormat else { return [] }
        let px = try VrPresenterTests.draw(r, view: .origin, room: .zero, size: (w, h)) { cb, target in
            let blit = cb.makeBlitCommandEncoder()!
            blit.copy(from: texture, to: target)
            blit.endEncoding()
        }
        return codes.indices.map { Self.codes(px[($0 / across * 8 + 3) * w + $0 % across * 8 + 3]) }
    }

    /// A grid of 17 steps a colour and every 8-bit grey, on the headset's panel, a P3 one, and where
    /// macOS converts: each code is CoreGraphics' own, as close as 10 bits can say it.
    func testFramesHoldTheCodesCoreGraphicsGives() throws {
        let steps = (0...16).map { Double($0) / 16 }
        let colours = steps.flatMap { r in steps.flatMap { g in steps.map { SIMD3(r, g, $0) } } }
            + (0...255).map { SIMD3(repeating: Double($0) / 255) }
        let r = try renderer(), srgb = VrPanel.srgb.space
        let displays = [try Self.profile(Self.headsetPrimaries, curve: Self.srgbCurve), CGColorSpace(name: CGColorSpace.displayP3)!]
        for panel in try displays.map({ try XCTUnwrap(VrPanel(display: $0)) }) + [.srgb] {
            r.panel = panel
            for kind in Kind.all {
                let sent = colours.map { codes($0, kind) }
                let got = try converted(sent, kind, by: r)
                var worst = 0.0, at = SIMD3<Int>()
                for (code, got) in zip(sent, got) {
                    let want = try XCTUnwrap(VrPanel.convert(decoded(code, kind), from: srgb, to: panel.space)) * 1023
                    let off = simd_reduce_max(abs(got - want))
                    if off > worst { (worst, at) = (off, code) }
                }
                XCTAssertEqual(got.count, colours.count, kind.name)
                XCTAssertLessThan(worst, 0.6, "\(kind.name): Y′CbCr \(at), a half of it rounding")
            }
        }
    }

    /// No step of the video falls together with the next one, and none is twice its neighbour's
    /// size and more: 219 steps of luma in 8 bits and 876 in 10 spread over 1,023 codes.
    func testEveryGreyStepOfTheVideoKeepsItsOwnCode() throws {
        let r = try renderer()
        r.panel = try XCTUnwrap(VrPanel(display: Self.profile(Self.headsetPrimaries, curve: Self.srgbCurve)))
        for kind in Kind.all {
            let scale = kind.tenBit ? 4 : 1
            let ramp = (16 * scale...235 * scale).map { SIMD3($0, 128 * scale, 128 * scale) }
            let got = try converted(ramp, kind, by: r)
            XCTAssertEqual(got.first, .zero, kind.name)
            XCTAssertEqual(got.last, SIMD3(repeating: 1023), kind.name)
            for grey in got { XCTAssertEqual(grey, SIMD3(repeating: grey.x), "\(kind.name): a grey stays grey") }
            let steps = Set(zip(got.dropFirst(), got).map { $0.x - $1.x })
            XCTAssertEqual(steps, kind.tenBit ? [1, 2] : [4, 5], kind.name)
        }
    }

    /// The room is the same picture on any panel: its colours go out as they stand.
    func testTheWaitingRoomKeepsItsCodesOnAnyPanel() throws {
        let r = try renderer(), size = (512, 256), room = SIMD3<Float>(0, -VrRenderer.eyeHeightM, 0)
        let before = try VrPresenterTests.draw(r, view: .origin, room: room, size: size)
        r.panel = try XCTUnwrap(VrPanel(display: Self.profile(Self.headsetPrimaries, curve: Self.srgbCurve)))
        XCTAssertEqual(try VrPresenterTests.draw(r, view: .origin, room: room, size: size), before)
        XCTAssertEqual(try overhead(r, weight: 0), SIMD3(51, 56, 72), "0.05, 0.055 and 0.07 of 1,023")
    }

    /// Frame and room are each scaled to SDR white's code once, and so is every step of the fade
    /// between them.
    func testWhiteIsTheSameForTheFrameAndTheRoom() throws {
        let r = try renderer()
        for (weight, want) in [(Float(0), SIMD3(25.6, 28.1, 35.8)), (1, SIMD3(repeating: 511.5)), (0.5, SIMD3(268.5, 269.8, 273.7))] {
            let got = try overhead(r, weight: weight, white: 0.5)
            XCTAssertLessThan(simd_reduce_max(abs(got - want)), 1.1, "weight \(weight): \(got)")
        }
    }

    /// The room straight above the head, under a white frame of this weight.
    private func overhead(_ r: VrRenderer, weight: Float, white: Float = 1) throws -> SIMD3<Double> {
        let frame = try XCTUnwrap(r.convert(.planar(VrPresenterTests.frame(r.device, eye: 64) { _, _, _ in .one }), white: white))
        let view = VrView(position: .zero, orientation: simd_quatf(angle: .pi / 2, axis: SIMD3(1, 0, 0)))
        let px = try VrPresenterTests.draw(r, view: view, room: .zero, size: (512, 256)) { cb, target in
            r.encode(cb, into: target, view: view, room: .zero, white: white,
                     frame: VrFrameDraw(texture: frame, toFrame: matrix_identity_float3x3, weight: weight))
        }
        let t = VrPresenterTests.optics.projection(.left)
        let (x, y) = (Int(-t.x / (t.y - t.x) * 256), Int(-t.z / (t.w - t.z) * 256))
        return Self.codes(px[y * 512 + x])
    }

    // MARK: HDR

    /// SMPTE ST 2084, nits to code and back.
    private static func pq(_ nits: Double) -> Double {
        let p = pow(nits / 10000, 0.1593017578125)
        return pow((0.8359375 + 18.8515625 * p) / (1 + 18.6875 * p), 78.84375)
    }

    private static func nits(_ code: Double) -> Double {
        let p = pow(code, 1 / 78.84375)
        return 10000 * pow(max(p - 0.8359375, 0) / (18.8515625 - 18.6875 * p), 1 / 0.1593017578125)
    }

    private static func each(_ v: SIMD3<Double>, _ f: (Double) -> Double) -> SIMD3<Double> { SIMD3(f(v.x), f(v.y), f(v.z)) }
    private static let linear2020 = CGColorSpace(name: CGColorSpace.extendedLinearITUR_2020)!

    /// The PQ picture's code of an sRGB colour, `light` times as bright, where SDR white is 80 nits.
    private func pqCode(_ srgb: SIMD3<Double>, light: Double = 1, _ kind: Kind) throws -> SIMD3<Int> {
        let linear = try XCTUnwrap(VrPanel.convert(srgb, from: VrPanel.srgb.space, to: Self.linear2020))
        return codes(Self.each(linear) { Self.pq(max($0, 0) * light * 80) }, kind)
    }

    private func headsetPanel() throws -> VrPanel {
        try XCTUnwrap(VrPanel(display: Self.profile(Self.headsetPrimaries, curve: Self.srgbCurve)))
    }

    /// Where SDR white gets full code, and where the panel reaches 1.4, 2, 2.4 and 4 times above it.
    private static let whites: [Float] = [1, 0.85, 0.73, 0.67, 0.533]

    /// Up to SDR white the roll-off moves nothing: each code is CoreGraphics' own times white's code,
    /// whatever room there is above, on each panel.
    func testNothingUpToSdrWhiteMovesInHdr() throws {
        let steps = (0...8).map { Double($0) / 8 }
        let colours = steps.flatMap { r in steps.flatMap { g in steps.map { SIMD3(r, g, $0) } } }
        let r = try renderer()
        let panels = [try headsetPanel(), try XCTUnwrap(VrPanel(display: CGColorSpace(name: CGColorSpace.displayP3)!)), .srgb]
        for panel in panels {
            r.panel = panel
            let light = try XCTUnwrap(CGColorSpaceCreateExtendedLinearized(panel.space))
            for kind in Kind.pq {
                let sent = try colours.map { try pqCode($0, kind) }
                for white in Self.whites {
                    var worst = 0.0, compared = 0
                    for (code, got) in zip(sent, try converted(sent, kind, white: white, by: r)) {
                        let linear = Self.each(decoded(code, kind)) { Self.nits($0) / 80 }
                        let want = try XCTUnwrap(VrPanel.convert(linear, from: Self.linear2020, to: panel.space))
                        // The video's rounding puts some whites a step over white, where the roll-off is.
                        let brightest = try XCTUnwrap(VrPanel.convert(linear, from: Self.linear2020, to: light))
                        guard simd_reduce_max(brightest) <= 1 else { continue }
                        compared += 1
                        worst = max(worst, simd_reduce_max(abs(got - want * Double(white) * 1023)))
                    }
                    XCTAssertLessThan(worst, 0.8, "\(kind.name), white \(white), a half of it rounding")
                    XCTAssertGreaterThan(compared, 400, "of 729 colours")
                }
            }
        }
    }

    /// An SDR picture that comes through the HDR stream, as SteamVR's own do beside a float game, gets
    /// the codes it has in the SDR stream, at HDR's white.
    func testAnSdrPictureKeepsItsCodesThroughTheHdrStream() throws {
        let greys = (0...255).map { SIMD3(repeating: Double($0) / 255) }
        let r = try renderer()
        r.panel = try headsetPanel()
        for kind in Kind.pq {
            for white in Self.whites {
                let got = try converted(greys.map { try pqCode($0, kind) }, kind, white: white, by: r)
                let worst = zip(greys, got).map { abs($0.x * Double(white) * 1023 - $1.x) }.max()!
                XCTAssertLessThan(worst, 3, "\(kind.name), white \(white)")
            }
        }
    }

    /// The ramp `hdr-app` draws: 16 greys from a quarter of SDR white up, each 45 % brighter than the one
    /// before. The light from one to the next above white is the design's table.
    func testTheStepsAboveWhiteStayApartAsFarAsThePanelReaches() throws {
        let r = try renderer(), ramp = (0..<16).map { 0.25 * exp2(Double($0) * 8 / 15) }
        r.panel = try headsetPanel()
        let table: [(Double, [Double])] = [
            (4, [38, 31, 24, 18, 13, 9, 6, 3, 2, 0, 0]),
            (2.4, [35, 24, 15, 9, 4, 1, 0, 0, 0, 0, 0]),
            (2, [32, 20, 10, 4, 1, 0, 0, 0, 0, 0, 0]),
        ]
        for (headroom, steps) in table {
            let white = pow(headroom, -1 / 2.2)
            for kind in Kind.pq {
                let sent = ramp.map { codes(SIMD3(repeating: Self.pq($0 * 80)), kind) }
                let got = try converted(sent, kind, white: Float(white), by: r).map(\.x)
                for (i, light) in ramp.enumerated() where light <= 1 {
                    let want = try white * XCTUnwrap(VrPanel.convert(
                        SIMD3(repeating: light), from: Self.linear2020, to: VrPanel.srgb.space)).x
                    XCTAssertEqual(got[i], want * 1023, accuracy: 2, "headroom \(headroom), column \(i)")
                }
                for (i, want) in steps.enumerated() {
                    let step = (pow(got[i + 5] / got[i + 4], 2.2) - 1) * 100
                    // One step of 10-bit PQ is 1 % of light here, and one panel code 0.3 %.
                    XCTAssertEqual(step, want, accuracy: 1.5, "\(kind.name), headroom \(headroom), step \(i + 1)")
                }
                XCTAssertEqual(got.last, 1023, "the brightest column gets the top code")
            }
        }
    }

    /// A highlight keeps its hue: the roll-off scales the three colours alike, by the brightest one.
    func testAHighlightKeepsItsHue() throws {
        let r = try renderer(), kind = Kind.pq[0], white: Float = 0.533
        r.panel = .srgb
        let colour = SIMD3(1, 0.8, 0.7) // sRGB, 8 times as bright as SDR white allows
        let light = try XCTUnwrap(converted([pqCode(colour, light: 8, kind)], kind, white: white, by: r).first) / 1023 / Double(white)
        let linear = Self.each(light) { pow($0, 2.2) }
        let want = Self.each(colour) { pow(($0 + 0.055) / 1.055, 2.4) }
        XCTAssertGreaterThan(simd_reduce_min(linear), 1)
        XCTAssertLessThan(simd_reduce_max(abs(linear / linear.x - want)), 0.02, "\(linear)")
    }

    /// Where the headset takes no level, HDR is cut at SDR white.
    func testWithoutItsLevelHdrIsCutAtWhite() throws {
        let r = try renderer(), kind = Kind.pq[1]
        r.panel = try headsetPanel()
        let got = try converted([80, 100, 1000, 10000].map { codes(SIMD3(repeating: Self.pq($0)), kind) }, kind, by: r)
        XCTAssertEqual(got.map(\.x), [1023, 1023, 1023, 1023])
    }

    /// The matrix is the display's own: the headset's stored profile gives the design's numbers, and
    /// another display gives others.
    func testTheMatrixComesFromTheDisplay() throws {
        let headset = try XCTUnwrap(VrPanel(display: Self.profile(Self.headsetPrimaries, curve: Self.srgbCurve)))
        let want = simd_float3x3(rows: [
            SIMD3(0.7042, 0.2634, 0.0324), SIMD3(0.0278, 0.9573, 0.0149), SIMD3(0.0167, 0.0707, 0.9126),
        ])
        XCTAssertTrue(simd_almost_equal_elements(headset.fromSrgb, want, 0.0005), "\(headset.fromSrgb)")
        let p3 = try XCTUnwrap(VrPanel(display: CGColorSpace(name: CGColorSpace.displayP3)!))
        XCTAssertFalse(simd_almost_equal_elements(p3.fromSrgb, want, 0.05), "\(p3.fromSrgb)")
    }

    /// Frames and the layer change colours together. A display without a profile, or with one the
    /// shader can't follow, gets sRGB frames that macOS converts.
    func testALayerSaysWhatItsFramesHold() throws {
        let presenter = try XCTUnwrap(
            VrPresenter(tracker: XCTUnwrap(Psvr2Tracker()), optics: VrPresenterTests.optics), "no Metal device")
        func spaces() -> [CGColorSpace?] { [presenter.layer.colorspace, presenter.renderer.panel.space] }
        let srgb = CGColorSpace(name: CGColorSpace.sRGB)!
        XCTAssertEqual(spaces(), [srgb, srgb])
        XCTAssertFalse(presenter.drawsPanelCodes)
        XCTAssertEqual(presenter.layer.pixelFormat, .bgr10a2Unorm)
        let headset = try Self.profile(Self.headsetPrimaries, curve: Self.srgbCurve)
        let unfit = [
            ("gamma 2.2", try Self.profile(Self.headsetPrimaries, curve: [2.2])),
            ("no profile", CGColorSpaceCreateDeviceRGB()),
            ("grey", CGColorSpace(name: CGColorSpace.genericGrayGamma2_2)!),
            ("ink", CGColorSpace(name: CGColorSpace.genericCMYK)!),
        ]
        for (name, space) in unfit {
            presenter.useColours(of: headset)
            XCTAssertEqual(spaces(), [headset, headset])
            XCTAssertTrue(presenter.drawsPanelCodes)
            presenter.useColours(of: space)
            XCTAssertFalse(presenter.drawsPanelCodes, name)
            XCTAssertEqual(spaces(), [srgb, srgb], name)
            XCTAssertEqual(presenter.renderer.panel.fromSrgb, matrix_identity_float3x3, name)
        }
    }
}
#endif
