// The sums between a Vision Pro's views and the stream's eyes, against figures worked out another way.

#if os(macOS)
import simd
import Spatial
import XCTest
@testable import PunktfunkKit

extension VrEyeView {
    /// A view with the field `t`, `offset` from the head's centre and turned by `turn` against it. Its
    /// projection is the system's: reverse-Z, the far plane at infinity.
    init(tangents t: SIMD4<Float>, offset: SIMD3<Float> = .zero, turn: simd_quatf = VrView.origin.orientation, near: Float = 0.1) {
        let (right, up, down) = (t.y, -t.z, -t.w), left = t.x
        var toHead = simd_float4x4(turn)
        toHead[3] = SIMD4(offset, 1)
        self.init(projection: simd_float4x4(
            SIMD4(2 / (right - left), 0, 0, 0), SIMD4(0, 2 / (up - down), 0, 0),
            SIMD4((right + left) / (right - left), (up + down) / (up - down), 0, -1), SIMD4(0, 0, near, 0)), toHead: toHead)
    }

    /// A view whose projection Apple's Spatial makes, with each tangent counted outward.
    static func spatial(_ t: SIMD4<Float>, near: Double = 0.1, far: Double) -> VrEyeView {
        let m = ProjectiveTransform3D(
            leftTangent: Double(-t.x), rightTangent: Double(t.y), topTangent: Double(-t.z), bottomTangent: Double(t.w),
            nearZ: near, farZ: far, reverseZ: true).matrix
        return VrEyeView(projection: simd_float4x4(
            SIMD4<Float>(m.columns.0), SIMD4<Float>(m.columns.1), SIMD4<Float>(m.columns.2), SIMD4<Float>(m.columns.3)),
            toHead: matrix_identity_float4x4)
    }

    /// Fields about as wide as the Vision Pro's.
    static let left = VrEyeView(tangents: SIMD4(-1.4, 1, -0.95, 1.1), offset: SIMD3(-0.032, 0, 0))
    static let right = VrEyeView(tangents: SIMD4(-1, 1.4, -0.95, 1.1), offset: SIMD3(0.032, 0, 0))
    /// The left view turned 5° outward.
    static let canted = VrEyeView(tangents: left.tangents, offset: left.offset, turn: turn(5, SIMD3(0, 1, 0)))

    static func turn(_ degrees: Float, _ axis: SIMD3<Float>) -> simd_quatf {
        simd_quatf(angle: degrees * .pi / 180, axis: simd_normalize(axis))
    }

    /// Where a point in head axes lies in the view, by the projection's own clip space.
    func place(ofHead p: SIMD3<Float>) -> SIMD2<Float> {
        let clip = projection * toHead.inverse * SIMD4(p, 1)
        return SIMD2(clip.x / clip.w + 1, 1 - clip.y / clip.w) / 2
    }
}

final class VrEyeViewTests: XCTestCase {
    private typealias V = VrEyeView
    private let turns = [V.turn(5, SIMD3(0, 1, 0)), V.turn(-10, SIMD3(0, 1, 0)), V.turn(4, SIMD3(1, 0, 0)),
                         V.turn(6, SIMD3(0, 0, 1)), V.turn(8, SIMD3(0.3, 1, -0.4))]
    private var grid: [SIMD2<Float>] { (0...10).flatMap { x in (0...10).map { SIMD2(Float(x), Float($0)) / 10 } } }

    func testAViewsTangentsAndOffsetComeFromItsMatrices() {
        let t = SIMD4<Float>(-1.3, 0.9, -0.95, 1.1), turn = V.turn(5, SIMD3(0, 1, 0))
        let view = VrEyeView(tangents: t, offset: SIMD3(-0.03, 0.01, 0.02), turn: turn)
        XCTAssertLessThan(simd_reduce_max(abs(view.tangents - t)), 1e-6)
        XCTAssertEqual(view.offset, SIMD3(-0.03, 0.01, 0.02))
        XCTAssertLessThan(simd_length(view.axes * SIMD3(0, 0, -1) - turn.act(SIMD3(0, 0, -1))), 1e-6)
        XCTAssertEqual(V.left.side, 0)
        XCTAssertEqual(V.right.side, 1)
        XCTAssertEqual(view.depth(z: -0.1), 1, accuracy: 1e-6, "the near plane")
        XCTAssertEqual(view.depth(z: -100), 0.001, accuracy: 1e-8)
        // A corner of the picture is a corner of clip space.
        XCTAssertLessThan(simd_length(view.place(ofHead: view.offset + view.ray(SIMD2(0, 0))) - SIMD2(0, 0)), 1e-5)
        XCTAssertLessThan(simd_length(view.place(ofHead: view.offset + view.ray(SIMD2(1, 1))) - SIMD2(1, 1)), 1e-5)
    }

    /// The far plane is at infinity or nearer, and the field reads the same.
    func testAProjectionOfSpatialsReadsTheSame() {
        let t = V.left.tangents
        for (far, at5) in [(Double.infinity, Float(0.02)), (50, 0.1 * 45 / (5 * 49.9))] {
            let view = V.spatial(t, far: far)
            XCTAssertLessThan(simd_reduce_max(abs(view.tangents - t)), 1e-6)
            XCTAssertEqual(view.depth(z: -0.1), 1, accuracy: 1e-6)
            XCTAssertEqual(view.depth(z: -5), at5, accuracy: 1e-7)
            XCTAssertEqual(view.depth(z: -Float(min(far, 1e9))), 0, accuracy: 1e-7)
            for uv in grid { XCTAssertLessThan(simd_length(view.place(ofHead: view.ray(uv)) - uv), 1e-6) }
        }
    }

    func testAnUnturnedViewIsItsOwnStreamEye() {
        for view in [V.left, V.right] { XCTAssertEqual(view.streamTangents, view.tangents) }
    }

    /// The stream eye covers every point of a turned view's border, and each of its sides touches one.
    func testTheStreamEyeCoversATurnedViewAndNoMore() {
        for turn in turns {
            let view = VrEyeView(tangents: V.left.tangents, offset: V.left.offset, turn: turn), t = view.streamTangents
            var low = SIMD2<Float>(repeating: 9), high = -low
            for i in 0...256 {
                let s = Float(i) / 256
                for uv in [SIMD2(s, 0), SIMD2(s, 1), SIMD2(0, s), SIMD2(1, s)] {
                    let r = view.ray(uv), p = SIMD2(r.x, -r.y) / -r.z
                    (low, high) = (simd_min(low, p), simd_max(high, p))
                }
            }
            XCTAssertLessThan(simd_reduce_max(abs(SIMD4(low.x, high.x, low.y, high.y) - t)), 1e-5)
            XCTAssertGreaterThan(simd_reduce_max(abs(t - view.tangents)), 0.03, "the turn shows")
        }
    }

    private let heads = [V.turn(0, SIMD3(0, 1, 0)), V.turn(10, SIMD3(0, 1, 0)), V.turn(-7, SIMD3(1, 0.5, 0.2))]
    private let shapes = [VrShape.flat, SIMD2(0.487, 0.565), VrFrameShapes.preferred]

    /// Straight views read a frame as the PS VR2's eyes do.
    func testAnUnturnedViewReadsTheFrameAsFrameUVDoes() throws {
        for view in [V.left, V.right] {
            for now in heads {
                for k in shapes {
                    let m = VrReprojection.toFrame(render: heads[0], now: now)
                    for uv in grid {
                        let want = VrReprojection.frameUV(uv, tangents: view.tangents, toFrame: m, shape: k)
                        XCTAssertEqual(VrReprojection.frameUV(uv, view: view, tangents: view.streamTangents, toFrame: m, shape: k), want)
                    }
                }
            }
        }
    }

    /// A direction in the room lies at one place of the frame, by the render pose alone, whatever view shows
    /// it. The view's place of that direction comes from clip space.
    func testATurnedViewReadsTheFrameWhereTheRoomsDirectionLies() throws {
        for turn in turns {
            let view = VrEyeView(tangents: V.left.tangents, turn: turn), t = view.streamTangents
            for now in heads {
                for k in shapes {
                    let render = V.turn(3, SIMD3(0.2, 1, 0)), m = VrReprojection.toFrame(render: render, now: now)
                    var checked = 0
                    for uv in grid {
                        // A tangent in the frame's own axes, and the direction in the room it stands for.
                        let x = SIMD2(t.x, t.z) + uv * SIMD2(t.y - t.x, t.w - t.z)
                        let seen = now.inverse.act(render.act(SIMD3(x.x, -x.y, -1)))
                        let at = view.place(ofHead: seen)
                        guard seen.z < 0, at.min() >= 0, at.max() <= 1 else { continue }
                        let window = VrShape.window(t, k), want = (VrShape.squeeze(x, k) - window.lowHalf) / window.highHalf
                        let got = try XCTUnwrap(VrReprojection.frameUV(at, view: view, tangents: t, toFrame: m, shape: k))
                        XCTAssertLessThan(simd_reduce_max(abs(got - want)), 1e-5)
                        checked += 1
                    }
                    XCTAssertGreaterThan(checked, 60)
                }
            }
        }
    }

    func testTheHeadsetIsDescribedByItsViews() throws {
        let headset = try XCTUnwrap(VrHeadset(views: [V.right, V.canted], milliHz: 90_000), "in any order")
        XCTAssertEqual(headset.leftProjection, V.canted.streamTangents)
        XCTAssertEqual(headset.rightProjection, V.right.tangents)
        XCTAssertEqual(headset.projection(side: 0), headset.leftProjection)
        XCTAssertEqual(headset.projection(side: 1), headset.rightProjection)
        XCTAssertEqual(headset.leftEyeOffset, SIMD3(-0.032, 0, 0))
        XCTAssertEqual(headset.rightEyeOffset, SIMD3(0.032, 0, 0))
        XCTAssertEqual(headset.refreshMilliHz, [90_000])
        XCTAssertEqual(headset.peakOverSdrWhite, 1)
        XCTAssertFalse(headset.gaze)
        XCTAssertEqual(headset.strongestShape, SIMD2(repeating: 0.8))
        let one = try XCTUnwrap(VrHeadset(views: [VrEyeView(tangents: V.left.tangents)], milliHz: 90_000))
        XCTAssertEqual(one.leftProjection, one.rightProjection)
        XCTAssertNil(VrHeadset(views: [], milliHz: 90_000))
    }

    /// `n` pictures at `hz`, each due up to `jitter` seconds off, with every fifth one missed.
    private func rate(_ hz: Double, jitter: Double = 0.0001, _ n: Int = 40) -> UInt32? {
        var rate = VrRefreshRate(), answer: UInt32?
        for i in 0..<n where i % 5 != 3 {
            answer = rate.due(at: 7 + Double(i) / hz + jitter * sin(Double(i) * 2.4), frame: UInt64(i))
        }
        return answer
    }

    func testTheRefreshRateIsAKnownOneOrTheMeasuredOne() {
        for hz in [90, 96, 100, 120] {
            XCTAssertEqual(rate(Double(hz)), UInt32(hz * 1000))
            XCTAssertEqual(rate(Double(hz) / 1.001, jitter: 0), UInt32(hz * 1000))
        }
        XCTAssertEqual(rate(72, jitter: 0), 72_000)
        XCTAssertEqual(rate(93, jitter: 0), 93_000, "between two known ones")
        XCTAssertEqual(rate(144.5, jitter: 0), 144_500)
        XCTAssertNil(rate(90, 16), "too few to tell")
        XCTAssertNil(VrRefreshRate.milliHz([]))
    }

    /// Seventeen pictures at 90 Hz, one of them off its place.
    func testAnOddGapDoesNotChangeTheRefreshRate() {
        let gap = 1 / 90.0, steady = [Double](repeating: gap, count: 15)
        XCTAssertEqual(VrRefreshRate.milliHz(steady + [0.006]), 90_000)
        XCTAssertEqual(VrRefreshRate.milliHz([0.006] + steady), 90_000)
        XCTAssertEqual(VrRefreshRate.milliHz(steady + [gap * 2]), 90_000)
        // Two refreshes a picture for most of the way, as the pictures' numbers tell.
        var rate = VrRefreshRate(), frame: UInt64 = 100, answer: UInt32?
        for i in 0..<17 {
            answer = rate.due(at: Double(frame) * gap, frame: frame)
            frame += i % 4 == 0 ? 1 : 2
        }
        XCTAssertEqual(answer, 90_000)
    }

    // MARK: The head

    private func head(_ q: simd_quatf, at p: SIMD3<Float> = .zero, _ tracking: VrBody.Tracking = .tracked, ms: Double,
                      recentred: Bool = false, after last: VrHeadPose? = nil) -> VrHeadPose {
        var m = simd_float4x4(q)
        m[3] = SIMD4(p, 1)
        return VrHeadPose(m, tracking: tracking, uptimeNs: Int64(ms * 1e6), recentred: recentred, after: last)
    }

    /// A head that turns at 90° a second about the room's upright while it walks and looks down. Somewhere on
    /// the way round the quaternion of the matrix changes its sign.
    func testTheHeadMovesAsTheWayFromTheLastPoseSays() {
        let down = V.turn(-30, SIMD3(1, 0, 0)), up = SIMD3<Float>(0, 1, 0)
        var flips = 0
        for from in stride(from: Float(0), to: 360, by: 9) {
            let first = head(V.turn(from, up) * down, at: SIMD3(1, 1.6, 0), ms: 5000)
            XCTAssertEqual(first.body.angularVelocity, .zero)
            XCTAssertEqual(first.body.linearVelocity, .zero)
            XCTAssertEqual(first.view, VrView(position: SIMD3(1, 1.6, 0), orientation: first.body.orientation))
            let next = head(V.turn(from + 9, up) * down, at: SIMD3(1.1, 1.6, -0.05), ms: 5100, after: first)
            XCTAssertLessThan(simd_length(next.body.angularVelocity - SIMD3(0, .pi / 2, 0)), 1e-3, "from \(from)")
            XCTAssertLessThan(simd_length(next.body.linearVelocity - SIMD3(1, 0, -0.5)), 1e-4)
            XCTAssertEqual(next.uptimeNs, 5_100_000_000)
            flips += simd_dot(first.body.orientation.vector, next.body.orientation.vector) < 0 ? 1 : 0
        }
        XCTAssertGreaterThan(flips, 0)
    }

    func testTheHeadStandsStillWhereThereIsNoWay() {
        let q = V.turn(10, SIMD3(0, 1, 0)), first = head(V.turn(0, SIMD3(0, 1, 0)), ms: 5000), p = SIMD3<Float>(0.05, 0, 0)
        for (pose, why) in [
            (head(q, at: p, ms: 5010, recentred: true, after: first), "another origin"),
            (head(q, at: p, .lost, ms: 5010, after: first), "lost"),
            (head(q, at: p, ms: 5010, after: head(q, .lost, ms: 5000)), "found again"),
            (head(V.turn(5, SIMD3(0, 1, 0)), at: p / 2, ms: 5000, after: first), "no time passed"),
            (head(q, at: p, ms: 5101, after: first), "too long ago"),
        ] {
            XCTAssertEqual(pose.body.angularVelocity, .zero, why)
            XCTAssertEqual(pose.body.linearVelocity, .zero, why)
            XCTAssertEqual(pose.trackingGeneration, why == "another origin" ? 2 : 1, why)
        }
        let turned = head(q, at: p, .rotationOnly, ms: 5010, after: first)
        XCTAssertGreaterThan(turned.body.angularVelocity.y, 17)
        XCTAssertEqual(turned.body.linearVelocity, .zero, "a head tracked in rotation alone has no speed")
    }

    /// A step under 10 m/s and 30 rad/s, which is 17.2° in 10 ms, is the head's own.
    func testAStepNoHeadMakesStartsATrackingGeneration() {
        let up = SIMD3<Float>(0, 1, 0), first = head(V.turn(0, up), ms: 5000)
        for (turn, step, ms, generation) in [
            (Float(17), Float(0), 5010.0, UInt64(1)), (17.4, 0, 5010, 2), (-17.4, 0, 5010, 2), (0, 0.099, 5010, 1), (0, 0.101, 5010, 2),
            (180, 0, 5500, 1), (170, 4, 65_000, 1), (170, 0, 5050, 2),
            // Two poses for one moment, or nearly.
            (0, 0.01, 5000, 1), (0, 0.01, 5000.1, 1), (0, 0.01, 4999, 1), (0, 1, 5000, 2),
        ] {
            let next = head(V.turn(turn, up), at: SIMD3(step, 0, 0), ms: ms, after: first), what = "\(turn)° \(step) m \(ms) ms"
            XCTAssertEqual(next.trackingGeneration, generation, what)
            if generation == 2 { XCTAssertEqual(next.body.angularVelocity, .zero, what) }
            XCTAssertLessThan(simd_length(next.body.linearVelocity), generation == 2 ? 1e-9 : 10, what)
        }
    }
}
#endif
