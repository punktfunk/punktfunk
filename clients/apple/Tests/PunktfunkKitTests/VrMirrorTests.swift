// The mirror without a headset or a window on screen: when it draws, what it draws of each thing the
// headset shows, its colours, and that the refreshes go on as if it were not there.

#if os(macOS)
import AppKit
import Metal
import PunktfunkCore
import QuartzCore
import simd
import XCTest
@testable import PunktfunkKit

@MainActor
final class VrMirrorTests: XCTestCase {
    // MARK: When it draws

    func testItDrawsAtMost60TimesASecond() {
        for (hz, want) in [(50.0, 50), (59.94, 60), (60, 60), (75, 38), (90, 45), (100, 50), (120, 60), (240, 60)] {
            var rule = VrMirrorRule()
            // The link's times are up to 0.3 ms off.
            let drawn = (0..<Int(hz.rounded())).filter { i in
                let time = 100 + Double(i) / hz + (i % 2 == 0 ? 0 : 0.0003)
                return rule.draws(time, visible: true, busy: false, at: time)
            }.count
            XCTAssertEqual(drawn, want, "a \(hz) Hz screen")
        }
    }

    func testItDrawsNothingUnseenBusyOrTwice() {
        var rule = VrMirrorRule()
        XCTAssertFalse(rule.draws(nil, visible: true, busy: false, at: 1), "no refresh yet")
        XCTAssertFalse(rule.draws(1, visible: false, busy: false, at: 1))
        XCTAssertFalse(rule.draws(1, visible: true, busy: true, at: 1))
        XCTAssertTrue(rule.draws(1, visible: true, busy: false, at: 1), "and none of that delays it")
        XCTAssertFalse(rule.draws(1, visible: true, busy: false, at: 2), "the headset showed nothing new")
        XCTAssertTrue(rule.draws(2, visible: true, busy: false, at: 2))
    }

    // MARK: What it draws

    /// A presenter whose refreshes are drawn off screen at the real clock's time, and its mirror.
    private final class Stage {
        let renderer: VrRenderer
        let presenter: VrPresenter
        let mirror: VrRenderer.Mirror
        /// About the mirror's own shape.
        static let size = (421, 400)
        /// Where the left eye looks straight ahead.
        static let ahead: SIMD2<Float> = {
            let t = VrPresenterTests.optics.projection(.left)
            return SIMD2(-t.x / (t.y - t.x), -t.z / (t.w - t.z))
        }()

        init(hdr: VrHdr? = nil, panel: CGColorSpace? = nil) throws {
            renderer = try XCTUnwrap(
                VrRenderer(optics: VrPresenterTests.optics, meshes: VrPresenterTests.plainMeshes), "no Metal device")
            presenter = VrPresenter(tracker: try XCTUnwrap(Psvr2Tracker()), renderer: renderer, hdr: hdr ?? .psvr2)
            if hdr != nil { presenter.follow { _, then in then(true) } }
            if let panel { presenter.useColours(of: panel) }
            mirror = try XCTUnwrap(renderer.makeMirror())
        }

        /// One refresh of the headset, and what it drew.
        @discardableResult
        func refresh() throws -> [SIMD3<Float>] {
            let time = CACurrentMediaTime()
            return try VrPresenterTests.draw(renderer, view: .origin, room: .zero, size: (512, 256)) { cb, target in
                _ = self.presenter.draw(cb, into: target, now: time, target: time)
            }
        }

        /// Refreshes for so long, each with a fresh `eyes` picture.
        func run(_ seconds: Double, eyes: ReadyImage? = nil) throws {
            let end = CACurrentMediaTime() + seconds
            while CACurrentMediaTime() < end {
                if let eyes { presenter.submit(eyes, renderPose: nil, trackingGeneration: nil) }
                try refresh()
            }
        }

        /// The mirror of `scene`, or of the newest refresh, as a function of the point: (0, 0) top left.
        func mirrored(_ scene: VrScene? = nil) throws -> (SIMD2<Float>) -> SIMD3<Float> {
            let scene = try XCTUnwrap(scene ?? presenter.lastScene.withLockUnchecked { $0 })
            let (w, h) = Self.size
            let px = try VrPresenterTests.draw(renderer, view: .origin, room: .zero, size: Self.size) { cb, target in
                self.presenter.encodeMirror(cb, into: target, scene: scene, with: self.mirror)
            }
            return { px[min(Int($0.y * Float(h)), h - 1) * w + min(Int($0.x * Float(w)), w - 1)] }
        }

        func flat(_ rgb: SIMD3<Float>, pq: Bool = false) throws -> ReadyImage {
            let p = try VrPresenterTests.frame(renderer.device, eye: 64) { _, _, _ in rgb }
            return .planar(WaveletPlanes(y: p.y, cb: p.cb, cr: p.cr, csc: p.csc, pq: pq))
        }
    }

    private func assertClose(_ a: SIMD3<Float>, _ b: SIMD3<Float>, within: Float = 0.006, _ why: String = "",
                             line: UInt = #line) {
        XCTAssertLessThanOrEqual(simd_reduce_max(abs(a - b)), within, "\(a), not \(b) \(why)", line: line)
    }

    /// Red is the left picture's u and green its v; the right eye's is all blue.
    private func ramps(_ s: Stage) throws -> ReadyImage {
        .planar(try VrPresenterTests.frame(s.renderer.device, eye: 256) { eye, u, v in eye == 0 ? SIMD3(u, v, 0) : SIMD3(0, 0, 1) })
    }

    /// The whole left picture, upright and nothing of the right one, in the codes it came in.
    func testItShowsTheLeftEyeUprightAndWhole() throws {
        let s = try Stage()
        s.presenter.submit(try ramps(s), renderPose: nil, trackingGeneration: nil)
        try s.refresh()
        let at = try s.mirrored()
        for p in [SIMD2<Float>(0.03, 0.03), SIMD2(0.97, 0.03), SIMD2(0.03, 0.97), SIMD2(0.97, 0.97), SIMD2(0.5, 0.25)] {
            assertClose(at(p), SIMD3(p.x, p.y, 0), "at \(p)")
        }
    }

    /// The head has turned by 20° since the game drew: the headset turns the picture and shows the room
    /// beside it, the mirror shows the picture as the game drew it. A picture of another tracking
    /// generation says nothing of the room's axes, and a late one gives way to the room.
    func testTheFrameStandsStillWhileTheHeadTurns() throws {
        let s = try Stage()
        var pose = PunktfunkVrRenderPose()
        pose.orientation = (1, 0, 0, 0)
        pose.position = (0, 1.6, 0)
        s.presenter.submit(try ramps(s), renderPose: VrRenderPose(pose), trackingGeneration: 7)
        let turned = VrView(position: SIMD3(0, 1.6, 0), orientation: simd_quatf(angle: 20 * .pi / 180, axis: SIMD3(0, 1, 0)))
        func scene(_ generation: UInt64, late: Double = 0) -> VrScene {
            VrScene(target: CACurrentMediaTime() + late, view: turned, room: (.zero, generation), card: nil, screen: nil)
        }
        for generation in [UInt64(7), 8] {
            let at = try s.mirrored(scene(generation))
            for x in [Float(0.03), 0.5, 0.97] { assertClose(at(SIMD2(x, 0.3)), SIMD3(x, 0.3, 0), "generation \(generation)") }
        }
        let late = try s.mirrored(scene(7, late: 1))
        XCTAssertGreaterThan(late(SIMD2(0.5, 0.3)).z, 0.04, "the room has blue in it")
    }

    /// Without a frame: the waiting room, with its words.
    func testItShowsTheWaitingRoomAndItsWords() throws {
        let s = try Stage()
        try s.refresh()
        let below = Stage.ahead + SIMD2(0, tan(VrCardPlace.belowDeg * .pi / 180) / Float(s.mirror.shape.height))
        let bare = try s.mirrored()(below)
        XCTAssertGreaterThan(bare.y, 0.05)
        XCTAssertLessThan(bare.y, 0.25)
        s.presenter.say(VrWords(headline: "HHHH"))
        try s.run(0.4)
        let at = try s.mirrored()
        let row = (0..<200).map { at(SIMD2(below.x - 0.1 + Float($0) / 1000, below.y)).y }
        XCTAssertGreaterThan(try XCTUnwrap(row.max()), 0.6, "letters")
        XCTAssertLessThan(try XCTUnwrap(row.min()), Float(VrCardLayout.ground) + 0.02, "on the card")
    }

    /// A flat game: its picture on the room screen over the dimmed frame. Gone when it is hidden.
    func testItShowsTheFlatGameOnTheRoomScreen() throws {
        let s = try Stage(), eyes = try s.flat(SIMD3(repeating: 0.6)), beside = SIMD2<Float>(0.5, 0.06)
        s.presenter.submitRoomScreen(try s.flat(SIMD3(0.9, 0.3, 0.1)))
        try s.run(0.1, eyes: eyes)
        assertClose(try s.mirrored()(Stage.ahead), SIMD3(repeating: 0.6), "not asked for yet")
        s.presenter.setRoomScreen(.shown)
        try s.run(0.5, eyes: eyes)
        let at = try s.mirrored()
        assertClose(at(Stage.ahead), SIMD3(0.9, 0.3, 0.1))
        assertClose(at(beside), SIMD3(repeating: 0.6 * VrRoomScreen.behind))
        s.presenter.setRoomScreen(.hidden)
        try s.run(0.5, eyes: eyes)
        assertClose(try s.mirrored()(Stage.ahead), SIMD3(repeating: 0.6))
    }

    // MARK: Its colours

    /// In HDR light the panel gets SDR white at 0.67 of its top code. The mirror's screen has no such
    /// light: SDR colours get their own codes again, from PQ and from SDR pictures, and highlights are cut.
    func testSdrWhiteIsTheTopCodeInEitherLight() throws {
        let s = try Stage(hdr: VrLightTests.measured)
        // Of a dark, a middle and a bright grey and of a highlight. A VR stream's SDR white is 80 nits.
        for code in [60, 90, 120, 190] {
            let p = pow(Double(code) / 255, 1 / 78.84375)
            let light = pow((p - 0.8359375) / (18.8515625 - 18.6875 * p), 1 / 0.1593017578125) * 10000 / 80
            let sdr = Float(1.055 * pow(min(light, 1), 1 / 2.4) - 0.055)
            let eyes = try s.flat(SIMD3(repeating: Float(code) / 255), pq: true)
            try s.run(0.5, eyes: eyes)
            s.presenter.submit(eyes, renderPose: nil, trackingGeneration: nil)
            let panel = try s.refresh()[128 * 512 + 128].y
            if light > 1 { XCTAssertGreaterThan(panel, 0.8) } else { XCTAssertEqual(panel, sdr * 0.67, accuracy: 0.004) }
            assertClose(try s.mirrored()(SIMD2(0.5, 0.5)), SIMD3(repeating: sdr), "PQ \(code)")
        }
        // The next picture is SDR again, and the panel is still in HDR light or black.
        s.presenter.submit(try s.flat(SIMD3(repeating: 0.5)), renderPose: nil, trackingGeneration: nil)
        assertClose(try s.mirrored()(SIMD2(0.5, 0.5)), SIMD3(repeating: 0.5))
        // A flat game's SDR white is 203 nits.
        s.presenter.submitRoomScreen(try s.flat(SIMD3(repeating: 0.58069), pq: true))
        s.presenter.setRoomScreen(.shown)
        try s.run(1, eyes: try s.flat(SIMD3(repeating: 0.6)))
        assertClose(try s.mirrored()(Stage.ahead), .one)
    }

    /// The pictures are in the headset's own codes. Read in the colour space the mirror's layer carries,
    /// they are the game's colours again.
    func testTheLayerNamesTheColoursItGets() throws {
        let own = try VrPanelTests.profile(VrPanelTests.headsetPrimaries, curve: VrPanelTests.srgbCurve)
        for panel in [nil, own] {
            let s = try Stage(panel: panel)
            let view = try XCTUnwrap(VrMirrorView(presenter: s.presenter))
            let space = try XCTUnwrap(view.picture.colorspace)
            XCTAssertEqual(space, s.presenter.layer.colorspace)
            XCTAssertEqual(space == VrPanel.srgb.space, panel == nil)
            for colour in [SIMD3<Float>(0.8, 0.4, 0.2), SIMD3(0.2, 0.6, 0.4), .one] {
                s.presenter.submit(try s.flat(colour), renderPose: nil, trackingGeneration: nil)
                try s.refresh()
                let shown = try s.mirrored()(SIMD2(0.5, 0.5))
                let seen = try XCTUnwrap(VrPanel.convert(SIMD3<Double>(shown), from: space, to: VrPanel.srgb.space))
                assertClose(SIMD3<Float>(seen), colour)
            }
        }
    }

    // MARK: The headset comes first

    /// A refresh leaves its scene behind only when nobody reads the last one; it never waits.
    func testARefreshDoesNotWaitForTheMirror() throws {
        let s = try Stage(), done = DispatchSemaphore(value: 0)
        try s.refresh()
        s.presenter.lastScene.withLockUnchecked { scene in
            let before = scene?.target
            Thread.detachNewThread {
                _ = try? s.refresh()
                done.signal()
            }
            XCTAssertEqual(done.wait(timeout: .now() + 5), .success)
            XCTAssertEqual(scene?.target, before)
        }
        // Lets a refresh that did wait end before its presenter goes.
        Thread.sleep(forTimeInterval: 0.1)
    }

    /// Every pixel of every refresh is the same with a mirror that draws after each one and without.
    func testTheRefreshesAreTheSameWithAMirror() throws {
        let alone = try Stage(), watched = try Stage()
        let view = try XCTUnwrap(VrMirrorView(presenter: watched.presenter))
        view.frame = NSRect(x: 0, y: 0, width: 210, height: 200)
        for s in [alone, watched] {
            s.presenter.submitRoomScreen(try s.flat(SIMD3(0.9, 0.3, 0.1)))
            s.presenter.setRoomScreen(.shown)
            s.presenter.say(VrWords(body: "HHHH", overGame: true))
        }
        var time = CACurrentMediaTime(), mirrored = 0
        for i in 0..<40 {
            if i % 3 == 0 {
                for s in [alone, watched] { s.presenter.submit(try ramps(s), renderPose: nil, trackingGeneration: nil) }
            }
            time += 0.02
            let both = try [alone, watched].map { s in
                try VrPresenterTests.draw(s.renderer, view: .origin, room: .zero, size: (512, 256)) { cb, target in
                    _ = s.presenter.draw(cb, into: target, now: time, target: time)
                }
            }
            XCTAssertTrue(both[0] == both[1], "refresh \(i)")
            if let cb = view.draw(into: try target(watched.renderer), visible: true, at: time) {
                mirrored += 1
                cb.commit()
                cb.waitUntilCompleted()
                XCTAssertNil(cb.error)
            }
        }
        XCTAssertGreaterThan(mirrored, 30)
    }

    private func target(_ r: VrRenderer) throws -> MTLTexture {
        let d = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: VrRenderer.pixelFormat, width: 210, height: 200, mipmapped: false)
        d.usage = .renderTarget
        d.storageMode = .private
        return try XCTUnwrap(r.device.makeTexture(descriptor: d))
    }

    // MARK: Its view

    /// The picture keeps its shape in a view of any other, and has as many pixels as it covers. In a
    /// window that is not on screen its display link stands still, and it leaves with the window.
    func testThePictureKeepsItsShape() throws {
        let s = try Stage(), view = try XCTUnwrap(VrMirrorView(presenter: s.presenter))
        XCTAssertNil(view.link)
        let window = NSWindow(contentRect: .zero, styleMask: .borderless, backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentView = NSView()
        window.contentView?.addSubview(view)
        XCTAssertEqual(view.link?.isPaused, true)
        XCTAssertEqual(view.link?.preferredFrameRateRange.maximum, 60)
        let shape = s.mirror.shape.width / s.mirror.shape.height
        XCTAssertEqual(shape, 1.05, accuracy: 0.01)
        for (w, h) in [(1000.0, 400.0), (300, 700), (420, 400)] {
            view.frame = NSRect(x: 0, y: 0, width: w, height: h)
            window.contentView?.layoutSubtreeIfNeeded()
            let at = view.picture.frame
            XCTAssertEqual(at.width / at.height, shape, accuracy: 1e-6)
            XCTAssertEqual(max(at.width / w, at.height / h), 1, accuracy: 1e-6, "as large as fits")
            XCTAssertEqual(at.midX, w / 2, accuracy: 1e-6)
            XCTAssertEqual(at.midY, h / 2, accuracy: 1e-6)
            let scale = window.backingScaleFactor
            XCTAssertEqual(view.picture.drawableSize.width, at.width * scale, accuracy: 0.51)
            XCTAssertEqual(view.picture.drawableSize.height, at.height * scale, accuracy: 0.51)
        }
        view.removeFromSuperview()
        XCTAssertNil(view.link)
    }

    /// Nothing before the first refresh, nothing unseen, one picture at a time, and nothing once the
    /// presenter is gone, which the view does not keep.
    func testTheViewDrawsWhatTheRuleAllows() throws {
        var s: Stage? = try Stage()
        let view = try XCTUnwrap(VrMirrorView(presenter: s!.presenter)), target = try target(s!.renderer)
        XCTAssertNil(view.draw(into: target, visible: true, at: 1))
        try s!.refresh()
        XCTAssertNil(view.draw(into: target, visible: false, at: 2))
        let first = try XCTUnwrap(view.draw(into: target, visible: true, at: 3))
        try s!.refresh()
        XCTAssertNil(view.draw(into: target, visible: true, at: 4), "the first is still under way")
        first.commit()
        first.waitUntilCompleted()
        try s!.refresh()
        let second = try XCTUnwrap(view.draw(into: target, visible: true, at: 5))
        second.commit()
        second.waitUntilCompleted()
        try s!.refresh()
        weak let presenter = s!.presenter
        s = nil
        XCTAssertNil(presenter)
        XCTAssertNil(view.draw(into: target, visible: true, at: 6))
    }
}
#endif
