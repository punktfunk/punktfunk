// Turning a frame to the head's newest pose: the sums, the curve of a squeezed frame, the rule for when
// a frame shows, and the lens shader held to the same sums on the GPU.

#if os(macOS)
import Metal
import simd
import XCTest
@testable import PunktfunkKit

final class VrReprojectionTests: XCTestCase {
    private let left = VrPresenterTests.optics.projection(.left)
    private let still = simd_quatf(ix: 0, iy: 0, iz: 0, r: 1)
    private func yaw(_ deg: Float) -> simd_quatf { simd_quatf(angle: deg * .pi / 180, axis: SIMD3(0, 1, 0)) }
    private func pitch(_ deg: Float) -> simd_quatf { simd_quatf(angle: deg * .pi / 180, axis: SIMD3(1, 0, 0)) }

    /// The point of the left eye's picture straight ahead of the eye: tangents (0, 0).
    private var ahead: SIMD2<Float> { SIMD2(-left.x / (left.y - left.x), -left.z / (left.w - left.z)) }

    private func frameUV(_ uv: SIMD2<Float>, render: simd_quatf, now: simd_quatf) throws -> SIMD2<Float> {
        try XCTUnwrap(VrReprojection.frameUV(
            uv, tangents: left, toFrame: VrReprojection.toFrame(render: render, now: now)))
    }

    func testTheSamePoseLeavesEveryPointWhereItIs() throws {
        for uv in [SIMD2<Float>(0, 0), SIMD2(0.3, 0.8), SIMD2(1, 1), ahead] {
            let a = try frameUV(uv, render: yaw(30) * pitch(-12), now: yaw(30) * pitch(-12))
            XCTAssertEqual(a.x, uv.x, accuracy: 1e-5)
            XCTAssertEqual(a.y, uv.y, accuracy: 1e-5)
        }
    }

    /// A head turned 10° left sees, straight ahead, what the frame drew 10° left of its centre:
    /// the world moves right across the eye. A sign error on any axis lands on the other side.
    func testTurningLeftShowsWhatWasLeftOfCentre() throws {
        let uv = try frameUV(ahead, render: still, now: yaw(10))
        let tanX = left.x + uv.x * (left.y - left.x)
        XCTAssertEqual(tanX, -tan(10 * .pi / 180), accuracy: 1e-5)
        XCTAssertEqual(uv.y, ahead.y, accuracy: 1e-5)
        let wrong = try frameUV(ahead, render: yaw(10), now: still)
        XCTAssertGreaterThan(wrong.x, ahead.x, "the inverted turn lands right of centre")
    }

    func testLookingUpShowsWhatWasAboveCentre() throws {
        let uv = try frameUV(ahead, render: still, now: pitch(10))
        let tanY = left.z + uv.y * (left.w - left.z)
        XCTAssertEqual(tanY, -tan(10 * .pi / 180), accuracy: 1e-5, "y runs down the picture")
        XCTAssertEqual(uv.x, ahead.x, accuracy: 1e-5)
    }

    /// Turning then tilting is not tilting then turning: the order of the product is checked.
    func testTheTurnIsTheRenderPoseUndoneAfterTheNewPose() throws {
        let render = yaw(20), now = yaw(20) * pitch(15) * yaw(-8)
        let uv = try frameUV(ahead, render: render, now: now)
        let d = (pitch(15) * yaw(-8)).act(SIMD3<Float>(0, 0, -1))
        XCTAssertEqual(left.x + uv.x * (left.y - left.x), d.x / -d.z, accuracy: 1e-5)
        XCTAssertEqual(left.z + uv.y * (left.w - left.z), -d.y / -d.z, accuracy: 1e-5)
        let swapped = try frameUV(ahead, render: render, now: yaw(20) * yaw(-8) * pitch(15))
        XCTAssertGreaterThan(simd_distance(uv, swapped), 1e-3)
    }

    func testABackwardsLookHasNoPointInTheFrame() {
        XCTAssertNil(VrReprojection.frameUV(ahead, tangents: left, toFrame: VrReprojection.toFrame(render: still, now: yaw(180))))
    }

    // MARK: The shape

    private static let shapes: [SIMD2<Float>] = [
        VrShape.flat, SIMD2(0.487, 0.565), SIMD2(0.744, 0.842), SIMD2(repeating: 0.8), SIMD2(repeating: 1)]

    /// Along each axis the curve climbs from 0 to 1 over the eye's window and leads back to the same
    /// tangent. Flat is even in tangents.
    func testTheCurveClimbsAndLeadsBack() {
        for k in Self.shapes {
            for t in Psvr2Lens.Eye.allCases.map(VrPresenterTests.optics.projection) {
                let window = VrShape.window(t, k), from = SIMD2(t.x, t.z), to = SIMD2(t.y, t.w)
                var last = SIMD2<Float>(repeating: -1)
                for i in 0...1000 {
                    let share = Float(i) / 1000, x = from + share * (to - from)
                    let p = VrShape.squeeze(x, k), u = (p - window.lowHalf) / window.highHalf
                    XCTAssertTrue(u.x > last.x && u.y > last.y, "\(k) at \(x)")
                    XCTAssertLessThan(simd_reduce_max(abs(VrShape.unsqueeze(p, k) - x)), 3e-6, "\(k) at \(x)")
                    if k == VrShape.flat { XCTAssertLessThan(simd_reduce_max(abs(u - share)), 1e-6) }
                    last = u
                }
                XCTAssertEqual(last.x, 1, accuracy: 1e-6)
                XCTAssertEqual(last.y, 1, accuracy: 1e-6)
            }
        }
    }

    /// The curve gives every row of `clients/shared/vr-shape-vectors.json`, there and back, along both axes.
    /// The host's curve is held to the same file, and to the same bounds.
    func testTheCurveIsTheHostsCurve() throws {
        let cases = try XCTUnwrap(SharedVector.load("vr-shape-vectors.json")["cases"] as? [[String: Any]])
        XCTAssertGreaterThanOrEqual(cases.count, 15)
        for c in cases {
            let k = SIMD2(repeating: Float(try XCTUnwrap(c["k"] as? Double)))
            let edges = try XCTUnwrap(c["window"] as? [Double]).map(Float.init)
            let window = VrShape.window(SIMD4(edges[0], edges[1], edges[0], edges[1]), k)
            let rows = try XCTUnwrap(c["rows"] as? [[Double]])
            XCTAssertGreaterThanOrEqual(rows.count, 10)
            for row in rows {
                let p = VrShape.squeeze(SIMD2(repeating: Float(row[0])), k)
                let back = VrShape.unsqueeze(SIMD2(repeating: Float(row[1])), k)
                for i in 0..<2 {
                    XCTAssertEqual(Double(p[i]), row[1], accuracy: 2e-7, "\(k) at \(row)")
                    XCTAssertEqual(Double(back[i]), row[0], accuracy: 2e-6, "\(k) at \(row)")
                    XCTAssertEqual(Double((p[i] - window[i]) / window[i + 2]), row[2], accuracy: 2e-7, "\(k) at \(row)")
                }
            }
        }
    }

    /// The lens shader with the frame's colour replaced by `colour`, Metal code that may name the place
    /// the shader reads, `float2(x, uv.y)`, 0 to 1 over the frame's texture. The colour covers the room.
    private static func reader(_ meshes: [Psvr2Lens.Mesh], _ colour: String) throws -> VrRenderer {
        let read = "return float4(tex.sample(s, float2(x, uv.y)).rgb, cover * e.origin.w);"
        XCTAssertEqual(VrRenderer.shaderSource.components(separatedBy: read).count, 2)
        return try XCTUnwrap(VrRenderer(
            optics: VrPresenterTests.optics, meshes: meshes,
            shader: VrRenderer.shaderSource.replacingOccurrences(of: read, with: "return float4(\(colour), 1.0);")))
    }

    /// Tells where the lens shader reads the frame for each pixel, to a millionth of its texture: two
    /// digits of 1,023 in red and green, one axis a draw. `meshes` take all colours to one lens point.
    struct Reads {
        private let axes: [VrRenderer]

        init(_ meshes: [Psvr2Lens.Mesh]) throws {
            axes = try ["x", "uv.y"].map {
                try reader(meshes, "floor(\($0) * 1023.0) / 1023.0, fract(\($0) * 1023.0), 0.0")
            }
        }

        func places(size: (Int, Int), _ encode: @escaping (VrRenderer, MTLCommandBuffer, MTLTexture) -> Void) throws -> [SIMD2<Float>] {
            let drawn = try axes.map { r in
                try VrPresenterTests.draw(r, view: .origin, room: .zero, size: size) { encode(r, $0, $1) }
            }
            return zip(drawn[0], drawn[1]).map { SIMD2($0.x + $0.y / 1023, $1.x + $1.y / 1023) }
        }
    }

    /// Panel pixels for one unit of tangent straight ahead, by the lens model. Nowhere else has the panel
    /// more.
    static let panelPerTangent: Float = 1258

    /// The panel pixels between two places in an eye's picture of shape `k`.
    private static func off(_ a: SIMD2<Float>, _ b: SIMD2<Float>, _ t: SIMD4<Float>, _ k: SIMD2<Float>) -> Float {
        let window = VrShape.window(t, k)
        func tangents(_ uv: SIMD2<Float>) -> SIMD2<Float> { VrShape.unsqueeze(window.lowHalf + uv * window.highHalf, k) }
        return simd_reduce_max(abs(tangents(a) - tangents(b))) * panelPerTangent
    }

    /// The shader reads a frame of any shape, turned by up to 20°, where `frameUV` says, within a tenth
    /// of a panel pixel. More would swim against the world as the head turns.
    func testTheShaderReadsAShapedFrameWhereTheSumsDo() throws {
        let size = (512, 256), reads = try Reads(VrPresenterTests.plainMeshes)
        for k in Self.shapes {
            for turn in [still, yaw(5), yaw(-10) * pitch(4), yaw(20), pitch(-20)] {
                let m = VrReprojection.toFrame(render: still, now: turn)
                let got = try reads.places(size: size) { r, cb, target in
                    r.encode(cb, into: target, view: .origin, room: .zero,
                             frame: VrFrameDraw(texture: r.texture(ofCard: 0), toFrame: m, weight: 1, shape: k))
                }
                var worst: Float = 0, checked = [0, 0]
                for y in stride(from: 0, to: 256, by: 3) {
                    for x in stride(from: 0, to: 512, by: 3) {
                        let eye = x / 256, t = VrPresenterTests.optics.projection(eye == 0 ? .left : .right)
                        let uv = SIMD2(Float(x % 256) + 0.5, Float(y) + 0.5) / 256
                        guard let want = VrReprojection.frameUV(uv, tangents: t, toFrame: m, shape: k),
                              want.min() > 0.02, want.max() < 0.98 else { continue }
                        let place = got[y * size.0 + x]
                        worst = max(worst, Self.off(SIMD2(place.x * 2 - Float(eye), place.y), want, t, k))
                        checked[eye] += 1
                    }
                }
                XCTAssertLessThan(worst, 0.1, "shape \(k)")
                XCTAssertGreaterThan(checked.min()!, 3000)
            }
        }
    }

    /// How long one wave of `waves` is, in tangents: 126 panel pixels straight ahead.
    private static let wave: Float = 0.1

    /// A frame at the stream's size with waves over the tangents, along x in red and along y in green,
    /// squeezed on the CPU with shape `k`. `late` moves them by a quarter of a wave.
    private static func waves(_ device: MTLDevice, _ k: SIMD2<Float>, late: Bool) throws -> MTLTexture {
        let (w, h) = (VrDisplay.panelWidth, VrDisplay.panelHeight)
        func code(_ tangent: Float) -> UInt16 {
            UInt16((0.5 + 0.45 * sin((tangent / wave + (late ? 0.25 : 0)) * 2 * .pi)) * 65535)
        }
        func tangents(_ x: Int, _ y: Int) -> SIMD2<Float> {
            let window = VrShape.window(VrPresenterTests.optics.projection(x < w / 2 ? .left : .right), k)
            let uv = SIMD2((Float(x % (w / 2)) + 0.5) / Float(w / 2), (Float(y) + 0.5) / Float(h))
            return VrShape.unsqueeze(window.lowHalf + uv * window.highHalf, k)
        }
        let across = (0..<w).map { code(tangents($0, 0).x) }, down = (0..<h).map { code(tangents(0, $0).y) }
        var texels = [SIMD4<UInt16>](repeating: .zero, count: w * h)
        for y in 0..<h { for x in 0..<w { texels[y * w + x] = SIMD4(across[x], down[y], 0, .max) } }
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .rgba16Unorm, width: w, height: h, mipmapped: false)
        let texture = try XCTUnwrap(device.makeTexture(descriptor: d))
        texture.replace(region: MTLRegionMake2D(0, 0, w, h), mipmapLevel: 0, withBytes: texels, bytesPerRow: w * 8)
        return texture
    }

    /// The same waves, squeezed and flat, stand at the same place through the lens shader as it is, however
    /// far the head has turned since the frame: within a tenth of a panel pixel. More would swim.
    func testAShapedFrameStandsWhereAFlatOneDoes() throws {
        let r = try XCTUnwrap(VrRenderer(optics: VrPresenterTests.optics, meshes: VrPresenterTests.plainMeshes), "no Metal device")
        let size = (512, 256), turns = [still] + [5, 10, 20].flatMap { [yaw($0), yaw(-$0), pitch($0)] }
        /// Where in its wave each pixel is along x and y, in radians, for each turn.
        func phases(_ k: SIMD2<Float>) throws -> [[SIMD2<Float>]] {
            let frames = try [false, true].map { try Self.waves(r.device, k, late: $0) }
            return try turns.map { turn in
                let m = VrReprojection.toFrame(render: still, now: turn)
                let seen = try frames.map { frame in
                    try VrPresenterTests.draw(r, view: .origin, room: .zero, size: size) { cb, target in
                        r.encode(cb, into: target, view: .origin, room: .zero,
                                 frame: VrFrameDraw(texture: frame, toFrame: m, weight: 1, shape: k))
                    }
                }
                return zip(seen[0], seen[1]).map { SIMD2(atan2($0.x - 0.5, $1.x - 0.5), atan2($0.y - 0.5, $1.y - 0.5)) }
            }
        }
        let flat = try phases(VrShape.flat)
        for k in [SIMD2<Float>(repeating: 0.8), .one] {
            let shaped = try phases(k)
            for (i, turn) in turns.enumerated() {
                let m = VrReprojection.toFrame(render: still, now: turn)
                var worst: Float = 0, checked = [0, 0]
                for p in stride(from: 0, to: size.0 * size.1, by: 5) {
                    let eye = p % size.0 / 256, t = VrPresenterTests.optics.projection(eye == 0 ? .left : .right)
                    let uv = SIMD2(Float(p % 256) + 0.5, Float(p / size.0) + 0.5) / 256
                    guard let at = VrReprojection.frameUV(uv, tangents: t, toFrame: m), at.min() > 0.02, at.max() < 0.98 else { continue }
                    let apart = shaped[i][p] - flat[i][p]
                    for c in 0..<2 { worst = max(worst, abs(remainder(apart[c], 2 * .pi)) / (2 * .pi) * Self.wave * Self.panelPerTangent) }
                    checked[eye] += 1
                }
                print("vr shape \(k.x), turn \(turn.vector): off by \(worst) panel pixels at most")
                XCTAssertLessThan(worst, 0.1, "shape \(k), turn \(i)")
                XCTAssertGreaterThan(checked.min()!, 5000)
            }
        }
    }

    /// The mirror draws through the same function: the shape undone, over its one flat eye.
    func testTheMirrorReadsAShapedFrameWhereTheSumsDo() throws {
        let reads = try Reads(VrPresenterTests.plainMeshes)
        for k in Self.shapes {
            let got = try reads.places(size: (256, 256)) { r, cb, target in
                guard let mirror = r.makeMirror() else { return XCTFail("no mirror") }
                r.encode(cb, into: target, view: .origin, room: .zero,
                         frame: VrFrameDraw(texture: r.texture(ofCard: 0), toFrame: matrix_identity_float3x3, weight: 1, shape: k),
                         screen: VrRoomScreenDraw(picture: mirror.noScreen, place: VrRoomScreenPlace(for: .origin, last: nil), weight: 0),
                         mirror: mirror)
            }
            var worst: Float = 0, checked = 0
            for i in stride(from: 0, to: got.count, by: 7) {
                let uv = SIMD2(Float(i % 256) + 0.5, Float(i / 256) + 0.5) / 256
                let want = try XCTUnwrap(VrReprojection.frameUV(uv, tangents: left, toFrame: matrix_identity_float3x3, shape: k))
                guard want.min() > 0.02, want.max() < 0.98 else { continue }
                worst = max(worst, Self.off(SIMD2(got[i].x * 2, got[i].y), want, left, k))
                checked += 1
            }
            XCTAssertLessThan(worst, 0.1, "shape \(k)")
            XCTAssertGreaterThan(checked, 7000)
        }
    }

    /// A flat frame is read where a shader that knows no shape reads it, within a thousandth of a stream
    /// pixel, over the whole panel and through the real lens. The colour is the distance between the two in
    /// thousandths; a frame squeezed a little shows that it is measured.
    func testAFlatFrameIsReadAsByAShaderWithoutShapes() throws {
        let before = "(float2(f.x, -f.y) / -f.z - e.tangents.xz) / (e.tangents.yw - e.tangents.xz)"
        let r = try Self.reader(Psvr2Lens.Eye.allCases.map(VrPresenterTests.optics.mesh),
                                "float3(length((uv - \(before)) * float2(2000.0, 2040.0)) * 1000.0)")
        func distances(_ k: SIMD2<Float>, _ turn: simd_quatf) throws -> [Float] {
            let m = VrReprojection.toFrame(render: still, now: turn)
            return try VrPresenterTests.draw(r, view: .origin, room: .zero) { cb, target in
                r.encode(cb, into: target, view: .origin, room: .zero,
                         frame: VrFrameDraw(texture: r.texture(ofCard: 0), toFrame: m, weight: 1, shape: k))
            }.map(\.y)
        }
        XCTAssertGreaterThan(try distances(SIMD2(repeating: 0.01), still).filter { $0 == 1 }.count, 4_000_000)
        for turn in [still, yaw(20) * pitch(-7)] {
            // The room, where the frame does not reach, is darker than this.
            XCTAssertLessThan(try distances(VrShape.flat, turn).max() ?? 1, 0.999)
        }
    }

    // MARK: The rule

    func testAFreshTurnableFrameShowsThenFadesIntoTheRoom() {
        func use(_ age: Double) -> VrFrameRule.Use {
            VrFrameRule.use(ageS: age, hasRenderPose: true, frameGeneration: 3, poseGeneration: 3)
        }
        XCTAssertEqual(use(0), .turned(1))
        XCTAssertEqual(use(VrFrameRule.freshS), .turned(1))
        XCTAssertEqual(use(VrFrameRule.freshS + VrFrameRule.fadeS / 2), .turned(0.5))
        XCTAssertEqual(use(VrFrameRule.freshS + VrFrameRule.fadeS), .room)
    }

    func testAFrameThatCannotBeTurnedIsHeldBriefly() {
        let held: [(Bool, UInt64?, UInt64?)] = [(false, 3, 3), (true, nil, 3), (true, 2, 3), (true, 3, nil)]
        for (pose, frame, now) in held {
            func use(_ age: Double) -> VrFrameRule.Use {
                VrFrameRule.use(ageS: age, hasRenderPose: pose, frameGeneration: frame, poseGeneration: now)
            }
            XCTAssertEqual(use(0.01), .held(1))
            XCTAssertEqual(use(VrFrameRule.heldS + VrFrameRule.fadeS), .room)
            XCTAssertEqual(use(VrFrameRule.freshS), .room)
        }
    }

    /// The lens shader through a plain mesh, with a frame whose red is the eye's u, green its v
    /// and blue which eye: each panel pixel shows its own eye's frame point the sums say, and the
    /// room where the frame has none.
    func testTheShaderTurnsTheFrameAsTheSumsDo() throws {
        let plain = try XCTUnwrap(VrRenderer(optics: VrPresenterTests.optics, meshes: VrPresenterTests.plainMeshes),
                                  "no Metal device")
        let planes = try VrPresenterTests.frame(plain.device, eye: 256) { eye, u, v in SIMD3(u, v, Float(eye)) }
        let texture = try XCTUnwrap(plain.convert(.planar(planes)))
        let view = VrView(position: VrView.standing.position, orientation: yaw(10))
        let m = VrReprojection.toFrame(render: still, now: view.orientation)
        let size = (512, 256)
        let turned = try VrPresenterTests.draw(plain, view: view, room: .zero, size: size) { cb, target in
            plain.encode(cb, into: target, view: view, room: .zero,
                         frame: VrFrameDraw(texture: texture, toFrame: m, weight: 1))
        }
        let bare = try VrPresenterTests.draw(plain, view: view, room: .zero, size: size)
        var inside = [0, 0], outside = [0, 0]
        for y in stride(from: 8, to: 256, by: 16) {
            for x in stride(from: 4, to: 512, by: 8) {
                let eye = x / 256
                let t = VrPresenterTests.optics.projection(eye == 0 ? .left : .right)
                let uv = SIMD2(Float(x % 256) + 0.5, Float(y) + 0.5) / SIMD2(256, 256)
                let want = try XCTUnwrap(VrReprojection.frameUV(uv, tangents: t, toFrame: m))
                let got = turned[y * size.0 + x]
                if want.x > 0.03, want.x < 0.97, want.y > 0.03, want.y < 0.97 {
                    XCTAssertEqual(got.x, want.x, accuracy: 0.01, "u at \(x),\(y)")
                    XCTAssertEqual(got.y, want.y, accuracy: 0.01, "v at \(x),\(y)")
                    XCTAssertEqual(got.z, Float(eye), accuracy: 0.01, "eye at \(x),\(y)")
                    inside[eye] += 1
                } else if want.x < -0.01 {
                    XCTAssertEqual(got, bare[y * size.0 + x], "room at \(x),\(y)")
                    outside[eye] += 1
                }
            }
        }
        XCTAssertGreaterThan(inside.min()!, 100)
        XCTAssertGreaterThan(outside.min()!, 10, "a 10° turn uncovers each eye's left edge")
    }

    /// The shader's `Eye` lays its fields out like this.
    func testTheEyeUniformIsLaidOutAsTheShadersIs() {
        let fields: [PartialKeyPath<VrEyeUniform>] = [
            \.head, \.toFrame, \.toCard, \.tangents, \.origin, \.frame, \.room, \.card, \.shape, \.window]
        XCTAssertEqual(
            fields.map { MemoryLayout<VrEyeUniform>.offset(of: $0) }, [0, 48, 96, 144, 160, 176, 192, 208, 224, 240])
        XCTAssertEqual(MemoryLayout<VrEyeUniform>.stride, 256)
    }

    /// A card whose red is its u and green its v, with the head turned and moved since it was placed:
    /// each panel pixel shows the point where that eye's ray meets the card's plane.
    func testTheShaderPlacesTheCardAsTheSumsDo() throws {
        let plain = try XCTUnwrap(VrRenderer(optics: VrPresenterTests.optics, meshes: VrPresenterTests.plainMeshes),
                                  "no Metal device")
        let place = VrCardPlace(for: VrView(position: VrView.standing.position, orientation: yaw(20)), last: nil)
        let (w, h) = (VrCardLayout.width, VrCardLayout.height)
        try VrPresenterTests.fill(plain.texture(ofCard: 1)) { u, v in SIMD4(u, v, 1, 1) }
        let size = (512, 256), at = VrView.standing.position + SIMD3(0.3, -0.1, -0.2)
        for view in [VrView(position: at, orientation: yaw(12) * pitch(-8)),
                     VrView(position: at, orientation: yaw(35) * pitch(-20) * yaw(-5))] {
            let px = try VrPresenterTests.draw(plain, view: view, room: .zero, size: size) { cb, target in
                plain.encode(cb, into: target, view: view, room: .zero,
                             card: VrCardDraw(number: 1, place: place, weight: 1))
            }
            let bare = try VrPresenterTests.draw(plain, view: view, room: .zero, size: size)
            // Over a game drawn for another head pose the card is at the same place in both eyes.
            let game = VrFrameDraw(
                texture: try XCTUnwrap(plain.convert(.planar(VrPresenterTests.frame(plain.device, eye: 64) { _, _, _ in .zero }))),
                toFrame: simd_float3x3(yaw(9)), weight: 1)
            let over = try VrPresenterTests.draw(plain, view: view, room: .zero, size: size) { cb, target in
                plain.encode(cb, into: target, view: view, room: .zero, frame: game,
                             card: VrCardDraw(number: 1, place: place, weight: 1, overGame: true))
            }
            // The card's plane and its axes, from the numbers alone.
            let ahead = yaw(20).act(SIMD3<Float>(0, 0, -1)), below = Float(12) * .pi / 180
            let to = cos(below) * ahead - SIMD3(0, sin(below), 0)
            let right = yaw(20).act(SIMD3<Float>(1, 0, 0)), up = simd_cross(right, to)
            let centre = VrView.standing.position + 2 * to, half = 2 * tan(Float(18) * .pi / 180)
            func onCard(_ eye: SIMD3<Float>, _ ray: SIMD3<Float>) -> SIMD2<Float> {
                let hit = eye + simd_dot(centre - eye, to) / simd_dot(ray, to) * ray - centre
                return SIMD2(0.5 + simd_dot(hit, right) / (2 * half), 0.5 - simd_dot(hit, up) / (2 * half * Float(h) / Float(w)))
            }
            var inside = [0, 0], outside = [0, 0]
            for y in stride(from: 2, to: 256, by: 4) {
                for x in stride(from: 2, to: 512, by: 4) {
                    let eye: Psvr2Lens.Eye = x < 256 ? .left : .right
                    let uv = SIMD2(Float(x % 256) + 0.5, Float(y) + 0.5) / 256
                    let origin = view.position + view.orientation.act(VrPresenterTests.optics.eyeOffset(eye))
                    let ray = view.orientation.act(VrReprojection.ray(uv, tangents: VrPresenterTests.optics.projection(eye)))
                    let want = onCard(origin, ray), got = px[y * size.0 + x]
                    if min(want.x, want.y) > 0.01, max(want.x, want.y) < 0.99 {
                        XCTAssertEqual(got.x, want.x, accuracy: 0.006, "u at \(x),\(y)")
                        XCTAssertEqual(got.y, want.y, accuracy: 0.006, "v at \(x),\(y)")
                        XCTAssertEqual(got.z, 1, "the card at \(x),\(y)")
                        XCTAssertEqual(over[y * size.0 + x], got, "over the game at \(x),\(y)")
                        inside[eye.rawValue] += 1
                    } else if min(want.x, want.y) < -0.01 || max(want.x, want.y) > 1.01 {
                        XCTAssertEqual(got, bare[y * size.0 + x], "room at \(x),\(y)")
                        outside[eye.rawValue] += 1
                    }
                }
            }
            XCTAssertGreaterThan(inside.min()!, 100)
            XCTAssertGreaterThan(outside.min()!, 1000)
        }
        // Looking straight at the card, each eye's own place comes out of where its ray meets it: they
        // are 64 mm apart.
        let ahead = VrView(position: VrView.standing.position, orientation: yaw(20) * pitch(-12))
        let px = try VrPresenterTests.draw(plain, view: ahead, room: .zero, size: size) { cb, target in
            plain.encode(cb, into: target, view: ahead, room: .zero, card: VrCardDraw(number: 1, place: place, weight: 1))
        }
        func eyeX(_ eye: Psvr2Lens.Eye) -> Float {
            let t = VrPresenterTests.optics.projection(eye)
            let x = Int(-t.x / (t.y - t.x) * 256), y = Int(-t.z / (t.w - t.z) * 256)
            let tangent = t.x + (Float(x) + 0.5) / 256 * (t.y - t.x)
            return (px[y * size.0 + eye.rawValue * 256 + x].x - 0.5) * 4 * tan(18 * .pi / 180) - 2 * tangent
        }
        XCTAssertEqual(eyeX(.right) - eyeX(.left), 0.064, accuracy: 0.005)
        // From behind it is no card.
        let behind = VrView(position: place.centre + 2 * (place.centre - place.head), orientation: yaw(200))
        XCTAssertNil(place.toCard(eye: behind.position, axes: simd_float3x3(behind.orientation)))
    }

    /// Through the real lens meshes, each panel half shows its own eye's correction: each colour
    /// lands on the frame point the lens model gives for that eye, not the other eye's.
    func testEachHalfDrawsThroughItsOwnLens() throws {
        let cal = VrPresenterTests.optics.distortion.params
        let lens = try XCTUnwrap(VrRenderer(optics: VrPresenterTests.optics), "no Metal device")
        let planes = try VrPresenterTests.frame(lens.device, eye: 512) { _, u, v in SIMD3(u, v, 0) }
        let texture = try XCTUnwrap(lens.convert(.planar(planes)))
        let size = (1000, 510)
        let px = try VrPresenterTests.draw(lens, view: .standing, room: .zero, size: size) { cb, target in
            lens.encode(cb, into: target, view: .standing, room: .zero,
                        frame: VrFrameDraw(texture: texture, toFrame: matrix_identity_float3x3, weight: 1))
        }
        var checked = 0
        for (x, y) in [(150, 255), (250, 120), (350, 400), (650, 255), (750, 120), (850, 400)] {
            let eye: Psvr2Lens.Eye = x < 500 ? .left : .right
            let uv = SIMD2(Float(x % 500) + 0.5, Float(y) + 0.5) / SIMD2(500, 510)
            // Red shows the frame's u where the red ray lands, green the frame's v where the green
            // ray lands.
            func shown(_ e: Psvr2Lens.Eye) -> SIMD2<Float> {
                let s = Psvr2Lens.sample(cal, e, u: uv.x, v: uv.y)
                return SIMD2(s.r.x, s.g.y)
            }
            let want = shown(eye), other = shown(eye == .left ? .right : .left)
            XCTAssertGreaterThan(simd_distance(want, other), 0.03, "the eyes differ at \(x),\(y)")
            let got = px[y * size.0 + x]
            XCTAssertEqual(got.x, want.x, accuracy: 0.01, "red at \(x),\(y)")
            XCTAssertEqual(got.y, want.y, accuracy: 0.01, "green at \(x),\(y)")
            checked += 1
        }
        XCTAssertEqual(checked, 6)
    }

    /// The room turns with the world: a head turned left sees the floor move right, so the
    /// floor's light sits further right than for a head turned right.
    func testTheRoomMovesAgainstTheHeadsTurn() throws {
        let plain = try XCTUnwrap(VrRenderer(optics: VrPresenterTests.optics, meshes: VrPresenterTests.plainMeshes),
                                  "no Metal device")
        let room = SIMD3<Float>(0, 0, -3)
        func centroid(_ deg: Float) throws -> Float {
            let view = VrView(position: VrView.standing.position, orientation: yaw(deg))
            let px = try VrPresenterTests.draw(plain, view: view, room: room, size: (512, 256))
            var sum: Float = 0, weighted: Float = 0
            for y in 170..<256 {
                for x in 0..<256 {
                    let g = px[y * 512 + x].y
                    sum += g
                    weighted += g * Float(x)
                }
            }
            return weighted / sum
        }
        let left = try centroid(25), right = try centroid(-25)
        XCTAssertGreaterThan(left, right + 5, "turned left \(left), turned right \(right)")
    }

    /// A refresh turns a frame by the render pose undone after the head's pose, holds one from
    /// another generation fixed to the head, and drops an old one.
    func testARefreshDrawsTheNewestFrameByTheRule() throws {
        let device = try XCTUnwrap(MTLCreateSystemDefaultDevice(), "no Metal device")
        let one = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 1, height: 1, mipmapped: false)
        let texture = try XCTUnwrap(device.makeTexture(descriptor: one))
        var render = VrRenderPose.predicted(forUptimeNs: 0)
        render.orientation = yaw(10)
        let frame = VrPresenter.Frame(
            texture: texture, light: .sdr, renderPose: render, generation: 4, arrival: 100, number: 1,
            shape: SIMD2(0.5, 0.6))
        let head = pitch(5)
        let turned = VrPresenter.frameDraw(frame, seenAt: 100.01, head: head, generation: 4)
        XCTAssertEqual(turned.use, .turned(1))
        XCTAssertEqual(turned.frame?.shape, frame.shape)
        let forward = SIMD3<Float>(0, 0, -1)
        let want = yaw(10).inverse.act(head.act(forward))
        let got = try XCTUnwrap(turned.frame).toFrame * forward
        XCTAssertEqual(simd_distance(got, want), 0, accuracy: 1e-5)
        let held = VrPresenter.frameDraw(frame, seenAt: 100.01, head: head, generation: 5)
        XCTAssertEqual(held.use, .held(1))
        XCTAssertEqual(try XCTUnwrap(held.frame).toFrame, matrix_identity_float3x3)
        XCTAssertEqual(held.frame?.shape, frame.shape)
        let old = VrPresenter.frameDraw(frame, seenAt: 101, head: head, generation: 4)
        XCTAssertEqual(old.use, .room)
        XCTAssertNil(old.frame)
        XCTAssertEqual(VrPresenter.frameDraw(nil, seenAt: 100, head: head, generation: 4).use, .room)
    }

    /// Only a frame's first drawing, turned, reports its render pose: not a repeat, not a held
    /// frame, not a refresh that shows only the room, not a frame without a render pose.
    func testOnlyAFramesFirstDrawingReportsItsRenderPose() throws {
        let device = try XCTUnwrap(MTLCreateSystemDefaultDevice(), "no Metal device")
        let one = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 1, height: 1, mipmapped: false)
        let texture = try XCTUnwrap(device.makeTexture(descriptor: one))
        let render = VrRenderPose.predicted(forUptimeNs: 0)
        let frame = { (n: UInt64, pose: VrRenderPose?) in
            VrPresenter.Frame(texture: texture, light: .sdr, renderPose: pose, generation: 4, arrival: 100, number: n)
        }
        var last: UInt64 = 0
        XCTAssertNil(VrPresenter.firstDrawing(frame(1, render), use: .room, last: &last))
        XCTAssertEqual(VrPresenter.firstDrawing(frame(1, render), use: .turned(1), last: &last), render)
        XCTAssertNil(VrPresenter.firstDrawing(frame(1, render), use: .turned(1), last: &last))
        XCTAssertNil(VrPresenter.firstDrawing(frame(2, render), use: .held(1), last: &last))
        XCTAssertNil(VrPresenter.firstDrawing(frame(2, render), use: .turned(1), last: &last), "not its first drawing")
        XCTAssertEqual(VrPresenter.firstDrawing(frame(3, render), use: .turned(0.5), last: &last), render)
        XCTAssertNil(VrPresenter.firstDrawing(frame(4, nil), use: .turned(1), last: &last))
        XCTAssertNil(VrPresenter.firstDrawing(nil, use: .room, last: &last))
    }
}
#endif
