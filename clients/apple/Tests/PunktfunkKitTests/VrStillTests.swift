// The still wall without a headset: what the switch asks for, that the squeeze averages light exactly,
// that the wall stands still in the room, and that the presenter shows it in place of the host's picture.
// With `PUNKTFUNK_VR_PNG_DIR` set, also what a wearer would see of each variant, in pictures and numbers.

#if os(macOS)
import Metal
import PunktfunkCore
import QuartzCore
import os
import simd
import XCTest
@testable import PunktfunkKit

final class VrStillTests: XCTestCase {
    private static let left = VrPresenterTests.optics.projection(.left)

    private static func yaw(_ deg: Float) -> simd_quatf { simd_quatf(angle: deg * .pi / 180, axis: SIMD3(0, 1, 0)) }
    private static func pitch(_ deg: Float) -> simd_quatf { simd_quatf(angle: deg * .pi / 180, axis: SIMD3(1, 0, 0)) }

    /// The product's three steps, off screen: the game's picture, the squeeze, the lens.
    private struct Rig {
        let lens: VrRenderer
        let still: VrStill
        let frame, panel: MTLTexture

        init(_ variants: [VrStill.Variant] = VrStill.variants) throws {
            lens = try XCTUnwrap(VrRenderer(optics: VrPresenterTests.optics), "no Metal device")
            still = try XCTUnwrap(VrStill(variants, device: lens.device, optics: VrPresenterTests.optics))
            let d = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: VrRenderer.pixelFormat, width: VrDisplay.panelWidth, height: VrDisplay.panelHeight, mipmapped: false)
            d.usage = [.renderTarget, .shaderRead]
            d.storageMode = .private
            frame = try XCTUnwrap(lens.device.makeTexture(descriptor: d))
            panel = try XCTUnwrap(lens.device.makeTexture(descriptor: d))
        }

        func show(_ cb: MTLCommandBuffer, _ look: VrStill.Look, drawnFor render: simd_quatf, head: simd_quatf, on target: MTLTexture) {
            let draw = VrFrameDraw(
                texture: frame, toFrame: VrReprojection.toFrame(render: render, now: head), weight: 1, shape: look.shape)
            lens.encode(cb, into: target, view: VrView(position: .zero, orientation: head), room: .zero, frame: draw)
        }

        /// What the panel shows in `region`, row by row, for a head at `head` and a frame drawn for `render`.
        func seen(_ look: VrStill.Look, drawnFor render: simd_quatf, head: simd_quatf, _ region: MTLRegion) throws -> [SIMD3<Float>] {
            let cb = try XCTUnwrap(still.queue.makeCommandBuffer())
            still.drawGame(cb, look, head: render)
            still.squeeze(cb, look, into: frame)
            show(cb, look, drawnFor: render, head: head, on: panel)
            return try VrStillTests.read(panel, region, cb)
        }
    }

    /// Commits `cb` and reads `region` of a panel-sized texture once it is done.
    private static func read(_ texture: MTLTexture, _ region: MTLRegion, _ cb: MTLCommandBuffer) throws -> [SIMD3<Float>] {
        let row = region.size.width * 4, count = region.size.width * region.size.height
        let buffer = try XCTUnwrap(texture.device.makeBuffer(length: count * 4, options: .storageModeShared))
        let blit = try XCTUnwrap(cb.makeBlitCommandEncoder())
        blit.copy(from: texture, sourceSlice: 0, sourceLevel: 0, sourceOrigin: region.origin, sourceSize: region.size,
                  to: buffer, destinationOffset: 0, destinationBytesPerRow: row, destinationBytesPerImage: count * 4)
        blit.endEncoding()
        cb.commit()
        cb.waitUntilCompleted()
        XCTAssertNil(cb.error)
        let words = UnsafeBufferPointer(start: buffer.contents().assumingMemoryBound(to: UInt32.self), count: count)
        return words.map { SIMD3(Float(($0 >> 20) & 0x3FF), Float(($0 >> 10) & 0x3FF), Float($0 & 0x3FF)) / 1023 }
    }

    /// The light of an sRGB code.
    private static func light(_ code: Float) -> Float { code <= 0.04045 ? code / 12.92 : pow((code + 0.055) / 1.055, 2.4) }

    // MARK: The switch

    func testTheSwitchNamesTheVariants() throws {
        for (value, letters) in [("1", "ABCD"), ("A", "A"), ("D", "D"), ("BD", "BD"), ("DB", "DB"), ("0", ""), ("", ""), ("E", "")] {
            XCTAssertEqual(VrStill.asked(["PUNKTFUNK_VR_STILL": value]).map(\.letter).joined(), letters, value)
        }
        XCTAssertEqual(VrStill.asked([:]), [])
        let device = try XCTUnwrap(MTLCreateSystemDefaultDevice())
        XCTAssertNil(VrStill.wanted(device: device, optics: VrPresenterTests.optics), "nothing is made unasked")
    }

    /// Straight ahead, one pixel of the game is one of the stream: across to a hundredth of k, which the
    /// grids may take. The numbers come from another implementation of the curve, in Python.
    func testTheShapeFollowsTheSizeTheGameDraws() {
        let cases: [(game: SIMD2<Float>, most: Float, want: SIMD2<Float>)] = [
            (VrStill.stream, 1, .zero), (SIMD2(1500, 1530), 1, .zero), (SIMD2(1500, 2550), 1, SIMD2(0, 0.565)),
            (SIMD2(2448, 2496), 1, SIMD2(0.457, 0.531)), (SIMD2(2500, 2550), 1, SIMD2(0.487, 0.565)),
            (SIMD2(3000, 3060), 1, SIMD2(0.744, 0.842)), (SIMD2(3561, 3390), 1, .one), (SIMD2(4362, 4152), 1, .one),
            (SIMD2(3118, 2976), 0.8, SIMD2(0.8, 0.8)), (SIMD2(3561, 3390), 0.8, SIMD2(0.8, 0.8)), (SIMD2(2448, 2496), 0, .zero)]
        for c in cases {
            let k = VrStill.fitting(game: c.game, stream: VrStill.stream, tangents: Self.left, most: c.most)
            XCTAssertLessThan(abs(k.x - c.want.x), 0.01, "\(c.game) up to \(c.most): \(k)")
            XCTAssertLessThan(abs(k.y - c.want.y), 0.0006, "\(c.game) up to \(c.most): \(k)")
            XCTAssertLessThanOrEqual(k.max(), c.most)
            if c.want == .zero { XCTAssertEqual(k, .zero, "exactly today's picture") }
        }
    }

    /// Straight ahead the game's pixels lie on the stream's, whole ones apart from the edge, for either eye.
    func testTheGridsOfEachShapedVariantLieOnEachOther() throws {
        for (look, variant) in zip(try Rig().still.looks, VrStill.variants) {
            guard variant.most > 0 else { XCTAssertEqual(look.shape, .zero); continue }
            for eye in Psvr2Lens.Eye.allCases {
                let t = VrPresenterTests.optics.projection(eye), flat = VrShape.window(t, VrShape.flat), window = VrShape.window(t, look.shape)
                let apart = window.lowHalf / window.highHalf * VrStill.stream - flat.lowHalf / flat.highHalf * SIMD2<Float>(variant.game)
                XCTAssertLessThan(simd_reduce_max(abs(apart - apart.rounded(.toNearestOrAwayFromZero))), 0.01, "\(variant.letter) \(eye): \(apart)")
            }
        }
    }

    // MARK: Their turns

    /// Each stays for 8 s of the wall's own time, in the order asked for. The client's log says what each
    /// one did when the next one comes, and at the end.
    func testTheVariantsTakeTurns() throws {
        let marker = "still turns \(UUID().uuidString)"
        ClientLogRing.note(marker)
        try {
            let still = try Rig(VrStill.asked(["PUNKTFUNK_VR_STILL": "BD"])).still
            var missed = 3
            still.missed = { missed }
            for (seconds, letter) in [(0.0, "B"), (7.9, "B"), (8.1, "D"), (15.9, "D"), (16.1, "B")] {
                let drawn = expectation(description: "\(seconds)"), shape = OSAllocatedUnfairLock(initialState: SIMD2<Float>(repeating: -1))
                still.draw(for: Self.yaw(0), at: 100 + seconds) { _, k in
                    shape.withLock { $0 = k }
                    drawn.fulfill()
                }
                wait(for: [drawn], timeout: 10)
                XCTAssertEqual(shape.withLock { $0 }, still.looks.first { $0.letter == letter }?.shape, "at \(seconds) s")
                missed += 1
            }
        }()
        let said = ClientLogRing.render(header: "").components(separatedBy: marker).last!.components(separatedBy: "vr still wall variant=").dropFirst()
        XCTAssertEqual(said.map { String($0.prefix(1)) }, ["B", "D", "B"])
        for (line, missed) in zip(said, [2, 2, 1]) {
            XCTAssertTrue(line.contains("left_out=0 missed=\(missed)"), line)
            XCTAssertTrue(line.contains("gpu_ms="), line)
        }
    }

    /// While two walls are drawn, a third is left out and counted. Neither of the two is done before the
    /// gate opens.
    func testAWallTooManyIsLeftOut() throws {
        let marker = "still too many \(UUID().uuidString)"
        ClientLogRing.note(marker)
        try {
            let still = try Rig([VrStill.variants[0]]).still
            let gate = DispatchSemaphore(value: 0), drawn = expectation(description: "two walls")
            drawn.expectedFulfillmentCount = VrStill.atOnce
            for _ in 0...VrStill.atOnce {
                still.draw(for: Self.yaw(0)) { _, _ in
                    gate.wait()
                    drawn.fulfill()
                }
            }
            for _ in 0...VrStill.atOnce { gate.signal() }
            wait(for: [drawn], timeout: 10)
        }()
        let said = ClientLogRing.render(header: "").components(separatedBy: marker).last!
        XCTAssertTrue(said.contains("variant=A") && said.contains("left_out=1 "), said)
    }

    // MARK: The squeeze

    /// Of random game pixels a shaped frame holds the mean light under each of its pixels, which are from
    /// 0.1 to 9.2 of the game's wide or high; a flat one holds what one bilinear read gives. Nothing comes
    /// from the other eye.
    func testTheSqueezeIsTheMeanLightUnderEachPixel() throws {
        let rig = try Rig([VrStill.variants[0]]), w = 3561, h = 400
        var random = SystemRandomNumberGenerator()
        let codes = (0..<2).map { _ in (0..<w * h).map { _ in UInt8.random(in: 0...255, using: &random) } }
        let lights = codes.map { $0.map { Double(Self.light(Float($0) / 255)) } }
        let game = try codes.map { codes in
            let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .rgba8Unorm_srgb, width: w, height: h, mipmapped: false)
            let texture = try XCTUnwrap(rig.lens.device.makeTexture(descriptor: d))
            let grey = codes.map { SIMD4($0, $0, $0, 255) }
            texture.replace(region: MTLRegionMake2D(0, 0, w, h), mipmapLevel: 0, withBytes: grey, bytesPerRow: w * 4)
            return texture
        }
        let size = VrStill.stream, tangents = Psvr2Lens.Eye.allCases.map(VrPresenterTests.optics.projection)
        for k: SIMD2<Float> in [VrShape.flat, SIMD2(0.487, 0.565), SIMD2(repeating: 1)] {
            let cb = try XCTUnwrap(rig.still.queue.makeCommandBuffer())
            rig.still.squeeze(cb, VrStill.Look(letter: "", shape: k, card: game[0], game: game), into: rig.frame)
            let got = try Self.read(rig.frame, MTLRegionMake2D(0, 0, VrDisplay.panelWidth, VrDisplay.panelHeight), cb)
            var worst = 0.0
            for i in stride(from: 0, to: got.count, by: 977) {
                let x = i % VrDisplay.panelWidth, y = i / VrDisplay.panelWidth, eye = x / Int(size.x), t = tangents[eye]
                /// The game's pixel at a point of the eye's part of the frame.
                func point(_ dx: Float, _ dy: Float) -> SIMD2<Double> {
                    let window = VrShape.window(t, k), uv = SIMD2(Float(x % Int(size.x)) + dx, Float(y) + dy) / size
                    let tangent = VrShape.unsqueeze(window.lowHalf + uv * window.highHalf, k)
                    return SIMD2<Double>((tangent - SIMD2(t.x, t.z)) / (SIMD2(t.y, t.w) - SIMD2(t.x, t.z))) * SIMD2(Double(w), Double(h))
                }
                // One bilinear read is the mean under a pixel of the game's size around the point.
                let flat = k == VrShape.flat, middle = point(0.5, 0.5)
                let from = flat ? middle - 0.5 : point(0, 0), to = flat ? middle + 0.5 : point(1, 1)
                var sum = 0.0, area = 0.0
                for v in Int(floor(from.y))...Int(floor(to.y)) {
                    let down = min(to.y, Double(v + 1)) - max(from.y, Double(v))
                    for u in Int(floor(from.x))...Int(floor(to.x)) {
                        let across = min(to.x, Double(u + 1)) - max(from.x, Double(u)), part = down * across
                        let row = min(max(v, 0), h - 1), column = min(max(u, 0), w - 1)
                        sum += part * lights[eye][row * w + column]
                        area += part
                    }
                }
                XCTAssertEqual(got[i].x, got[i].z)
                worst = max(worst, abs(Double(Self.light(got[i].y)) - sum / area))
            }
            print("vr still squeeze \(k): off by at most \(worst) of white's light")
            XCTAssertLessThan(worst, 0.006, "shape \(k)")
        }
    }

    // MARK: The wall

    /// How far picture `b` lies from `a` in pixels, both `n` wide, by the slopes of `a`: right up to about one
    /// pixel. `left` is what still differs then, as a share of `a`'s own contrast: large for any wider shift.
    private static func apart(_ a: [Float], _ b: [Float], _ n: Int) -> (shift: Double, left: Double) {
        var m = simd_double2x2(), v = SIMD2<Double>.zero, slopes: [(slope: SIMD2<Double>, off: Double)] = []
        for i in a.indices where i % n > 0 && i % n < n - 1 && i >= n && i < a.count - n {
            let slope = SIMD2(Double(a[i + 1] - a[i - 1]), Double(a[i + n] - a[i - n])) / 2, off = Double(b[i] - a[i])
            m = m + simd_double2x2(slope * slope.x, slope * slope.y)
            v += slope * off
            slopes.append((slope, off))
        }
        let shift = m.inverse * v, mean = Double(a.reduce(0, +)) / Double(a.count)
        let own = a.reduce(0) { $0 + pow(Double($1) - mean, 2) } / Double(a.count)
        let left = slopes.reduce(0) { $0 + pow($1.off - simd_dot($1.slope, shift), 2) } / Double(slopes.count)
        return (simd_reduce_max(abs(shift)), left / own)
    }

    /// Turned to one head, frames drawn for two poses 11° apart show each card at the same place, within a
    /// tenth of a panel pixel. More would swim as the head turns. A picture moved on purpose, by anything
    /// from 0.15 pixels to nearly the next card, does not pass.
    func testTheWallStandsStillInTheRoom() throws {
        let rig = try Rig(), head = Self.yaw(3) * Self.pitch(2), n = 400
        func stands(_ apart: (shift: Double, left: Double)) -> Bool { apart.shift < 0.1 && apart.left < 0.1 }
        for look in rig.still.looks {
            for x in [500, 1100] {
                func seen(_ render: simd_quatf, _ head: simd_quatf) throws -> [Float] {
                    try rig.seen(look, drawnFor: render, head: head, MTLRegionMake2D(x, 800, n, n)).map(\.y)
                }
                let a = try seen(head, head), far = Self.yaw(-7) * Self.pitch(-3)
                let still = Self.apart(a, try seen(far, head), n)
                XCTAssertTrue(stands(still), "\(look.letter) at \(x): \(still)")
                XCTAssertGreaterThan(a.max() ?? 0, 0.7, "ink")
                XCTAssertLessThan(a.min() ?? 1, 0.15, "ground")
                for pixels in [Float(0.15), 0.5, 1, 1.5, 2, 3, 5, 8, 12, 20, 40, 80, 130, 200, 255] where x == 1100 {
                    for turn in [Self.yaw(pixels / 21.9), Self.pitch(pixels / 21.9)] {
                        let moved = Self.apart(a, try seen(far, turn * head), n)
                        XCTAssertFalse(stands(moved), "\(look.letter) moved by \(pixels): \(moved)")
                    }
                }
            }
        }
    }

    /// Each variant is on the headset as the three steps give it, squeezed ones undone, to a code. The host's
    /// picture is all red and the room screen's all green, and neither is seen. A frame that names no head
    /// pose shows nothing.
    func testThePresenterShowsTheWallAlone() throws {
        for variant in [VrStill.variants[1], VrStill.variants[3]] {
            let rig = try Rig([variant])
            let presenter = VrPresenter(tracker: try XCTUnwrap(Psvr2Tracker()), renderer: rig.lens, hdr: .psvr2, still: rig.still)
            func flat(_ rgb: SIMD3<Float>) throws -> ReadyImage {
                .planar(try VrPresenterTests.frame(rig.lens.device, eye: 64) { _, _, _ in rgb })
            }
            // Before the frame comes, so it is new at the refresh however long the test takes to get there.
            let time = CACurrentMediaTime()
            func refresh() throws -> [SIMD3<Float>] {
                try VrPresenterTests.draw(rig.lens, view: .origin, room: .zero) { cb, target in
                    _ = presenter.draw(cb, into: target, now: time, target: time)
                }
            }
            let red = try flat(SIMD3(1, 0, 0)), room = try refresh()
            presenter.submit(red, renderPose: nil, trackingGeneration: 1)
            XCTAssertEqual(presenter.stats().frames, 0)
            XCTAssertTrue(try refresh() == room)

            presenter.submitRoomScreen(try flat(SIMD3(0, 1, 0)))
            presenter.setRoomScreen(.shown)
            XCTAssertNil(presenter.stats().roomScreenWaitS)
            var pose = PunktfunkVrRenderPose()
            pose.orientation = (1, 0, 0, 0)
            presenter.submit(red, renderPose: VrRenderPose(pose), trackingGeneration: 1)
            let deadline = Date(timeIntervalSinceNow: 20)
            while presenter.stats().frames == 0, Date() < deadline { usleep(1000) }
            let got = try refresh()
            let want = try rig.seen(rig.still.looks[0], drawnFor: Self.yaw(0), head: Self.yaw(0),
                                    MTLRegionMake2D(0, 0, VrDisplay.panelWidth, VrDisplay.panelHeight))
            let worst = zip(got, want).reduce(Float(0)) { max($0, simd_reduce_max(abs($1.0 - $1.1))) }
            XCTAssertLessThan(worst, 1.5 / 1023, variant.letter)
        }
    }

    // MARK: What a wearer would see

    private static let angles: [Float] = [0, 20, 40, 55]
    private static let mesh = VrPresenterTests.optics.mesh(.left)

    /// The point of the left eye's picture that the lens shader shows at `p` of its half of the panel, in
    /// green: straight between the mesh's vertices. Near the rim that is up to 4 panel pixels beside the
    /// lens model, more than a pair of lines.
    private static func seen(_ p: SIMD2<Float>) -> SIMD2<Float> {
        let cells = Psvr2Optics.meshCells, at = p * Float(cells)
        let i = min(max(Int(at.x), 0), cells - 1), j = min(max(Int(at.y), 0), cells - 1)
        func g(_ i: Int, _ j: Int) -> SIMD2<Float> { mesh.vertices[j * (cells + 1) + i].sample.g }
        let a = at.x - Float(i), b = at.y - Float(j), (tr, bl) = (g(i + 1, j), g(i, j + 1))
        if a + b <= 1 { return g(i, j) + a * (tr - g(i, j)) + b * (bl - g(i, j)) }
        let br = g(i + 1, j + 1)
        return br + (1 - a) * (bl - br) + (1 - b) * (tr - br)
    }

    /// The panel's point, in pixels, where the left eye looks when it turns by `place` from straight ahead.
    private static func panelPoint(_ place: simd_quatf) -> SIMD2<Float> {
        let d = place.act(SIMD3(0, 0, -1)), tangent = SIMD2(d.x, -d.y) / -d.z
        let size = VrStill.stream, want = (tangent - SIMD2(left.x, left.z)) / (SIMD2(left.y, left.w) - SIMD2(left.x, left.z))
        var p = SIMD2<Float>(0.5, 0.5)
        for _ in 0..<40 {
            let at = seen(p), h: Float = 0.004
            let slopes = simd_float2x2((seen(p + SIMD2(h, 0)) - at) / h, (seen(p + SIMD2(0, h)) - at) / h)
            p += 0.7 * (slopes.inverse * (want - at))
        }
        XCTAssertLessThan(simd_reduce_max(abs(seen(p) - want)), 1e-4, "\(place)")
        return p * size
    }

    /// The contrast left of one pattern of line pairs, 1 for the card's own, when the eye sees it turned by
    /// `place` from straight ahead and the head has turned by `turned` since the frame. Only a wave in step with
    /// the bars counts, no false pattern. The mean over eight places of the pattern between the pixels.
    private static func contrast(_ rig: Rig, _ look: VrStill.Look, _ period: Int, upright: Bool, at place: simd_quatf,
                                 turned: Float = 0) throws -> Float {
        let side = Float(VrStill.side) / 2, texels = Float(VrStill.texelsPerTangent), n = 12
        let at = VrStill.pairs(period, upright: upright), p = panelPoint(place)
        let middle = SIMD2(Float(at.midX) - side, Float(at.midY) - side) / texels
        let region = MTLRegionMake2D(Int(p.x) - n / 2, Int(p.y) - n / 2, n, n)
        let own = light(Float(VrStill.ink)), ground = light(Float(VrStill.ground)), full = (own - ground) / (own + ground)
        var sum: Float = 0
        for i in 0..<8 {
            // Up to one stream pixel of the flat picture either way.
            let off = SIMD2(Float(i), Float(i * 3 % 8)) / 8 * 0.0014
            let toMiddle = yaw(-atan(middle.x + off.x) * 180 / .pi) * pitch(-atan(middle.y + off.y) * 180 / .pi)
            let head = toMiddle * place.inverse
            let px = try rig.seen(look, drawnFor: head * yaw(turned), head: head, region).map { light($0.y) }
            // The light as a mean and a wave of the bars' own phase at each pixel, by least squares.
            var m = simd_float3x3(), v = SIMD3<Float>.zero
            for (i, l) in px.enumerated() {
                let uv = SIMD2(Float(region.origin.x + i % n) + 0.5, Float(region.origin.y + i / n) + 0.5) / VrStill.stream
                let d = head.act(VrReprojection.ray(seen(uv), tangents: left))
                let phase = (upright ? d.x : -d.y) / -d.z * texels / Float(VrStill.periods[period]) * 2 * .pi
                let wave = SIMD3(1, cos(phase), sin(phase))
                m = m + simd_float3x3(wave * wave.x, wave * wave.y, wave * wave.z)
                v += wave * l
            }
            let fit = m.inverse * v
            // Of bars from 0 to 1 around 0.5 the wave is 4 / pi times as high.
            sum += hypot(fit.y, fit.z) / fit.x * .pi / 4 / full
        }
        return sum / 8
    }

    func testMeasuresWhatIsLeftOfTheLines() throws {
        _ = try VrPresenterTests.pngDir()
        let rig = try Rig()
        for turned in [Float(0), 10] {
            print("STILL contrast of the true bars, upright/lying, head turned \(turned) since the frame")
            for look in rig.still.looks {
                for deg in Self.angles {
                    let row = try VrStill.periods.indices.map { period in
                        try [true, false].map {
                            String(format: "%.2f", try Self.contrast(rig, look, period, upright: $0, at: Self.yaw(deg), turned: turned))
                        }.joined(separator: "/")
                    }
                    print("STILL \(look.letter) \(Int(deg)) | \(row.joined(separator: " | "))")
                }
            }
        }
    }

    /// Away from the frame's middle the game's grid drifts off the stream's, so sharp rings and soft ones take
    /// turns. The curve works on each axis by itself: upright bars go to the left and lying ones up.
    func testMeasuresTheRingsAroundTheMiddle() throws {
        _ = try VrPresenterTests.pngDir()
        let rig = try Rig(VrStill.asked(["PUNKTFUNK_VR_STILL": "ABCD"]))
        let patterns = [(2, true), (2, false), (3, true), (3, false)]
        let all = try rig.still.looks.map { look in
            try patterns.map { period, upright in
                try (0...48).map { i in
                    let deg = Float(i) / 4
                    return try Self.contrast(rig, look, period, upright: upright, at: upright ? Self.yaw(deg) : Self.pitch(deg))
                }
            }
        }
        for (look, rows) in zip(rig.still.looks, all) {
            for i in 0...48 { print("RING \(look.letter) \(Double(i) / 4)", rows.map { String(format: "%.2f", $0[i]) }.joined(separator: " ")) }
            for (p, row) in rows.enumerated() {
                let low = row.indices.min { row[$0] < row[$1] }!, high = row.indices.max { row[$0] < row[$1] }!
                let under = row.indices.filter { row[$0] < all[1][p][$0] }.map { Double($0) / 4 }
                print("RINGS \(look.letter) period \(patterns[p].0) upright \(patterns[p].1): "
                    + String(format: "lowest %.2f at %.2f, highest %.2f at %.2f", row[low], Double(low) / 4, row[high], Double(high) / 4)
                    + ", under B at \(under)")
            }
        }
    }

    func testMeasuresTheStepsOnTheGPU() throws {
        _ = try VrPresenterTests.pngDir()
        let rig = try Rig(), head = Self.yaw(5)
        for (look, variant) in zip(rig.still.looks, VrStill.variants) {
            var ms = [[Double]](repeating: [], count: 4)
            for _ in 0..<60 {
                let steps: [(MTLCommandBuffer) -> Void] = [
                    { rig.still.drawGame($0, look, head: .init(ix: 0, iy: 0, iz: 0, r: 1)) },
                    { rig.still.squeeze($0, look, into: rig.frame) },
                    { rig.show($0, look, drawnFor: .init(ix: 0, iy: 0, iz: 0, r: 1), head: head, on: rig.panel) }]
                for (i, step) in (steps + [{ cb in steps.forEach { $0(cb) } }]).enumerated() {
                    let cb = try XCTUnwrap(rig.still.queue.makeCommandBuffer())
                    step(cb)
                    cb.commit()
                    cb.waitUntilCompleted()
                    ms[i].append((cb.gpuEndTime - cb.gpuStartTime) * 1000)
                }
            }
            let median = ms.map { String(format: "%.2f", $0.sorted()[$0.count / 2]) }
            print("STILL gpu ms \(variant.letter) on \(rig.lens.device.name): game \(median[0]) squeeze \(median[1]) lens \(median[2]) all \(median[3])")
        }
    }

    /// The left panel for a head that looks straight at a card, and for one turned by 10° since the frame.
    func testWritesTheWallAsPNGs() throws {
        let dir = try VrPresenterTests.pngDir(), rig = try Rig()
        let straight = simd_quatf(ix: 0, iy: 0, iz: 0, r: 1), w = VrDisplay.panelWidth / 2, h = VrDisplay.panelHeight
        for (look, variant) in zip(rig.still.looks, VrStill.variants) {
            for (name, render) in [("straight", straight), ("turned10", Self.yaw(10))] {
                let px = try rig.seen(look, drawnFor: render, head: straight, MTLRegionMake2D(0, 0, w, h))
                try VrPresenterTests.png(px, size: (w, h), to: dir.appendingPathComponent("\(variant.letter)-\(name)-panel.png"))
                for deg in Self.angles {
                    let p = Self.panelPoint(Self.yaw(deg)), x = min(max(Int(p.x) - 200, 0), w - 400), y = Int(p.y) - 200
                    let crop = (y..<y + 400).flatMap { px[($0 * w + x)..<($0 * w + x + 400)] }
                    try VrPresenterTests.png(crop, size: (400, 400), to: dir.appendingPathComponent("\(variant.letter)-\(name)-\(Int(deg))deg.png"))
                }
            }
        }
    }
}
#endif
