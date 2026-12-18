// Turning a frame to the head's newest pose: the sums, the rule for when a frame shows, and the
// lens shader held to the same sums on the GPU.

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

    /// The lens shader through a plain mesh, with a frame whose red is the eye's u and green its
    /// v: each panel pixel shows the frame point the sums say, and the room where it has none.
    func testTheShaderTurnsTheFrameAsTheSumsDo() throws {
        let plain = try XCTUnwrap(VrRenderer(optics: VrPresenterTests.optics, meshes: VrPresenterTests.plainMeshes),
                                  "no Metal device")
        let planes = try VrPresenterTests.frame(plain.device, eye: 256) { _, u, v in SIMD3(u, v, 0) }
        let texture = try XCTUnwrap(plain.convert(.planar(planes)))
        let view = VrView(position: .zero, orientation: yaw(10))
        let m = VrReprojection.toFrame(render: still, now: view.orientation)
        let room = SIMD3<Float>(0, -VrRenderer.eyeHeightM, 0)
        let size = (512, 256)
        let turned = try VrPresenterTests.draw(plain, view: view, room: room, size: size) { cb, target in
            plain.encode(cb, into: target, view: view, room: room,
                         frame: VrFrameDraw(texture: texture, toFrame: m, weight: 1))
        }
        let bare = try VrPresenterTests.draw(plain, view: view, room: room, size: size)
        var inside = 0, outside = 0
        for y in stride(from: 8, to: 256, by: 16) {
            for x in stride(from: 4, to: 256, by: 8) {
                let uv = SIMD2(Float(x) + 0.5, Float(y) + 0.5) / SIMD2(256, 256)
                let want = try XCTUnwrap(VrReprojection.frameUV(uv, tangents: left, toFrame: m))
                let got = turned[y * size.0 + x]
                if want.x > 0.03, want.x < 0.97, want.y > 0.03, want.y < 0.97 {
                    XCTAssertEqual(got.x, want.x, accuracy: 0.01, "u at \(x),\(y)")
                    XCTAssertEqual(got.y, want.y, accuracy: 0.01, "v at \(x),\(y)")
                    inside += 1
                } else if want.x < -0.01 {
                    XCTAssertEqual(got, bare[y * size.0 + x], "room at \(x),\(y)")
                    outside += 1
                }
            }
        }
        XCTAssertGreaterThan(inside, 100)
        XCTAssertGreaterThan(outside, 10, "a 10° turn uncovers the eye's left edge")
    }
}
#endif
