// What each refresh on a Vision Pro shows, from what the session hands over and the head's poses.

#if os(macOS)
import QuartzCore
import simd
import XCTest
@testable import PunktfunkKit

final class VrSpaceStageTests: XCTestCase {
    private static func pose(_ stage: VrSpaceStage, _ head: VrView, at time: Double) throws -> VrHeadPose {
        var m = simd_float4x4(head.orientation)
        m[3] = SIMD4(head.position, 1)
        return try XCTUnwrap(stage.pose(m, tracking: .tracked, uptimeNs: Int64(time * 1e9)))
    }

    /// A device shows a refresh only with an anchor. One without a pose goes out with the last pose's, so it
    /// is drawn for that pose.
    func testARefreshWithoutAPoseIsDrawnForTheLastOne() throws {
        let stage = VrSpaceStage(renderer: try VrSpaceRendererTests.renderer())
        XCTAssertNil(stage.pose(nil, tracking: .lost, uptimeNs: 0))
        XCTAssertFalse(stage.isSeen, "no anchor to go out with")
        let pose = try Self.pose(stage, .standing, at: 5)
        XCTAssertTrue(stage.isSeen)
        XCTAssertNil(stage.pose(nil, tracking: .lost, uptimeNs: 5_011_000_000))
        XCTAssertTrue(stage.isSeen)
        XCTAssertEqual(stage.scene(at: 5.011).scene.head, pose.view)
    }

    /// A frame is turned to the head within the generation it was drawn in, and held once the wearer
    /// recentred. Its render pose is handed out once.
    func testAFrameIsTurnedUntilTheWearerRecentres() throws {
        let stage = VrSpaceStage(renderer: try VrSpaceRendererTests.renderer()), now = CACurrentMediaTime()
        let image = ReadyImage.planar(try VrPresenterTests.frame(stage.renderer.device, eye: 16) { _, _, _ in .one })
        let render = VrRenderPose.predicted(forUptimeNs: 7)
        XCTAssertEqual(stage.scene(at: now).use, .room, "nothing came yet")
        let head = VrView(position: SIMD3(1, 1.6, 2), orientation: VrEyeView.turn(5, SIMD3(0, 1, 0)))
        let pose = try Self.pose(stage, head, at: now)
        XCTAssertEqual(pose.trackingGeneration, 1)
        stage.submit(image, renderPose: render, trackingGeneration: 1, shape: VrFrameShapes.preferred)
        let first = stage.scene(at: now)
        XCTAssertEqual(first.use, .turned(1))
        XCTAssertEqual(first.first, render)
        XCTAssertEqual(first.scene.head, pose.view)
        XCTAssertEqual(first.scene.room, SIMD3(1, 0, 2))
        XCTAssertEqual(first.scene.frame?.shape, VrFrameShapes.preferred)
        XCTAssertEqual(first.scene.frame?.toFrame, VrReprojection.toFrame(render: render.orientation, now: pose.body.orientation))
        XCTAssertNil(stage.scene(at: now + 0.01).first, "its second drawing")

        stage.recentred()
        let moved = try Self.pose(stage, .standing, at: now + 0.03)
        XCTAssertEqual(moved.trackingGeneration, 2)
        XCTAssertEqual(moved.body.linearVelocity, .zero, "the origin moved, not the head")
        let held = stage.scene(at: now + 0.03)
        XCTAssertEqual(held.use, .held(1))
        XCTAssertEqual(held.scene.frame?.toFrame, matrix_identity_float3x3)
        XCTAssertEqual(held.scene.room, .zero, "the room is centred again")
        XCTAssertEqual(stage.scene(at: now + 1).use, .room, "an old frame is gone")
        XCTAssertEqual(stage.stats().frames, 1)
    }

    /// The call for a recentring comes from another thread than the poses do: before the jump, at it, after
    /// it, or for a jump too small to tell.
    func testARecentringStartsATrackingGeneration() throws {
        let renderer = try VrSpaceRendererTests.renderer()
        let there = VrView(position: SIMD3(1, 1.6, 2), orientation: VrEyeView.turn(90, SIMD3(0, 1, 0)))
        /// Where a generation starts among 60 poses at 90 Hz.
        func starts(jump: Int?, call: Int?) throws -> [Int] {
            let stage = VrSpaceStage(renderer: renderer)
            var last: UInt64 = 1
            return try (0..<60).filter { i in
                if i == call { stage.recentred() }
                let pose = try Self.pose(stage, i >= jump ?? 60 ? there : .standing, at: 5 + Double(i) / 90)
                XCTAssertEqual(pose.body.linearVelocity, .zero, "the origin moved, not the head")
                XCTAssertEqual(pose.body.angularVelocity, .zero)
                defer { last = pose.trackingGeneration }
                XCTAssertTrue((last...last + 1).contains(pose.trackingGeneration))
                return pose.trackingGeneration != last
            }
        }
        XCTAssertEqual(try starts(jump: nil, call: nil), [])
        XCTAssertEqual(try starts(jump: 5, call: nil), [5])
        XCTAssertEqual(try starts(jump: 5, call: 5), [5])
        XCTAssertEqual(try starts(jump: 5, call: 8), [5], "the call is late")
        XCTAssertEqual(try starts(jump: 5, call: 2), [2, 5], "the call is early")
        XCTAssertEqual(try starts(jump: nil, call: 5), [5], "the origin moved by little")
        XCTAssertEqual(try starts(jump: 5, call: 55), [5, 55], "another recentring")
    }

    /// A recentring brings the room screen ahead, also when the origin hardly moves. It fades from one place to
    /// the other. One that its jump has placed again stays as it is.
    func testARecentringBringsTheRoomScreenAhead() throws {
        let stage = VrSpaceStage(renderer: try VrSpaceRendererTests.renderer()), now = CACurrentMediaTime()
        func view(_ deg: Float) -> VrView { VrView(position: SIMD3(0, 1.6, 0), orientation: VrEyeView.turn(deg, SIMD3(0, 1, 0))) }
        var i = 0.0
        /// The screen in the refreshes that show the head turning to `deg` in steps of a degree, then resting.
        func turn(_ from: Float, to deg: Float, rest: Int = 60) throws -> [VrRoomScreenDraw?] {
            let steps = stride(from: from, to: deg, by: deg < from ? -1 : 1).map { $0 } + Array(repeating: deg, count: rest)
            return try steps.map {
                i += 1
                _ = try Self.pose(stage, view($0), at: now + i / 90)
                return stage.scene(at: now + i / 90).scene.screen
            }
        }
        stage.setRoomScreen(.shown)
        stage.submitRoomScreen(.planar(try VrPresenterTests.frame(stage.renderer.device, eye: 16) { _, _, _ in .one }))
        XCTAssertEqual(try turn(40, to: 40).last??.place, VrRoomScreenPlace(for: view(40), last: nil))
        XCTAssertEqual(try turn(40, to: 0).last??.place, VrRoomScreenPlace(for: view(40), last: nil), "a head that turns leaves it")
        stage.recentred()
        let fade = try turn(0, to: 0)
        XCTAssertLessThan(fade.map { $0?.weight ?? 0 }.min() ?? 1, 0.1)
        XCTAssertEqual(fade.last??.place, VrRoomScreenPlace(for: view(0), last: nil))
        XCTAssertEqual(fade.last??.weight, 1)
        for late in [0, 3] {
            let to: Float = late == 0 ? 90 : 0
            if late == 0 { stage.recentred() }
            var after = try turn(to, to: to, rest: 3)
            if late > 0 { stage.recentred() }
            after += try turn(to, to: to)
            XCTAssertEqual(after.compactMap { $0?.weight }, Array(repeating: 1, count: 63), "\(late)")
            let place = try XCTUnwrap(after.first ?? nil).place.centre
            XCTAssertLessThan(simd_distance(place, VrRoomScreenPlace(for: view(to), last: nil).centre), 1e-3)
        }
    }

    func testTheStageShowsWordsAndTheRoomScreen() async throws {
        try await MainActor.run {
            let stage = VrSpaceStage(renderer: try VrSpaceRendererTests.renderer()), now = CACurrentMediaTime()
            func shown(_ from: Double, _ to: Double) throws -> VrSpaceRenderer.Scene {
                var last = stage.scene(at: now + from).scene
                for t in stride(from: from, through: to, by: 0.02) {
                    _ = try Self.pose(stage, .standing, at: now + t)
                    last = stage.scene(at: now + t).scene
                }
                return last
            }
            XCTAssertNil(try shown(0, 0.1).card)
            stage.say(VrWords(headline: "HHHH", overGame: true))
            XCTAssertEqual(try shown(0.1, 0.5).card, VrCardDraw(number: 1, place: VrCardPlace(for: .standing, last: nil), weight: 1, overGame: true))
            stage.say(nil)
            XCTAssertNil(try shown(0.5, 0.9).card)

            XCTAssertNil(stage.stats().roomScreenWaitS)
            stage.setRoomScreen(.shown)
            XCTAssertNil(try shown(0.9, 1.3).screen, "no picture yet")
            XCTAssertNotNil(stage.stats().roomScreenWaitS)
            stage.submitRoomScreen(.planar(try VrPresenterTests.frame(stage.renderer.device, eye: 16) { _, _, _ in .one }))
            let screen = try XCTUnwrap(try shown(1.3, 1.9).screen)
            XCTAssertEqual(screen.weight, 1)
            XCTAssertEqual(screen.place, VrRoomScreenPlace(for: .standing, last: nil))
            stage.setRoomScreen(.hidden)
            XCTAssertNil(try shown(1.9, 2.5).screen)
        }
    }
}
#endif
