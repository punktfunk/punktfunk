// The room screen without a headset: where it stands and when it moves, what the lens shader draws
// of it, its colours beside a flat stream's, and what a stream pays that has none.

#if os(macOS)
import CoreVideo
import Metal
import QuartzCore
import os
import simd
import XCTest
@testable import PunktfunkKit

final class VrRoomScreenTests: XCTestCase {
    private func yaw(_ deg: Float) -> simd_quatf { simd_quatf(angle: deg * .pi / 180, axis: SIMD3(0, 1, 0)) }
    private func pitch(_ deg: Float) -> simd_quatf { simd_quatf(angle: deg * .pi / 180, axis: SIMD3(1, 0, 0)) }
    private func roll(_ deg: Float) -> simd_quatf { simd_quatf(angle: deg * .pi / 180, axis: SIMD3(0, 0, 1)) }
    private func head(_ q: simd_quatf, at p: SIMD3<Float> = VrView.standing.position) -> VrView {
        VrView(position: p, orientation: q)
    }
    /// Half the screen's width in metres: 60° at 2.5 m.
    private let half: Float = 2.5 * tan(30 * .pi / 180)

    // MARK: Where it stands

    /// A rule refreshed at 100 Hz over made-up times.
    private struct Rig {
        var rule = VrRoomScreenRule()
        var time = 100.0
        var state = VrRoomScreenState.shown
        var hasPicture = true
        var places = 0
        var generation: UInt64? = 1

        /// As `VrPresenter.setRoomScreen(.hidden)` has it.
        mutating func hide() { (state, hasPicture, places) = (.hidden, false, places + 1) }

        @discardableResult
        mutating func run(_ seconds: Double, _ view: VrView) -> (place: VrRoomScreenPlace, weight: Float)? {
            var last: (place: VrRoomScreenPlace, weight: Float)?
            for _ in 0..<Int((seconds * 100).rounded()) {
                time += 0.01
                last = rule.refresh(state, hasPicture: hasPicture, places: places, view: view, generation: generation, at: time)
            }
            return last
        }
    }

    /// The screen `rig` now shows stands 2.5 m ahead of `view`'s eyes, at their height.
    private func assertAhead(_ now: (place: VrRoomScreenPlace, weight: Float)?, _ position: SIMD3<Float>, yaw deg: Float,
                             _ why: String = "", line: UInt = #line) {
        guard let now else { return XCTFail("no screen \(why)", line: line) }
        let want = position + 2.5 * yaw(deg).act(SIMD3<Float>(0, 0, -1))
        XCTAssertLessThan(simd_distance(now.place.centre, want), 1e-3, "\(now.place.centre) \(why)", line: line)
        XCTAssertEqual(now.weight, 1, why, line: line)
    }

    func testItStandsAheadAtEyeHeightWhateverTheHeadLookedAt() {
        for up in [Float(0), 60, -60] {
            var rig = Rig()
            assertAhead(rig.run(0.5, head(yaw(30) * pitch(up) * roll(10))), VrView.standing.position, yaw: 30, "\(up)°")
        }
    }

    /// The card goes after its reader; the screen does not.
    func testItStaysWhileTheHeadTurnsAndWalks() {
        var rig = Rig()
        rig.run(0.5, head(yaw(0)))
        rig.run(5, head(yaw(90)))
        // 3 m aside at 2 m/s.
        for i in 0...150 { rig.run(0.01, head(yaw(90), at: VrView.standing.position + SIMD3(Float(i) * 0.02, 0, 0))) }
        assertAhead(rig.run(5, head(yaw(180), at: SIMD3(3, 1.6, 0))), VrView.standing.position, yaw: 0)
    }

    /// Poses in other axes: the screen moves with the first of them, at full weight.
    func testANewTrackingGenerationMovesItAtOnce() {
        for there in [head(yaw(20)), head(yaw(0), at: SIMD3(0.3, 1.6, 0))] {
            var rig = Rig()
            rig.run(0.5, head(yaw(0)))
            rig.generation = 2
            assertAhead(rig.run(0.01, there), there.position, yaw: there == head(yaw(20)) ? 20 : 0)
        }
    }

    /// The first pose after a picture that came before any.
    func testTheFirstPosePlacesIt() {
        var rig = Rig()
        rig.generation = nil
        rig.run(0.5, .origin)
        rig.generation = 1
        assertAhead(rig.run(0.01, head(yaw(50))), VrView.standing.position, yaw: 50)
    }

    /// The tracker also starts a generation when it corrects itself by 2° or 3 cm, in the same axes.
    /// A fast turn or step within a generation is the head's own.
    func testACorrectionOrAFastTurnMovesNothing() {
        for (next, view) in [(UInt64(2), head(yaw(5), at: SIMD3(0.05, 1.6, 0.05))), (1, head(yaw(20), at: SIMD3(0.1, 1.6, 0)))] {
            var rig = Rig()
            rig.run(0.5, head(yaw(0)))
            rig.generation = next
            assertAhead(rig.run(1, view), VrView.standing.position, yaw: 0, "generation \(next)")
        }
    }

    /// Both sides of each limit. Past 0.2 m, whichever way, a new generation puts the screen ahead of the
    /// head again. Within a generation only a move in height counts, the floor's, and takes the screen
    /// along with its direction kept. 15° counts only into a new generation.
    func testTheLimitsOfAJump() {
        let from = VrView.standing.position
        for way in [SIMD3<Float>(1, 0, 0), SIMD3(0, -1, 0), SIMD3(0, 1, 0), SIMD3(0, 0, 1)] {
            for generation in [UInt64(1), 2] {
                for (m, past) in [(Float(0.19), false), (0.21, true)] {
                    let moves = past && (generation == 2 || way.y != 0)
                    var rig = Rig()
                    rig.run(0.5, head(yaw(0)))
                    rig.generation = generation
                    assertAhead(rig.run(0.01, head(yaw(10), at: from + m * way)), moves ? from + m * way : from,
                                yaw: moves && generation == 2 ? 10 : 0, "\(m) m along \(way), generation \(generation)")
                }
            }
        }
        for (deg, generation, moves) in [(Float(14), UInt64(2), false), (16, 2, true), (-14, 2, false), (-16, 2, true), (60, 1, false)] {
            var rig = Rig()
            rig.run(0.5, head(yaw(0)))
            rig.generation = generation
            assertAhead(rig.run(0.01, head(yaw(deg))), from, yaw: moves ? deg : 0, "\(deg)°, generation \(generation)")
        }
    }

    /// Without poses the presenter keeps its last view. The first pose after such a gap is in a new
    /// generation, whether or not the axes moved, so a turn of over 15° meanwhile moves the screen.
    func testATurnWhileTrackingWasLostMovesIt() {
        var rig = Rig()
        rig.run(0.5, head(yaw(0)))
        assertAhead(rig.run(0.6, head(yaw(0))), VrView.standing.position, yaw: 0, "no poses")
        rig.generation = 2
        assertAhead(rig.run(0.01, head(yaw(20))), VrView.standing.position, yaw: 20)
    }

    /// The core moves the floor by 0.25 m or more under a player who has stood up, and starts no
    /// generation for it. The screen stays where it is in the real room, whatever the player looks at.
    func testAMoveOfTheFloorTakesItAlong() {
        var rig = Rig()
        rig.run(0.5, head(yaw(0)))
        for i in 0...40 { rig.run(0.01, head(yaw(Float(i)), at: SIMD3(0, 1.6 + Float(i) * 0.01, 0))) }
        assertAhead(rig.run(1, head(yaw(40), at: SIMD3(0, 2, 0))), SIMD3(0, 1.6, 0), yaw: 0, "standing")
        // The head's own step to the side in that refresh is not the floor's.
        assertAhead(rig.run(0.01, head(yaw(40), at: SIMD3(0.05, 1.6, 0))), SIMD3(0, 1.2, 0), yaw: 0, "the floor moved")
    }

    /// The display link stalls for 250 ms while the player walks and poses keep coming: the generation
    /// stays, and the head is 0.25 m further and 0.05 m lower at the next refresh.
    func testAStallWhileThePlayerWalksMovesNothing() {
        for way in [SIMD3<Float>(1, 0, 0), SIMD3(0, 0, -1)] {
            var rig = Rig(), walked = Float(0)
            rig.run(0.5, head(yaw(0)))
            for i in 0..<100 {
                let stall = i == 50 ? 0.24 : 0
                rig.time += stall
                walked += Float(0.01 + stall)
                let bob = SIMD3<Float>(0, i == 50 ? -0.05 : 0, 0)
                rig.run(0.01, head(yaw(0), at: VrView.standing.position + walked * way + bob))
            }
            assertAhead(rig.run(0.01, head(yaw(0), at: VrView.standing.position + walked * way)),
                        VrView.standing.position, yaw: 0, "\(way)")
        }
    }

    /// A refresh for an earlier moment changes no weight, whichever way the screen fades.
    func testTimeGoingBackChangesNothing() throws {
        for (state, seconds, weight) in [(VrRoomScreenState.shown, 0.02, Float(0.04)), (.faded, 0.51, 0.96)] {
            var rig = Rig()
            if state == .faded { rig.run(0.5, head(yaw(0))) }
            rig.state = state
            rig.run(state == .faded ? 0.01 : seconds, head(yaw(0)))
            rig.time -= 0.2
            XCTAssertEqual(try XCTUnwrap(rig.run(0.01, head(yaw(0)))).weight, weight, accuracy: 1e-3)
        }
    }

    /// Asked for a new place, it fades out where it was and in where the head looks by then. A faded
    /// screen stands there when it comes back, one that only faded where it was.
    func testItIsPlacedAgainWhenAsked() throws {
        var rig = Rig()
        rig.run(0.5, head(yaw(0)))
        rig.places += 1
        let leaving = try XCTUnwrap(rig.run(0.12, head(yaw(40))))
        XCTAssertEqual(leaving.weight, 0.52, accuracy: 0.01)
        XCTAssertEqual(leaving.place.ahead, SIMD3(0, 0, -1))
        assertAhead(rig.run(0.6, head(yaw(40))), VrView.standing.position, yaw: 40)

        rig.state = .faded
        XCTAssertEqual(rig.run(0.5, head(yaw(90)))?.weight, 0)
        rig.state = .shown
        assertAhead(rig.run(0.5, head(yaw(90))), VrView.standing.position, yaw: 40, "the dashboard closed")
        rig.state = .faded
        rig.run(0.5, head(yaw(90)))
        rig.places += 1
        rig.run(0.5, head(yaw(90)))
        rig.state = .shown
        assertAhead(rig.run(0.5, head(yaw(-70))), VrView.standing.position, yaw: -70, "placed while faded")
    }

    func testAHiddenScreenIsGoneAndTheNextOneIsNew() throws {
        var rig = Rig()
        rig.hasPicture = false
        XCTAssertNil(rig.run(1, head(yaw(0))), "nothing to show yet")
        rig.hasPicture = true
        XCTAssertEqual(try XCTUnwrap(rig.run(0.13, head(yaw(0)))).weight, 0.52, accuracy: 0.01)
        rig.run(0.5, head(yaw(0)))
        rig.hide()
        XCTAssertEqual(try XCTUnwrap(rig.run(0.12, head(yaw(0)))).weight, 0.52, accuracy: 0.01)
        XCTAssertNil(rig.run(0.2, head(yaw(0))))
        rig.state = .shown
        XCTAssertNil(rig.run(1, head(yaw(0))), "the last game's picture is not the next one's")
        rig.hasPicture = true
        assertAhead(rig.run(0.5, head(yaw(33))), VrView.standing.position, yaw: 33)
    }

    /// The next flat game comes before the last one's screen has faded out: that screen still goes away
    /// where it stood, and the next one stands where the head looks by then.
    func testAQuickNextGameGetsAPlaceOfItsOwn() throws {
        for between in [0.0, 0.05] {
            var rig = Rig()
            rig.run(0.5, head(yaw(0)))
            rig.hide()
            rig.run(between, head(yaw(20)))
            rig.state = .shown
            rig.run(between, head(yaw(40)))
            rig.hasPicture = true
            var weight = Float(1)
            for _ in 0..<60 {
                let now = try XCTUnwrap(rig.run(0.01, head(yaw(40))))
                if now.place.ahead == SIMD3(0, 0, -1) {
                    XCTAssertLessThan(now.weight, weight, "at the old place")
                    weight = now.weight
                }
            }
            assertAhead(rig.run(0.01, head(yaw(40))), VrView.standing.position, yaw: 40, "\(between) s between")
        }
    }

    // MARK: What the shader draws

    private func renderer(_ plain: Bool = true) throws -> VrRenderer {
        try XCTUnwrap(VrRenderer(optics: VrPresenterTests.optics, meshes: plain ? VrPresenterTests.plainMeshes : nil),
                      "no Metal device")
    }

    /// A picture whose pixels hold `rgb` at (0, 0) top left, in 16 bits and the codes of its curve.
    private func picture(_ device: MTLDevice, _ w: Int, _ h: Int, pq: Bool = false,
                         _ rgb: (Float, Float) -> SIMD3<Float>) throws -> ReadyImage {
        var planes = [[UInt16]](repeating: [UInt16](repeating: 0, count: w * h), count: 3)
        for y in 0..<h {
            for x in 0..<w {
                let c = rgb((Float(x) + 0.5) / Float(w), (Float(y) + 0.5) / Float(h))
                for p in 0..<3 { planes[p][y * w + x] = UInt16((min(max(c[p], 0), 1) * 65535).rounded()) }
            }
        }
        let t = try planes.map { px in
            let t = try XCTUnwrap(device.makeTexture(descriptor: .texture2DDescriptor(
                pixelFormat: .r16Unorm, width: w, height: h, mipmapped: false)))
            t.replace(region: MTLRegionMake2D(0, 0, w, h), mipmapLevel: 0, withBytes: px, bytesPerRow: w * 2)
            return t
        }
        let pass = CscUniform(r0: SIMD4(1, 0, 0, 0), r1: SIMD4(0, 1, 0, 0), r2: SIMD4(0, 0, 1, 0))
        return .planar(WaveletPlanes(y: t[0], cb: t[1], cr: t[2], csc: pass, pq: pq))
    }

    private func draw(_ r: VrRenderer, _ view: VrView, size: (Int, Int) = (1024, 512), white: Float = 1,
                      frame: VrFrameDraw? = nil, card: VrCardDraw? = nil, _ screen: VrRoomScreenDraw?) throws -> [SIMD3<Float>] {
        try VrPresenterTests.draw(r, view: view, room: .zero, size: size) { cb, target in
            r.encode(cb, into: target, view: view, room: .zero, white: white, frame: frame, card: card, screen: screen)
        }
    }

    func testTheUniformIsLaidOutAsTheShadersIs() {
        XCTAssertEqual(MemoryLayout<VrRoomScreenUniform>.offset(of: \.look), 48)
        XCTAssertEqual(MemoryLayout<VrRoomScreenUniform>.stride, 64)
    }

    /// Red is the picture's u and green its v. With the head turned and moved since, each pixel of
    /// each eye shows where its ray meets the upright plane, by the numbers alone, and outside it the
    /// room at half its codes. Sizes of every kind, odd ones too.
    func testEachEyeSeesTheScreenWhereItStands() throws {
        let r = try renderer(), size = (1024, 512)
        let place = VrRoomScreenPlace(for: head(yaw(20) * pitch(-30) * roll(15)), last: nil)
        let centre = VrView.standing.position + 2.5 * yaw(20).act(SIMD3<Float>(0, 0, -1))
        let right = yaw(20).act(SIMD3<Float>(1, 0, 0)), toward = yaw(20).act(SIMD3<Float>(0, 0, -1))
        let view = head(yaw(12) * pitch(-4) * roll(5), at: VrView.standing.position + SIMD3(0.3, -0.1, -0.2))
        for (w, h) in [(2560, 1440), (1367, 769), (431, 767)] {
            let drawn = try XCTUnwrap(r.convertRoomScreen(picture(r.device, w, h) { SIMD3($0, $1, 1) }))
            XCTAssertEqual([drawn.texture.width, drawn.texture.height], [w, h])
            let halves = SIMD2(Float(w), Float(h)) / Float(max(w, h)) * half
            let px = try draw(r, view, VrRoomScreenDraw(picture: drawn, place: place, weight: 1))
            let bare = try draw(r, view, nil)
            var inside = [0, 0], outside = [0, 0]
            for y in stride(from: 2, to: size.1, by: 5) {
                for x in stride(from: 2, to: size.0, by: 5) {
                    let eye: Psvr2Lens.Eye = x < 512 ? .left : .right
                    let uv = SIMD2(Float(x % 512) + 0.5, Float(y) + 0.5) / 512
                    let from = view.position + view.orientation.act(VrPresenterTests.optics.eyeOffset(eye))
                    let ray = view.orientation.act(VrReprojection.ray(uv, tangents: VrPresenterTests.optics.projection(eye)))
                    let along = simd_dot(centre - from, toward) / simd_dot(ray, toward)
                    let hit = from + along * ray - centre
                    let at = SIMD2(simd_dot(hit, right), hit.y) / halves
                    // Metres past the nearest side, negative inside it. A pixel is 14 mm here, the soft edge two.
                    let past = along > 0 ? simd_reduce_max((abs(at) - 1) * halves) : 9
                    let got = px[y * size.0 + x], name = "\(w)x\(h) at \(x),\(y)"
                    if past < -0.06 {
                        XCTAssertEqual(got.x, 0.5 + 0.5 * at.x, accuracy: 0.004, name)
                        XCTAssertEqual(got.y, 0.5 - 0.5 * at.y, accuracy: 0.004, name)
                        XCTAssertEqual(got.z, 1, name)
                        inside[eye.rawValue] += 1
                    } else if past > 0.03 {
                        XCTAssertLessThan(simd_reduce_max(abs(got - 0.5 * bare[y * size.0 + x])), 0.0011, name)
                        outside[eye.rawValue] += 1
                    }
                }
            }
            XCTAssertGreaterThan(inside.min()!, 400)
            XCTAssertGreaterThan(outside.min()!, 1000)
        }
    }

    /// Across the middle of a white screen: 60° between its edges, and each edge soft over two or three
    /// pixels, with nothing of the picture past it.
    func testItIsSixtyDegreesWideWithASoftEdge() throws {
        let r = try renderer(), size = (4000, 2040)
        let white = try XCTUnwrap(r.convertRoomScreen(picture(r.device, 2560, 1440) { _, _ in .one }))
        let view = VrView.standing, place = VrRoomScreenPlace(for: view, last: nil)
        let px = try draw(r, view, size: size, VrRoomScreenDraw(picture: white, place: place, weight: 1))
        let bare = try draw(r, view, size: size, nil)
        let t = VrPresenterTests.optics.projection(.left), row = Int(-t.z / (t.w - t.z) * 2040)
        let line = (0..<2000).map { (now: px[row * 4000 + $0].y, before: bare[row * 4000 + $0].y * 0.5) }
        let left = try XCTUnwrap(line.firstIndex { $0.now > 0.5 }), last = try XCTUnwrap(line.lastIndex { $0.now > 0.5 })
        /// Where the left eye's ray through the column's side meets the plane, from the middle of the head.
        func metres(_ x: Int) -> Float { (t.x + Float(x) / 2000 * (t.y - t.x)) * 2.5 - 0.032 }
        let across = (atan(-metres(left) / 2.5) + atan(metres(last + 1) / 2.5)) * 180 / .pi
        XCTAssertEqual(across, 60, accuracy: 0.15)
        let soft = line.indices.filter { line[$0].now < 0.999 && line[$0].now > line[$0].before + 0.002 }
        XCTAssertTrue((2...6).contains(soft.count), "soft pixels at both edges: \(soft)")
        XCTAssertTrue(soft.allSatisfy { min(abs($0 - left), abs($0 - last)) <= 3 }, "\(soft)")
    }

    /// Lines one pixel wide, black and white, seen from 5 m further back: grey, and the same grey after
    /// a small move of the head. Without mipmaps each pixel picks a line by chance.
    func testFineLinesDoNotFlickerFromAfar() throws {
        let r = try renderer()
        let lines = try XCTUnwrap(r.convertRoomScreen(picture(r.device, 2560, 1440) { u, _ in
            SIMD3(repeating: Int(u * 2560) % 2 == 0 ? 0 : 1)
        }))
        XCTAssertEqual(lines.texture.mipmapLevelCount, 12)
        let place = VrRoomScreenPlace(for: .standing, last: nil)
        let t = VrPresenterTests.optics.projection(.left)
        let middle = (x: Int(-t.x / (t.y - t.x) * 512), y: Int(-t.z / (t.w - t.z) * 512))
        for step in 0..<4 {
            let view = head(yaw(Float(step) * 0.07), at: VrView.standing.position + SIMD3(0, 0, 5))
            let px = try draw(r, view, VrRoomScreenDraw(picture: lines, place: place, weight: 1))
            for y in middle.y - 10..<middle.y + 10 {
                for x in middle.x - 30..<middle.x + 30 { XCTAssertEqual(px[y * 1024 + x].y, 0.5, accuracy: 0.03, "\(step): \(x),\(y)") }
            }
        }
    }

    /// Up close the picture's own pixels show, not a smaller copy's.
    func testUpCloseItIsAsSharpAsThePicture() throws {
        let r = try renderer()
        let lines = try XCTUnwrap(r.convertRoomScreen(picture(r.device, 256, 144) { u, _ in
            SIMD3(repeating: Int(u * 256) % 2 == 0 ? 0 : 1)
        }))
        let place = VrRoomScreenPlace(for: .standing, last: nil)
        let px = try draw(r, .standing, size: (4000, 2040), VrRoomScreenDraw(picture: lines, place: place, weight: 1))
        let line = (1000..<1300).map { px[1100 * 4000 + $0].y }
        XCTAssertGreaterThan(line.max()!, 0.95)
        XCTAssertLessThan(line.min()!, 0.05)
    }

    /// Behind the screen the game's eye pictures and the room keep half their codes, and between while
    /// it fades. From behind it there is no screen, and the rest stays dimmed.
    func testWhatIsBehindIsDimmedAsItFadesIn() throws {
        let r = try renderer(), view = VrView.standing
        let game = VrFrameDraw(
            texture: try XCTUnwrap(r.convert(.planar(VrPresenterTests.frame(r.device, eye: 64) { _, _, _ in SIMD3(repeating: 0.6) }))),
            toFrame: matrix_identity_float3x3, weight: 1)
        let white = try XCTUnwrap(r.convertRoomScreen(picture(r.device, 160, 90) { _, _ in .one }))
        let t = VrPresenterTests.optics.projection(.left)
        let middle = Int(-t.z / (t.w - t.z) * 512) * 1024 + Int(-t.x / (t.y - t.x) * 512), above = 40 * 1024 + 256
        for weight in [Float(0), 0.5, 1] {
            let screen = VrRoomScreenDraw(picture: white, place: VrRoomScreenPlace(for: view, last: nil), weight: weight)
            let dim = 1 - 0.5 * weight
            let px = try draw(r, view, frame: game, screen)
            XCTAssertEqual(px[above].y, 0.6 * dim, accuracy: 0.002, "weight \(weight)")
            XCTAssertEqual(px[middle].y, 0.6 * dim * (1 - weight) + weight, accuracy: 0.002, "weight \(weight)")
            let past = try draw(r, head(yaw(180), at: SIMD3(0, 1.6, -4)), frame: game, screen)
            XCTAssertEqual(past[middle].y, 0.6 * dim, accuracy: 0.002, "from behind it, weight \(weight)")
        }
    }

    /// The card over the game lies on the screen too, undimmed; words under the game are hidden by it.
    func testANoticeLiesOverTheScreen() throws {
        let r = try renderer(), view = VrView.standing
        try VrPresenterTests.fill(r.texture(ofCard: 1)) { _, _ in SIMD4(0.8, 0.8, 0.8, 1) }
        let grey = try XCTUnwrap(r.convertRoomScreen(picture(r.device, 160, 90) { _, _ in SIMD3(repeating: 0.3) }))
        let t = VrPresenterTests.optics.projection(.left)
        let at = Int((tan(12 * .pi / 180) - t.z) / (t.w - t.z) * 512) * 1024 + Int(-t.x / (t.y - t.x) * 512)
        for over in [true, false] {
            let card = VrCardDraw(number: 1, place: VrCardPlace(for: view, last: nil), weight: 1, overGame: over)
            let px = try draw(r, view, card: card, VrRoomScreenDraw(
                picture: grey, place: VrRoomScreenPlace(for: view, last: nil), weight: 1))
            XCTAssertEqual(px[at].y, over ? 0.8 : 0.3, accuracy: 0.003)
        }
    }

    // MARK: Colour

    /// The codes of a room screen's texture, and what a flat stream's shader makes of the same picture.
    private func colours(_ r: VrRenderer, _ image: ReadyImage, white: Float, flat: String, _ format: MTLPixelFormat)
        throws -> (codes: [SIMD3<Double>], flat: [SIMD3<Double>]) {
        guard case .planar(let planes) = image else { throw VrTimeout() }
        let own = try XCTUnwrap(r.convertRoomScreen(image, white: white)).texture, size = (own.width, own.height)
        let codes = try VrPresenterTests.draw(r, view: .origin, room: .zero, size: size) { cb, target in
            let blit = cb.makeBlitCommandEncoder()!
            blit.copy(from: own, sourceSlice: 0, sourceLevel: 0, to: target, destinationSlice: 0, destinationLevel: 0,
                      sliceCount: 1, levelCount: 1)
            blit.endEncoding()
        }
        let library = try XCTUnwrap(MetalVideoPresenter.pipelines).library
        let d = MTLRenderPipelineDescriptor()
        d.vertexFunction = library.makeFunction(name: "pf_vtx")
        d.fragmentFunction = library.makeFunction(name: flat)
        d.colorAttachments[0].pixelFormat = format
        let t = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: format, width: size.0, height: size.1, mipmapped: false)
        (t.usage, t.storageMode) = (.renderTarget, .managed)
        let target = try XCTUnwrap(r.device.makeTexture(descriptor: t)), cb = try XCTUnwrap(r.queue.makeCommandBuffer())
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = target
        pass.colorAttachments[0].storeAction = .store
        let encoder = try XCTUnwrap(cb.makeRenderCommandEncoder(descriptor: pass))
        var rects = UvRects(frame: SIMD4(0, 0, 1, 1), luma: SIMD4(0, 0, 1, 1), mode: .zero), csc = planes.csc
        // A display that reaches as far as the picture: no roll-off.
        var reach = HdrTargetUniform(srcNits: 1000, dstNits: 1000)
        encoder.setRenderPipelineState(try r.device.makeRenderPipelineState(descriptor: d))
        encoder.setVertexBytes(&rects, length: MemoryLayout<UvRects>.stride, index: 0)
        for (i, plane) in [planes.y, planes.cb, planes.cr].enumerated() { encoder.setFragmentTexture(plane, index: i) }
        encoder.setFragmentBytes(&csc, length: MemoryLayout<CscUniform>.stride, index: 0)
        encoder.setFragmentBytes(&reach, length: MemoryLayout<HdrTargetUniform>.stride, index: 1)
        encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        encoder.endEncoding()
        let blit = try XCTUnwrap(cb.makeBlitCommandEncoder())
        blit.synchronize(resource: target)
        blit.endEncoding()
        cb.commit()
        cb.waitUntilCompleted()
        var px = [SIMD4<Float>](repeating: .zero, count: size.0 * size.1)
        target.getBytes(&px, bytesPerRow: size.0 * 16, from: MTLRegionMake2D(0, 0, size.0, size.1), mipmapLevel: 0)
        return (codes.map { SIMD3<Double>($0) * 1023 }, px.map { SIMD3(Double($0.x), Double($0.y), Double($0.z)) })
    }

    /// Nine steps a colour: the screen's codes are what CoreGraphics makes of the flat stream's colours
    /// on the headset's panel, up to SDR white. In HDR that is 203 nits, not a VR stream's 80.
    func testItsColoursAreAFlatStreams() throws {
        let r = try renderer()
        r.panel = try XCTUnwrap(VrPanel(display: VrPanelTests.profile(VrPanelTests.headsetPrimaries, curve: VrPanelTests.srgbCurve)))
        let light = try XCTUnwrap(CGColorSpaceCreateExtendedLinearized(r.panel.space))
        for (pq, white) in [(false, Float(1)), (true, 1), (true, 0.67)] {
            // Up to PQ 0.58, 203 nits, and a little more.
            let top: Float = pq ? 0.6 : 1
            let image = try picture(r.device, 81, 9, pq: pq) { u, v in
                let x = Int(u * 81)
                return SIMD3(Float(x / 9), Float(x % 9), (v * 9).rounded(.down)) / 8 * top
            }
            let got = try colours(r, image, white: white, flat: pq ? "pf_frag_planar_hdr_linear" : "pf_frag_planar", .rgba32Float)
            let space = CGColorSpace(name: pq ? CGColorSpace.extendedLinearDisplayP3 : CGColorSpace.sRGB)!
            var worst = 0.0, compared = 0
            for (code, flat) in zip(got.codes, got.flat) {
                guard simd_reduce_max(try XCTUnwrap(VrPanel.convert(flat, from: space, to: light))) <= 1 else { continue }
                let want = simd_clamp(try XCTUnwrap(VrPanel.convert(flat, from: space, to: r.panel.space)), .zero, .one)
                compared += 1
                worst = max(worst, simd_reduce_max(abs(code - want * Double(white) * 1023)))
            }
            XCTAssertLessThan(worst, 0.9, "pq \(pq), white \(white), a half of it rounding")
            XCTAssertGreaterThan(compared, pq ? 400 : 700, "of 729 colours")
        }
    }

    /// A 10-bit picture of an odd size from VideoToolbox, whose chroma plane is half as large, rounded up.
    func testAnOddSizedVideoPictureKeepsItsColour() throws {
        let r = try renderer(), (w, h) = (1367, 769)
        var pb: CVPixelBuffer?
        CVPixelBufferCreate(nil, w, h, kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
                            [kCVPixelBufferMetalCompatibilityKey: true, kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &pb)
        let buffer = try XCTUnwrap(pb)
        CVPixelBufferLockBaseAddress(buffer, [])
        for (p, code) in [UInt16(940), 512].enumerated() {
            let base = try XCTUnwrap(CVPixelBufferGetBaseAddressOfPlane(buffer, p)).assumingMemoryBound(to: UInt16.self)
            let count = CVPixelBufferGetBytesPerRowOfPlane(buffer, p) / 2 * CVPixelBufferGetHeightOfPlane(buffer, p)
            for i in 0..<count { base[i] = code << 6 }
        }
        CVPixelBufferUnlockBaseAddress(buffer, [])
        let drawn = try XCTUnwrap(r.convertRoomScreen(.video(buffer, isHDR: false)))
        XCTAssertEqual([drawn.texture.width, drawn.texture.height], [w, h])
        let place = VrRoomScreenPlace(for: .standing, last: nil)
        let px = try draw(r, .standing, VrRoomScreenDraw(picture: drawn, place: place, weight: 1))
        XCTAssertGreaterThan(px.filter { $0 == .one }.count, 20_000)
    }

    // MARK: From the caller to the panel

    /// A presenter whose refreshes are drawn off screen, at made-up times 20 ms apart.
    private final class Stage {
        let renderer: VrRenderer
        let presenter: VrPresenter
        var asked: [VrLight] = []
        var answers = true
        var time = CACurrentMediaTime()

        init(hdr: VrHdr? = nil, tracker: Psvr2Tracker? = nil) throws {
            renderer = try XCTUnwrap(
                VrRenderer(optics: VrPresenterTests.optics, meshes: VrPresenterTests.plainMeshes), "no Metal device")
            presenter = VrPresenter(tracker: try XCTUnwrap(tracker ?? Psvr2Tracker()), renderer: renderer, hdr: hdr ?? .psvr2)
            if hdr != nil {
                presenter.follow { [unowned self] light, then in
                    asked.append(light)
                    then(answers)
                }
            }
        }

        /// The middle of the left eye, and a place above the screen, of the last refresh.
        @discardableResult
        func run(_ seconds: Double) throws -> (middle: Float, above: Float, all: [SIMD3<Float>]) {
            var px: [SIMD3<Float>] = []
            for _ in 0..<Int((seconds * 50).rounded()) {
                time += 0.02
                px = try VrPresenterTests.draw(renderer, view: .origin, room: .zero, size: (512, 256)) { cb, target in
                    _ = self.presenter.draw(cb, into: target, now: self.time, target: self.time)
                }
            }
            let t = VrPresenterTests.optics.projection(.left)
            let row = Int(-t.z / (t.w - t.z) * 256), column = Int(-t.x / (t.y - t.x) * 256)
            return (px[row * 512 + column].y, px[20 * 512 + 128].y, px)
        }
    }

    /// The poses come from a tracker fed as the headset's USB feeds it, turned to the left by so many
    /// degrees. The headset's clock restarts at each step, so each is a new tracking generation. A
    /// correction of 12° leaves the screen where it is, to the right of the middle; one of 52° moves it.
    func testARefreshsHeadAndTrackingGenerationReachTheScreen() throws {
        let tracker = try XCTUnwrap(Psvr2Tracker()), s = try Stage(tracker: tracker)
        s.presenter.submitRoomScreen(try picture(s.renderer.device, 160, 90) { _, _ in .one })
        s.presenter.setRoomScreen(.shown)
        func bytes<T>(_ value: T) -> Data { withUnsafeBytes(of: value) { Data($0) } }
        var ns = Int64(s.time * 1e9)
        /// The middle of the screen in the left eye's middle row after half a second, in pixels.
        func column(yaw deg: Float, clock: UInt32) throws -> Double {
            var px: [SIMD3<Float>] = []
            let q = roll(-90) * yaw(deg) // the headset's own axes lie on their side
            for _ in 0..<25 {
                for i in 0..<5 {
                    ns += 4_000_000
                    let us = bytes(UInt32(truncatingIfNeeded: ns / 1000) &+ clock)
                    var motion = Data(count: 56), pose = Data(count: 512)
                    motion[1] = 1
                    motion.replaceSubrange(32..<36, with: us)
                    motion.replaceSubrange(40..<42, with: bytes(Int16(8192))) // at rest under gravity
                    motion[54] = 1
                    _ = try? tracker.feedMotion(motion, arrivalNs: ns)
                    pose.replaceSubrange(0..<4, with: Data("SLP\u{1}".utf8))
                    pose.replaceSubrange(8..<12, with: us)
                    for (i, v) in [q.real, -q.imag.y, -q.imag.x, q.imag.z].enumerated() {
                        pose.replaceSubrange(28 + i * 4..<32 + i * 4, with: bytes(v))
                    }
                    if i == 0 { try? tracker.feedPose(pose, arrivalNs: ns) }
                }
                px = try s.run(0.02).all
            }
            let lit = (0..<256).filter { px[128 * 512 + $0] == .one }
            return lit.isEmpty ? -1 : Double(lit.reduce(0, +)) / Double(lit.count)
        }
        let ahead = try column(yaw: 0, clock: 0)
        XCTAssertGreaterThan(ahead, 0)
        XCTAssertGreaterThan(try column(yaw: 12, clock: 10_000_000), ahead + 10)
        XCTAssertEqual(try column(yaw: 52, clock: 20_000_000), ahead, accuracy: 1)
    }

    /// Shown, faded, shown, hidden, and shown for the next game: the picture comes with the first `shown`
    /// after it, whichever is first, and the last game's never comes back.
    func testThePresenterFadesItAsItIsTold() throws {
        let s = try Stage()
        let bare = try s.run(0.02)
        s.presenter.submitRoomScreen(try picture(s.renderer.device, 160, 90) { _, _ in .one })
        XCTAssertEqual(try s.run(0.2).all, bare.all, "not asked for yet")
        s.presenter.setRoomScreen(.shown)
        let coming = try s.run(0.1).middle
        XCTAssertGreaterThan(coming, 0.3)
        XCTAssertLessThan(coming, 0.6)
        XCTAssertEqual(try s.run(0.3).middle, 1)
        s.presenter.setRoomScreen(.faded)
        XCTAssertEqual(try s.run(0.4).all, bare.all)
        s.presenter.setRoomScreen(.shown)
        XCTAssertEqual(try s.run(0.4).middle, 1)
        s.presenter.setRoomScreen(.hidden)
        XCTAssertEqual(try s.run(0.14).middle, 0.5, accuracy: 0.1, "it fades out with its last picture")
        XCTAssertEqual(try s.run(0.3).all, bare.all)
        s.presenter.setRoomScreen(.shown)
        XCTAssertEqual(try s.run(0.4).all, bare.all, "waits for a new picture")
        s.presenter.submitRoomScreen(try picture(s.renderer.device, 90, 160) { _, _ in SIMD3(repeating: 0.7) })
        XCTAssertEqual(try s.run(0.4).middle, 0.7, accuracy: 0.002)
    }

    /// What asks for a new place has the screen out of sight first: `placeRoomScreen`, and a `hidden`
    /// that no refresh saw or that the next flat game's picture follows within the fade.
    func testANewPlaceIsAskedForThroughThePresenter() throws {
        let s = try Stage(), white = try picture(s.renderer.device, 160, 90) { _, _ in .one }
        let bare = try s.run(0.02).middle
        s.presenter.submitRoomScreen(white)
        s.presenter.setRoomScreen(.shown)
        func next(refreshes: Int) throws {
            s.presenter.setRoomScreen(.hidden)
            for _ in 0..<refreshes { try s.run(0.02) }
            s.presenter.setRoomScreen(.shown)
            for _ in 0..<refreshes { try s.run(0.02) }
            s.presenter.submitRoomScreen(white)
        }
        let asks: [(String, () throws -> Void)] = [
            ("place", { s.presenter.placeRoomScreen() }), ("at once", { try next(refreshes: 0) }), ("within 0.08 s", { try next(refreshes: 2) }),
        ]
        for (name, ask) in asks {
            XCTAssertEqual(try s.run(0.4).middle, 1, name)
            try ask()
            let seen = try (0..<30).map { _ in try s.run(0.02).middle }
            XCTAssertTrue(seen.contains(bare), "\(name): never out of sight, \(seen)")
            XCTAssertEqual(seen.last, 1, name)
        }
    }

    /// Runs its action when it is freed.
    private final class Farewell {
        let action: () -> Void
        init(_ action: @escaping () -> Void) { self.action = action }
        deinit { action() }
    }

    /// The link thread takes the presenter's lock at every refresh. The last picture of an old size is
    /// freed when the first of a new size comes, and another thread gets that lock meanwhile.
    func testAnOldPictureIsFreedOutsideTheLock() throws {
        let s = try Stage(), r = s.renderer, presenter = s.presenter
        let (old, new) = (try picture(r.device, 32, 18) { _, _ in .one }, try picture(r.device, 64, 36) { _, _ in .one })
        var free: Bool?
        try autoreleasepool {
            presenter.submitRoomScreen(old)
            // The third of these is the presenter's texture again.
            let texture = try XCTUnwrap((0..<3).map { _ in r.convertRoomScreen(old) }.last??.texture)
            let farewell = Farewell {
                let taken = DispatchSemaphore(value: 0)
                DispatchQueue.global().async {
                    _ = presenter.stats()
                    taken.signal()
                }
                free = taken.wait(timeout: .now() + 1) == .success
            }
            objc_setAssociatedObject(texture, "farewell", farewell, .OBJC_ASSOCIATION_RETAIN)
            let cb = try XCTUnwrap(r.queue.makeCommandBuffer())
            cb.commit()
            cb.waitUntilCompleted()
        }
        Thread.sleep(forTimeInterval: 0.1)
        XCTAssertNil(free, "the presenter still has it")
        autoreleasepool { presenter.submitRoomScreen(new) }
        XCTAssertEqual(free, true, "freed by the new picture, with the lock free")
    }

    /// Both streams' pictures come on their own threads while the link thread draws, the room screen's
    /// in changing sizes. Every refresh draws. For Thread Sanitizer too.
    func testBothStreamsAndTheRefreshesRunAtOnce() throws {
        let s = try Stage(), presenter = s.presenter, device = s.renderer.device
        let eyes = ReadyImage.planar(try VrPresenterTests.frame(device, eye: 64) { _, _, _ in SIMD3(repeating: 0.5) })
        let screens = try [(160, 90), (81, 45), (90, 160)].map { try picture(device, $0.0, $0.1) { _, _ in .one } }
        presenter.setRoomScreen(.shown)
        presenter.submitRoomScreen(screens[0])
        let stop = OSAllocatedUnfairLock(initialState: false), done = DispatchGroup()
        DispatchQueue.global().async(group: done) {
            while !stop.withLock({ $0 }) { presenter.submit(eyes, renderPose: nil, trackingGeneration: nil) }
        }
        DispatchQueue.global().async(group: done) {
            var i = 0
            while !stop.withLock({ $0 }) {
                presenter.submitRoomScreen(screens[i / 2 % 3])
                i += 1
            }
        }
        defer {
            stop.withLock { $0 = true }
            done.wait()
        }
        try s.run(0.4)
        let end = CACurrentMediaTime() + 1
        while CACurrentMediaTime() < end { XCTAssertEqual(try s.run(0.02).middle, 1) }
    }

    /// Pictures that stop: the last one stays, and the stats tell how long ago it came.
    func testAPictureThatStopsStaysAndIsCalledStale() throws {
        let s = try Stage()
        XCTAssertNil(s.presenter.stats().roomScreenWaitS)
        s.presenter.setRoomScreen(.shown)
        Thread.sleep(forTimeInterval: 0.1)
        XCTAssertGreaterThan(try XCTUnwrap(s.presenter.stats().roomScreenWaitS), 0.1, "the first one is awaited too")
        s.presenter.submitRoomScreen(try picture(s.renderer.device, 160, 90) { _, _ in .one })
        XCTAssertLessThan(try XCTUnwrap(s.presenter.stats().roomScreenWaitS), 0.1)
        try s.run(0.4)
        s.time += 60
        XCTAssertEqual(try s.run(0.02).middle, 1, "a minute later")
        s.presenter.setRoomScreen(.faded)
        XCTAssertNotNil(s.presenter.stats().roomScreenWaitS)
        s.presenter.setRoomScreen(.hidden)
        XCTAssertNil(s.presenter.stats().roomScreenWaitS)
        var stats = VrPresentStats()
        for (wait, stale) in [(nil, false), (1.9, false), (2.1, true)] as [(Double?, Bool)] {
            stats.roomScreenWaitS = wait
            XCTAssertEqual(stats.roomScreenIsStale, stale)
        }
    }

    /// An HDR picture brings HDR light, where SteamVR's SDR pictures get the codes that look the same.
    /// Fading for the dashboard keeps the light, hiding gives it back.
    func testAnHdrPictureBringsItsLightAndKeepsItWhileFaded() throws {
        let s = try Stage(hdr: VrLightTests.measured), device = s.renderer.device
        let grey = ReadyImage.planar(try VrPresenterTests.frame(device, eye: 64) { _, _, _ in SIMD3(repeating: 0.6) })
        /// Refreshes with a fresh eye picture each, which arrives as its refresh is drawn.
        func run(_ seconds: Double) throws -> (middle: Float, above: Float, all: [SIMD3<Float>]) {
            let end = CACurrentMediaTime() + seconds
            while true {
                s.presenter.submit(grey, renderPose: nil, trackingGeneration: nil)
                s.time = CACurrentMediaTime()
                let now = try s.run(0.02)
                if s.time > end { return now }
            }
        }
        XCTAssertEqual(try run(0.4).above, 0.6, accuracy: 0.002)
        // PQ's code for 203 nits.
        s.presenter.submitRoomScreen(try picture(device, 160, 90, pq: true) { _, _ in SIMD3(repeating: 0.58069) })
        s.presenter.setRoomScreen(.shown)
        let shown = try run(1)
        XCTAssertEqual(s.asked, [.hdr])
        XCTAssertEqual(shown.middle, 0.67, accuracy: 0.003)
        XCTAssertEqual(shown.above, 0.6 * 0.67 * 0.5, accuracy: 0.003)
        s.presenter.setRoomScreen(.faded)
        XCTAssertEqual(try run(0.5).above, 0.6 * 0.67, accuracy: 0.003)
        s.presenter.setRoomScreen(.shown)
        XCTAssertEqual(try run(0.5).middle, 0.67, accuracy: 0.003)
        XCTAssertEqual(s.asked, [.hdr], "no black for the dashboard")
        s.presenter.setRoomScreen(.hidden)
        XCTAssertEqual(try run(1).above, 0.6, accuracy: 0.002)
        XCTAssertEqual(s.asked, [.hdr, .sdr])
    }

    /// While no screen shows, the eye pictures alone choose the light, as in a stream that never had one:
    /// neither a hidden screen's HDR picture nor its SDR one changes a refresh.
    func testWithoutAScreenTheEyePicturesChooseTheLight() throws {
        for eyesPq in [false, true] {
            let plain = try Stage(hdr: VrLightTests.measured), hidden = try Stage(hdr: VrLightTests.measured)
            hidden.presenter.submitRoomScreen(try picture(hidden.renderer.device, 160, 90, pq: !eyesPq) { _, _ in SIMD3(repeating: 0.5) })
            hidden.presenter.setRoomScreen(.hidden)
            let end = CACurrentMediaTime() + 0.5
            var both: [[SIMD3<Float>]] = []
            while CACurrentMediaTime() < end {
                both = try [plain, hidden].map { s in
                    let p = try VrPresenterTests.frame(s.renderer.device, eye: 64) { _, _, _ in SIMD3(repeating: 0.5) }
                    s.presenter.submit(.planar(WaveletPlanes(y: p.y, cb: p.cb, cr: p.cr, csc: p.csc, pq: eyesPq)),
                                       renderPose: nil, trackingGeneration: nil)
                    s.time = CACurrentMediaTime()
                    return try s.run(0.02).all
                }
            }
            XCTAssertEqual(plain.asked, eyesPq ? [.hdr] : [])
            XCTAssertEqual(hidden.asked, plain.asked)
            XCTAssertGreaterThan(both[0][128 * 512 + 128].y, 0.3, "a picture, not black")
            XCTAssertTrue(both[0] == both[1], "eyes in PQ: \(eyesPq)")
        }
    }

    /// The headset refuses HDR light. The picture was made for it, and no other one comes: it shows in
    /// SDR light's codes.
    func testARefusedLightLeavesTheLastPictureInView() throws {
        let s = try Stage(hdr: VrLightTests.measured)
        s.answers = false
        s.presenter.submitRoomScreen(try picture(s.renderer.device, 160, 90, pq: true) { _, _ in SIMD3(repeating: 0.5) })
        s.presenter.setRoomScreen(.shown)
        // 92.2 nits of 203.
        let want = 1.055 * pow(Float(0.4544), 1 / 2.4) - 0.055
        // The answer settles by the real clock, which the made-up times run ahead of.
        XCTAssertEqual(try s.run(3).middle, want, accuracy: 0.004)
        XCTAssertEqual(s.asked, [.hdr])
    }

    // MARK: Without one

    /// A stream nobody gives a room screen makes no texture and no pipeline for one, and its lens pass
    /// takes neither the texture nor the uniform.
    func testNoScreenCostsNothing() throws {
        let s = try Stage()
        for i in 0..<3 {
            s.presenter.submit(.planar(try VrPresenterTests.frame(s.renderer.device, eye: 64) { _, _, _ in .one }),
                               renderPose: nil, trackingGeneration: nil)
            try s.run(0.02)
            XCTAssertFalse(s.renderer.hasRoomScreen, "refresh \(i)")
        }
        let library = try s.renderer.device.makeLibrary(source: VrRenderer.shaderSource, options: nil)
        for (screen, want) in [(false, ["e", "tex", "card"]), (true, ["e", "tex", "card", "screen", "r"])] {
            let values = MTLFunctionConstantValues()
            var on = screen
            values.setConstantValue(&on, type: .bool, index: 0)
            let d = MTLRenderPipelineDescriptor()
            d.vertexFunction = library.makeFunction(name: "vr_lens_vs")
            d.fragmentFunction = try library.makeFunction(name: "vr_lens_fs", constantValues: values)
            d.colorAttachments[0].pixelFormat = VrRenderer.pixelFormat
            var made: MTLRenderPipelineReflection?
            _ = try s.renderer.device.makeRenderPipelineState(descriptor: d, options: .bindingInfo, reflection: &made)
            XCTAssertEqual(Set(try XCTUnwrap(made).fragmentBindings.filter(\.isUsed).map(\.name)), Set(want))
        }
        s.presenter.submitRoomScreen(try picture(s.renderer.device, 16, 9) { _, _ in .one })
        XCTAssertTrue(s.renderer.hasRoomScreen)
    }

    /// The lens pass without a room screen draws what it draws when the shader has no line for one.
    func testNoScreenLeavesThePictureAsItIs() throws {
        let bare = try XCTUnwrap(VrRenderer(optics: VrPresenterTests.optics, shader: VrPresenterTests.without(
            "if (SCREEN) s = onScreen(uv, screen, e, r);", "if (SCREEN) f.rgb = saturate(f.rgb * r.look.w);",
            "if (SCREEN) seen = mix(seen * r.look.y, s.rgb, s.a);")))
        func picture(_ r: VrRenderer) throws -> [SIMD3<Float>] {
            let view = head(yaw(9), at: SIMD3(0.2, 1.5, 0.1))
            let frame = VrFrameDraw(
                texture: try XCTUnwrap(r.convert(.planar(VrPresenterTests.frame(r.device, eye: 256, VrPresenterTests.pattern)))),
                toFrame: matrix_identity_float3x3, weight: 0.7)
            return try draw(r, view, size: (VrDisplay.panelWidth, VrDisplay.panelHeight), white: 0.9, frame: frame, nil)
        }
        XCTAssertTrue(try picture(renderer(false)) == picture(bare))
    }
}
#endif
