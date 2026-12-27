// The Vision Pro's picture without a Vision Pro: each view drawn offscreen and read back, held to where
// the thing it shows stands in the room.

#if os(macOS)
import Metal
import simd
import XCTest
@testable import PunktfunkKit

final class VrSpaceRendererTests: XCTestCase {
    /// One view's picture and its depth, row by row.
    struct Picture {
        let width, height: Int
        let colour: [SIMD4<Float>]
        let depth: [Float]

        /// The pixel under `uv`, and that pixel's middle.
        func pixel(_ uv: SIMD2<Float>) -> (i: Int, uv: SIMD2<Float>) {
            let x = min(Int(uv.x * Float(width)), width - 1), y = min(Int(uv.y * Float(height)), height - 1)
            return (y * width + x, SIMD2((Float(x) + 0.5) / Float(width), (Float(y) + 0.5) / Float(height)))
        }
    }

    private static let read = "return float4(tex.sample(s, float2(x, uv.y)).rgb, cover * e.origin.w);"
    private static let light = "o.colour = float4(lightOf(seen), 1.0);"

    /// A renderer into full floats. `reads` tells where the frame is read instead of what is there, and
    /// `codes` leaves the Display P3 codes as they are.
    static func renderer(reads: Bool = false, codes: Bool = false) throws -> VrSpaceRenderer {
        var shader = VrSpaceRenderer.shaderSource
        for (on, line, with) in [(reads, read, "return float4(x, uv.y, 0.0, 1.0);"), (reads || codes, light, "o.colour = float4(seen, 1.0);")] {
            XCTAssertEqual(shader.components(separatedBy: line).count, 2, line)
            if on { shader = shader.replacingOccurrences(of: line, with: with) }
        }
        return try XCTUnwrap(VrSpaceRenderer(colour: .rgba32Float, shader: shader), "no Metal device")
    }

    static func texture(_ device: MTLDevice, _ format: MTLPixelFormat, _ w: Int, _ h: Int, slices: Int = 1) throws -> MTLTexture {
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: format, width: w, height: h, mipmapped: false)
        (d.usage, d.storageMode) = ([.renderTarget, .shaderRead], .private)
        if slices > 1 { (d.textureType, d.arrayLength) = (.type2DArray, slices) }
        return try XCTUnwrap(device.makeTexture(descriptor: d))
    }

    private static func bytes<T>(_ texture: MTLTexture, _ cb: MTLCommandBuffer, slice: Int, of: T.Type) throws -> () -> [T] {
        let row = texture.width * MemoryLayout<T>.stride, n = texture.width * texture.height
        let buffer = try XCTUnwrap(cb.device.makeBuffer(length: row * texture.height, options: .storageModeShared))
        let blit = try XCTUnwrap(cb.makeBlitCommandEncoder())
        blit.copy(from: texture, sourceSlice: slice, sourceLevel: 0, sourceOrigin: MTLOrigin(),
                  sourceSize: MTLSize(width: texture.width, height: texture.height, depth: 1),
                  to: buffer, destinationOffset: 0, destinationBytesPerRow: row, destinationBytesPerImage: row * texture.height)
        blit.endEncoding()
        return { Array(UnsafeBufferPointer(start: buffer.contents().bindMemory(to: T.self, capacity: n), count: n)) }
    }

    /// Draws with `encode` into textures of `size` and reads one slice back.
    static func draw(_ r: VrSpaceRenderer, size: (Int, Int), slices: Int = 1, slice: Int = 0,
                     _ encode: (MTLCommandBuffer, MTLTexture, MTLTexture) -> Void) throws -> Picture {
        let colour = try texture(r.device, .rgba32Float, size.0, size.1, slices: slices)
        let depth = try texture(r.device, .depth32Float, size.0, size.1, slices: slices)
        let cb = try XCTUnwrap(r.queue.makeCommandBuffer())
        encode(cb, colour, depth)
        let colours = try bytes(colour, cb, slice: slice, of: SIMD4<Float>.self)
        let depths = try bytes(depth, cb, slice: slice, of: Float.self)
        cb.commit()
        cb.waitUntilCompleted()
        XCTAssertNil(cb.error)
        return Picture(width: size.0, height: size.1, colour: colours(), depth: depths())
    }

    static func port(_ x: Int, _ w: Int, _ h: Int) -> MTLViewport {
        MTLViewport(originX: Double(x), originY: 0, width: Double(w), height: Double(h), znear: 0, zfar: 1)
    }

    /// One view alone in its textures. The frame it shows was drawn for its own stream eye.
    static func draw(_ r: VrSpaceRenderer, _ view: VrEyeView, _ scene: VrSpaceRenderer.Scene, size: (Int, Int) = (400, 400),
                     map: MTLRasterizationRateMap? = nil) throws -> Picture {
        let physical = map?.physicalSize(layer: 0), screen = map?.screenSize ?? MTLSize(width: size.0, height: size.1, depth: 1)
        return try draw(r, size: (physical?.width ?? size.0, physical?.height ?? size.1)) { cb, colour, depth in
            r.encode(cb, into: .init(colour: colour, depth: depth, viewport: port(0, screen.width, screen.height), rateMap: map),
                     view: view, tangents: view.streamTangents, scene: scene)
        }
    }

    private static let head = VrView(position: SIMD3(0.3, 1.6, -0.2), orientation: VrEyeView.turn(-12, SIMD3(1, 0.4, 0)))
    private static let views = [VrEyeView.left, .right, .canted]
    private let grid = (1..<20).flatMap { x in (1..<20).map { SIMD2(Float(x), Float($0)) / 20 } }

    private func room(_ head: VrView = head) -> VrSpaceRenderer.Scene { .init(head: head, room: VrPresenter.roomCentre(under: head.position)) }

    // MARK: The frame

    /// Every view reads the frame where `frameUV` says, flat or shaped, straight or turned.
    func testAViewReadsTheFrameWhereTheSumsDo() throws {
        let r = try Self.renderer(reads: true)
        for view in Self.views {
            for (turn, k) in [(0, VrShape.flat), (10, VrShape.flat), (0, VrFrameShapes.preferred), (-15, SIMD2(0.487, 0.565))] {
                let now = VrEyeView.turn(Float(turn), SIMD3(0.1, 1, 0)), m = VrReprojection.toFrame(render: VrView.origin.orientation, now: now)
                var scene = room(VrView(position: Self.head.position, orientation: now))
                scene.frame = VrFrameDraw(texture: r.texture(ofCard: 0), toFrame: m, weight: 1, shape: k)
                let px = try Self.draw(r, view, scene)
                var checked = 0
                for uv in grid {
                    let (i, uv) = px.pixel(uv)
                    guard let want = VrReprojection.frameUV(uv, view: view, tangents: view.streamTangents, toFrame: m, shape: k),
                          want.min() > 0.01, want.max() < 0.99 else { continue }
                    let got = SIMD2(px.colour[i].x * 2 - Float(view.side), px.colour[i].y)
                    XCTAssertLessThan(simd_reduce_max(abs(got - want)), 2e-5, "\(uv) turned \(turn)")
                    checked += 1
                }
                XCTAssertGreaterThan(checked, 200)
            }
        }
    }

    /// The waiting room and over it a frame as the host sends it to `view`'s stream eye, `k` its shape.
    /// `picture` tells the colour at a tangent.
    private func sent(_ r: VrSpaceRenderer, _ view: VrEyeView, _ k: SIMD2<Float>, eye: Int, toFrame: simd_float3x3 = matrix_identity_float3x3,
                      head: VrView = head, _ picture: (SIMD2<Float>) -> SIMD3<Float>) throws -> VrSpaceRenderer.Scene {
        let window = VrShape.window(view.streamTangents, k)
        let planes = try VrPresenterTests.frame(r.device, eye: eye) { _, u, v in
            picture(VrShape.unsqueeze(window.lowHalf + SIMD2(u, v) * window.highHalf, k))
        }
        var scene = room(head)
        scene.frame = VrFrameDraw(texture: try XCTUnwrap(r.convert(.planar(planes))), toFrame: toFrame, weight: 1, shape: k)
        return scene
    }

    /// Flat or shaped, a frame shows the same picture: at each pixel what lies in that pixel's direction.
    func testAShapedFrameShowsWhatAFlatOneDoes() throws {
        let r = try Self.renderer(codes: true)
        // Greys, so the codes are the same in Display P3.
        let pictures: [(SIMD2<Float>) -> Float] = [{ 0.5 + 0.4 * sin($0.x * 12) }, { 0.5 + 0.4 * sin($0.y * 12) }]
        for view in Self.views {
            for k in [VrShape.flat, VrFrameShapes.preferred] {
                for picture in pictures {
                    let px = try Self.draw(r, view, sent(r, view, k, eye: 256) { SIMD3(repeating: picture($0)) })
                    for uv in grid {
                        let (i, uv) = px.pixel(uv), ray = view.ray(uv), want = picture(SIMD2(ray.x, -ray.y) / -ray.z)
                        XCTAssertEqual(px.colour[i].x, want, accuracy: 0.01, "\(uv) \(k)")
                    }
                }
            }
        }
    }

    /// The host drew the frame for the eyes it was told of. A view that has changed since reads it there.
    func testAFrameKeepsTheEyeItWasDrawnFor() throws {
        let r = try Self.renderer(reads: true), told = VrEyeView.left.tangents, now = VrEyeView(tangents: told * 0.8, offset: VrEyeView.left.offset)
        var scene = room()
        scene.frame = VrFrameDraw(texture: r.texture(ofCard: 0), toFrame: matrix_identity_float3x3, weight: 1)
        let px = try Self.draw(r, size: (100, 100)) { cb, colour, depth in
            r.encode(cb, into: .init(colour: colour, depth: depth, viewport: Self.port(0, 100, 100)), view: now, tangents: told, scene: scene)
        }
        for uv in grid {
            let (i, uv) = px.pixel(uv), want = try XCTUnwrap(VrReprojection.frameUV(uv, view: now, tangents: told, toFrame: matrix_identity_float3x3))
            XCTAssertLessThan(simd_reduce_max(abs(SIMD2(px.colour[i].x * 2, px.colour[i].y) - want)), 2e-5)
        }
    }

    /// Under a rate map each pixel of the texture shows the place the map gives it.
    func testARateMapMovesNothing() throws {
        let r = try Self.renderer(reads: true), samples = 9
        guard r.device.supportsRasterizationRateMap(layerCount: 1) else { throw XCTSkip("no rate maps") }
        let rates = (0..<samples).map { Float(1 - 0.75 * abs(Double($0) - 4) / 4) }
        let layer = MTLRasterizationRateLayerDescriptor(horizontal: rates, vertical: rates)
        let map = try XCTUnwrap(r.device.makeRasterizationRateMap(
            descriptor: MTLRasterizationRateMapDescriptor(screenSize: MTLSize(width: 800, height: 800, depth: 0), layer: layer)))
        let view = VrEyeView.canted
        var scene = room()
        scene.frame = VrFrameDraw(texture: r.texture(ofCard: 0), toFrame: matrix_identity_float3x3, weight: 1)
        let px = try Self.draw(r, view, scene, map: map)
        XCTAssertLessThan(px.width, 700, "the map thins the rim out")
        for uv in grid {
            let x = Int(uv.x * Float(px.width)), y = Int(uv.y * Float(px.height))
            let at = map.screenCoordinates(physicalCoordinates: MTLCoordinate2D(x: Float(x) + 0.5, y: Float(y) + 0.5), layer: 0)
            guard let want = VrReprojection.frameUV(SIMD2(at.x, at.y) / 800, view: view, tangents: view.streamTangents, toFrame: matrix_identity_float3x3),
                  want.min() > 0.01, want.max() < 0.99 else { continue }
            let got = px.colour[y * px.width + x]
            XCTAssertLessThan(simd_reduce_max(abs(SIMD2(got.x * 2, got.y) - want)) * 800, 0.1, "\(uv)")
        }
    }

    /// The compositor gets linear Display P3, whatever codes the frame came in.
    func testSrgbRedIsItsLightInDisplayP3() throws {
        let r = try Self.renderer()
        for (srgb, want) in [(SIMD3<Float>(1, 0, 0), SIMD3<Float>(0.8225, 0.0332, 0.0171)), (SIMD3(1, 1, 1), SIMD3(1, 1, 1)),
                             (SIMD3(repeating: 128 / 255), SIMD3(repeating: 0.2159))] {
            let planes = try VrPresenterTests.frame(r.device, eye: 16) { _, _, _ in srgb }
            var scene = room()
            scene.frame = VrFrameDraw(texture: try XCTUnwrap(r.convert(.planar(planes))), toFrame: matrix_identity_float3x3, weight: 1)
            let px = try Self.draw(r, .left, scene, size: (64, 64)), got = px.colour[32 * 64 + 32]
            XCTAssertLessThan(simd_reduce_max(abs(SIMD3(got.x, got.y, got.z) - want)), 0.002, "\(srgb)")
            XCTAssertEqual(got.w, 1)
        }
    }

    /// A target with sRGB's curve encodes the light itself, so it holds Display P3 codes.
    func testATargetWithSrgbsCurveEncodesTheLight() throws {
        let format = MTLPixelFormat.bgra8Unorm_srgb, r = try XCTUnwrap(VrSpaceRenderer(colour: format), "no Metal device")
        let colour = try Self.texture(r.device, format, 64, 64), depth = try Self.texture(r.device, .depth32Float, 64, 64)
        for (srgb, want) in [(SIMD3<Float>(1, 0, 0), SIMD4<Float>(35, 51, 234, 255)), (SIMD3(repeating: 128 / 255), SIMD4(128, 128, 128, 255))] {
            var scene = room()
            let planes = try VrPresenterTests.frame(r.device, eye: 16) { _, _, _ in srgb }
            scene.frame = VrFrameDraw(texture: try XCTUnwrap(r.convert(.planar(planes))), toFrame: matrix_identity_float3x3, weight: 1)
            let cb = try XCTUnwrap(r.queue.makeCommandBuffer())
            r.encode(cb, into: .init(colour: colour, depth: depth, viewport: Self.port(0, 64, 64)), view: .left,
                     tangents: VrEyeView.left.tangents, scene: scene)
            let bytes = try Self.bytes(colour, cb, slice: 0, of: SIMD4<UInt8>.self)
            cb.commit()
            cb.waitUntilCompleted()
            XCTAssertLessThan(simd_reduce_max(abs(SIMD4<Float>(bytes()[32 * 64 + 32]) - want)), 1.5, "blue, green, red of \(srgb)")
        }
    }

    /// Half a frame is half the frame's codes and half the room's.
    func testAFrameFadesOverTheRoom() throws {
        let r = try Self.renderer(codes: true), bare = try Self.draw(r, .left, room())
        let texture = try XCTUnwrap(r.convert(.planar(VrPresenterTests.frame(r.device, eye: 16) { _, _, _ in SIMD3(0.8, 0.8, 0.8) })))
        for weight in [Float(0), 0.3, 1] {
            var scene = room()
            scene.frame = VrFrameDraw(texture: texture, toFrame: matrix_identity_float3x3, weight: weight)
            let px = try Self.draw(r, .left, scene)
            for uv in grid {
                let (i, _) = px.pixel(uv)
                XCTAssertLessThan(simd_reduce_max(abs(px.colour[i] - mix(bare.colour[i], SIMD4(0.8, 0.8, 0.8, 1), t: weight))), 0.002)
                let depth = weight > 0.5 ? VrEyeView.left.depth(z: -VrSpaceRenderer.farM) : bare.depth[i]
                XCTAssertEqual(px.depth[i], depth, accuracy: depth * 1e-3)
            }
        }
    }

    // MARK: What stands in the room

    /// The waiting room as `VrShader.scene`'s `room` draws it, and how far its floor is along the ray.
    private static func room(_ o: SIMD3<Float>, _ d: SIMD3<Float>, _ centre: SIMD3<Float>) -> (code: SIMD3<Float>, floor: Float?) {
        func smooth(_ a: Float, _ b: Float, _ x: Float) -> Float {
            let t = simd_clamp((x - a) / (b - a), 0, 1)
            return t * t * (3 - 2 * t)
        }
        let sky = simd_mix(SIMD3(0.16, 0.17, 0.19), SIMD3(0.05, 0.055, 0.07), SIMD3(repeating: smooth(0, 0.5, d.y)))
            + SIMD3(0.03, 0.03, 0.028) * exp(-abs(d.y) * 30)
        guard d.y <= -1e-4 else { return (sky, nil) }
        let t = -o.y / d.y, p = SIMD2(o.x + t * d.x - centre.x, o.z + t * d.z - centre.z)
        let near = min(abs(p.x - p.x.rounded()), abs(p.y - p.y.rounded())), soft = t * 0.002
        let line = (1 - smooth(0.01, 0.01 + soft, near)) * simd_clamp(1 - soft * 25, 0, 1)
        let floor = SIMD3<Float>(0.09, 0.09, 0.095) + SIMD3(0.05, 0.047, 0.043) * exp(-simd_dot(p, p) / 8) + SIMD3(0.055, 0.06, 0.07) * line
        return (simd_mix(floor, sky, SIMD3(repeating: 1 - exp(-t * 0.08))), t)
    }

    func testEachViewSeesTheWaitingRoomFromItsPlace() throws {
        let r = try Self.renderer(codes: true), head = Self.head
        for view in Self.views {
            let px = try Self.draw(r, view, room())
            var floors = 0
            for uv in grid {
                let (i, uv) = px.pixel(uv), inView = VrReprojection.ray(uv, tangents: view.tangents)
                let want = Self.room(head.position + head.orientation.act(view.offset), head.orientation.act(view.ray(uv)), SIMD3(0.3, 0, -0.2))
                XCTAssertLessThan(simd_reduce_max(abs(px.colour[i] - SIMD4(want.code, 1))), 2e-3, "\(uv)")
                let z = max(want.floor.map { $0 * inView.z } ?? -.infinity, -VrSpaceRenderer.farM)
                XCTAssertEqual(px.depth[i], view.depth(z: z), accuracy: view.depth(z: z) * 1e-3, "\(uv)")
                floors += want.floor == nil ? 0 : 1
            }
            XCTAssertTrue((50...grid.count - 50).contains(floors))
        }
    }

    /// The floor's depth is what the system's projection gives that point, the far plane at infinity or
    /// nearer than the sky. What lies beyond that plane gets its depth, 0.
    func testTheDepthIsTheProjectionsOwn() throws {
        let r = try Self.renderer(), head = VrView(position: SIMD3(0, 1.6, 0), orientation: VrView.origin.orientation)
        for far in [Double.infinity, 50] {
            let view = VrEyeView.spatial(VrEyeView.left.tangents, far: far), px = try Self.draw(r, view, room(head))
            for uv in grid {
                let (i, uv) = px.pixel(uv), ray = view.ray(uv), sky = VrSpaceRenderer.farM / -ray.z
                let along = ray.y < 0 ? min(1.6 / -ray.y, sky) : sky
                let clip = view.projection * SIMD4(along * ray, 1), want = max(clip.z / clip.w, 0)
                XCTAssertEqual(px.depth[i], want, accuracy: want * 1e-3 + 1e-6, "\(uv) far \(far)")
            }
        }
    }

    /// Where a point of the room lies in the view, and its depth there, by the system's own matrices.
    private func place(_ p: SIMD3<Float>, _ view: VrEyeView, _ head: VrView) -> (uv: SIMD2<Float>, depth: Float) {
        let inHead = head.orientation.inverse.act(p - head.position), v = view.toHead.inverse * SIMD4(inHead, 1)
        return (view.place(ofHead: inHead), view.depth(z: v.z))
    }

    /// Each point of the card and of the room screen shows where that point stands in the room, at its depth,
    /// over a frame and in its place in the order.
    func testTheCardAndTheRoomScreenStandInTheRoom() throws {
        let r = try Self.renderer(codes: true), head = VrView(position: SIMD3(0.3, 1.6, -0.2), orientation: VrEyeView.turn(8, SIMD3(0, 1, 0)))
        // Each point's place as its colour: across in red, down in green.
        let ramp = { (u: Float, v: Float) in SIMD4(u, v, 0.5, 1) }
        try VrPresenterTests.fill(r.texture(ofCard: 1), ramp)
        let blank = try VrPresenterTests.frame(r.device, eye: 16) { _, _, _ in .zero }
        let codes = try XCTUnwrap(r.device.makeTexture(descriptor: .texture2DDescriptor(
            pixelFormat: .bgra8Unorm, width: 512, height: 256, mipmapped: false)))
        try VrPresenterTests.fill(codes, ramp)
        let picture = VrRoomScreenPicture(texture: codes, pipeline: try XCTUnwrap(r.convertRoomScreen(.planar(blank))).pipeline)
        let game = try XCTUnwrap(r.convert(.planar(VrPresenterTests.frame(r.device, eye: 16) { _, _, _ in SIMD3(0.8, 0.8, 0.8) })))
        // Placed for another head, so that nothing is straight ahead.
        let stood = VrView(position: SIMD3(0.1, 1.5, 0.1), orientation: VrEyeView.turn(-6, SIMD3(0, 1, 0)))
        let card = VrCardPlace(for: stood, last: nil), screen = VrRoomScreenPlace(for: stood, last: nil)
        let up = SIMD3<Float>(0, 1, 0), right = simd_normalize(simd_cross(screen.ahead, up))
        let half = VrRoomScreen.distance * tan(Float.pi / 6), cardUp = simd_normalize(simd_cross(right, card.centre - stood.position))
        let cardHalf = VrCardPlace.distance * tan(18 * Float.pi / 180)
        func onScreen(_ a: Float, _ b: Float) -> SIMD3<Float> { screen.centre + a * half * right + b * half / 2 * up }
        func onCard(_ a: Float, _ b: Float) -> SIMD3<Float> { card.centre + a * cardHalf * right + b * cardHalf * 9 / 16 * cardUp }
        for view in Self.views {
            func check(_ px: Picture, _ at: (Float, Float) -> SIMD3<Float>, _ what: String) {
                var checked = 0
                for a in stride(from: Float(-0.9), through: 0.9, by: 0.15) {
                    for b in stride(from: Float(-0.9), through: 0.9, by: 0.15) {
                        let (uv, depth) = place(at(a, b), view, head)
                        guard uv.min() > 0, uv.max() < 1 else { continue }
                        let got = px.colour[px.pixel(uv).i], want = SIMD2(a + 1, 1 - b) / 2
                        // A pixel of 400 is under 1/80 of the screen and of the card.
                        XCTAssertLessThan(simd_reduce_max(abs(SIMD2(got.x, got.y) - want)), 0.013, "\(what) \(a) \(b)")
                        XCTAssertEqual(px.depth[px.pixel(uv).i], depth, accuracy: depth * 0.01, "\(what) \(a) \(b)")
                        checked += 1
                    }
                }
                XCTAssertGreaterThan(checked, 60, what)
            }
            var scene = room(head)
            scene.card = VrCardDraw(number: 1, place: card, weight: 1)
            check(try Self.draw(r, view, scene), onCard, "the card in the empty room")
            scene.frame = VrFrameDraw(texture: game, toFrame: matrix_identity_float3x3, weight: 1)
            let under = try Self.draw(r, view, scene), middle = under.pixel(place(card.centre, view, head).uv).i
            XCTAssertLessThan(abs(under.colour[middle].x - 0.8), 0.002, "a card under the game is gone")
            XCTAssertEqual(under.depth[middle], view.depth(z: -VrSpaceRenderer.farM), accuracy: 1e-5)
            scene.screen = VrRoomScreenDraw(picture: picture, place: screen, weight: 1)
            let shown = try Self.draw(r, view, scene)
            check(shown, onScreen, "the screen over a game")
            XCTAssertLessThan(abs(shown.colour[shown.pixel(SIMD2(0.5, 0.03)).i].x - 0.8 * VrRoomScreen.behind), 0.002, "the rest is dimmed")
            scene.card = VrCardDraw(number: 1, place: card, weight: 1, overGame: true)
            check(try Self.draw(r, view, scene), onCard, "the card over it all")
        }
    }

    /// Views in slices of one texture, and side by side in one, come out as views in textures of their own.
    func testTheLayoutOfTheTexturesChangesNoPicture() throws {
        let r = try Self.renderer(), scene = room(), size = (120, 100)
        let alone = try [VrEyeView.left, .right].map { try Self.draw(r, $0, scene, size: size) }
        XCTAssertNotEqual(alone[0].colour, alone[1].colour)
        for slice in 0...1 {
            let px = try Self.draw(r, size: size, slices: 2, slice: slice) { cb, colour, depth in
                for (i, view) in [VrEyeView.left, .right].enumerated() {
                    r.encode(cb, into: .init(colour: colour, depth: depth, slice: i, viewport: Self.port(0, 120, 100)),
                             view: view, tangents: view.streamTangents, scene: scene)
                }
            }
            XCTAssertEqual(px.colour, alone[slice].colour)
            XCTAssertEqual(px.depth, alone[slice].depth)
        }
        let both = try Self.draw(r, size: (240, 100)) { cb, colour, depth in
            for (i, view) in [VrEyeView.left, .right].enumerated() {
                r.encode(cb, into: .init(colour: colour, depth: depth, viewport: Self.port(i * 120, 120, 100), clears: i == 0),
                         view: view, tangents: view.streamTangents, scene: scene)
            }
        }
        for y in 0..<100 {
            for eye in 0...1 {
                let row = (y * 240 + eye * 120)..<(y * 240 + eye * 120 + 120), own = (y * 120)..<(y * 120 + 120)
                XCTAssertLessThan(zip(both.colour[row], alone[eye].colour[own]).map { simd_reduce_max(abs($0 - $1)) }.max()!, 1e-4)
                XCTAssertLessThan(zip(both.depth[row], alone[eye].depth[own]).map { abs($0 - $1) }.max()!, 1e-5)
            }
        }
    }

    func testTheUniformsAndTheProductsFormatsFitTheShader() throws {
        XCTAssertEqual(MemoryLayout<VrSpaceUniform>.stride, 80)
        XCTAssertNotNil(VrSpaceRenderer(), "the presenter's own formats")
        XCTAssertNotNil(VrPanel(display: CGColorSpace(name: CGColorSpace.displayP3)!), "its codes are sRGB's curve")
    }

    // MARK: Pictures to look at

    /// `PUNKTFUNK_VR_PNG_DIR=<dir>` writes what a view shows.
    func testWritesWhatAViewShowsAsPNGs() throws {
        let dir = try VrPresenterTests.pngDir(), r = try Self.renderer(codes: true), size = (1200, 1025)
        func save(_ px: Picture, _ name: String) throws {
            try VrPresenterTests.png(px.colour.map { SIMD3($0.x, $0.y, $0.z) }, size: (px.width, px.height),
                                     to: dir.appendingPathComponent("space-\(name).png"))
        }
        let standing = VrView.standing, still = VrView.origin.orientation
        try save(Self.draw(r, .left, room(standing), size: size), "1-waiting-room")
        /// The numbered grid as the host sends it to `view`'s stream eye.
        func grid(_ view: VrEyeView, _ k: SIMD2<Float> = VrShape.flat, toFrame: simd_float3x3 = matrix_identity_float3x3) throws -> VrSpaceRenderer.Scene {
            try sent(r, view, k, eye: 1400, toFrame: toFrame, head: standing, Self.numbered)
        }
        try save(Self.draw(r, .left, grid(.left), size: size), "2-grid-straight")
        try save(Self.draw(r, .left, grid(.left, toFrame: VrReprojection.toFrame(render: still, now: VrEyeView.turn(-10, SIMD3(0, 1, 0)))), size: size), "3-grid-head-turned-10-right")
        try save(Self.draw(r, .left, grid(.left, VrFrameShapes.preferred), size: size), "4-grid-shape-0.8")
        try save(Self.draw(r, .canted, grid(.canted), size: size), "5-grid-view-turned-5-outward")

        var scene = try grid(.left)
        let desk = try VrPresenterTests.frame(r.device, eye: 1024) { eye, u, v in
            let at = SIMD2((Float(eye) + u) * 16, v * 8), edge = simd_reduce_min(abs(at - at.rounded(.toNearestOrAwayFromZero)))
            return edge < 0.03 ? SIMD3(1, 1, 1) : SIMD3(0.15, 0.35, 0.55 + 0.3 * v)
        }
        scene.screen = VrRoomScreenDraw(picture: try XCTUnwrap(r.convertRoomScreen(.planar(desk))),
                                        place: VrRoomScreenPlace(for: standing, last: nil), weight: 1)
        try save(Self.draw(r, .left, scene, size: size), "6-room-screen-over-the-grid")
        scene = room(standing)
        let words = VrWords(headline: "Waiting for the host", body: "The picture comes back by itself once the host answers again.")
        scene.card = VrCardDraw(number: r.write(words), place: VrCardPlace(for: standing, last: nil), weight: 1)
        let card = try Self.draw(r, .left, scene, size: size)
        try save(card, "7-card")
        // Depth as the compositor gets it: metres ahead, white at 1 m, black at 20 m and beyond.
        let metres = card.depth.map { 0.1 / $0 }
        try VrPresenterTests.png(metres.map { SIMD3(repeating: 1 - log($0) / log(20)) }, size: size, to: dir.appendingPathComponent("space-8-card-depth.png"))
    }

    /// A grid every quarter of a tangent with each cell's number, the column from the middle and then the row,
    /// in digits of 3 by 5 dots.
    private static func numbered(_ x: SIMD2<Float>) -> SIMD3<Float> {
        let cell = (x * 4).rounded(.down), at = x * 4 - cell
        if min(abs(x.x), abs(x.y)) < 0.005 { return SIMD3(0.9, 0.3, 0.2) }
        if min(at.min(), 1 - at.max()) < 0.02 { return SIMD3(0.6, 0.6, 0.6) }
        let font: [[Int]] = [[7, 5, 5, 5, 7], [2, 6, 2, 2, 7], [7, 1, 7, 4, 7], [7, 1, 7, 1, 7], [5, 5, 7, 1, 1],
                             [7, 4, 7, 1, 7], [7, 4, 7, 5, 7], [7, 1, 1, 1, 1], [7, 5, 7, 5, 7], [7, 5, 7, 1, 7]]
        let dot = (at - SIMD2(0.2, 0.3)) / 0.08, column = Int(dot.x.rounded(.down)), row = Int(dot.y.rounded(.down))
        let ground = SIMD3<Float>(0.12, 0.14, 0.2)
        guard (0..<7).contains(column), (0..<5).contains(row), column != 3 else { return ground }
        let digit = Int(abs(column < 3 ? cell.x : cell.y)) % 10
        return font[digit][row] >> (2 - column % 4) & 1 == 1 ? SIMD3(0.9, 0.9, 0.9) : ground
    }
}

private func mix(_ a: SIMD4<Float>, _ b: SIMD4<Float>, t: Float) -> SIMD4<Float> { a + (b - a) * t }
#endif
