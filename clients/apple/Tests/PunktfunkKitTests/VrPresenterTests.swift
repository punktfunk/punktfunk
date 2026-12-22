// The VR presenter without a headset: which display mode it takes, how it counts refreshes, and
// what the waiting room looks like through the lenses, drawn offscreen.

#if os(macOS)
import ImageIO
import Metal
import simd
import XCTest
@testable import PunktfunkKit

extension VrView {
    /// The head level at a standing player's eye height, as the tracker answers it.
    static let standing = VrView(position: SIMD3(0, 1.6, 0), orientation: origin.orientation)
}

final class VrPresenterTests: XCTestCase {
    /// The call that puts the headset on the desktop acts on this choice: another display must
    /// never come out of it.
    func testOnlyTheHeadsetIsChosenAmongTheDisplays() {
        let desk: VrDisplay.Row = (1, 0x10AC, 0xA0C4)
        let sonyTv: VrDisplay.Row = (2, VrDisplay.vendor, 0x0504)
        let sameModel: VrDisplay.Row = (3, 0x10AC, VrDisplay.model)
        let headset: VrDisplay.Row = (4, VrDisplay.vendor, VrDisplay.model)
        XCTAssertNil(VrDisplay.headset(among: []))
        XCTAssertNil(VrDisplay.headset(among: [desk, sonyTv, sameModel]))
        XCTAssertEqual(VrDisplay.headset(among: [desk, sonyTv, sameModel, headset]), 4)
        XCTAssertEqual(VrDisplay.headset(among: [headset, desk]), 4)
    }

    private func mode(_ w: Int, _ h: Int, points: Int, _ hz: Double, current: Bool = false) -> VrDisplay.ModeFacts {
        VrDisplay.ModeFacts(pixelWidth: w, pixelHeight: h, width: points, hz: hz, current: current)
    }

    /// The headset's list as macOS 27.3 gives it, trimmed: a scaled and a native 4000 × 2040 at
    /// each rate.
    private lazy var modes = [
        mode(3840, 1958, points: 1920, 120), mode(4000, 2040, points: 2000, 120),
        mode(4000, 2040, points: 2000, 90), mode(4096, 2088, points: 2048, 90),
        mode(4000, 2040, points: 4000, 120), mode(4000, 2040, points: 4000, 90),
        mode(2000, 1020, points: 1000, 90),
    ]

    func testTheModeIsThePanelsSizeAtTheAskedRate() {
        XCTAssertEqual(VrDisplay.pick(modes, hz: 90), 5, "the native 90 Hz mode over the scaled one")
        XCTAssertEqual(VrDisplay.pick(modes, hz: 120), 4)
        XCTAssertNil(VrDisplay.pick(modes, hz: 60))
        XCTAssertNil(VrDisplay.pick(modes.filter { $0.pixelWidth != 4000 }, hz: 90))
    }

    /// 120 where the display has the panel's own size at that rate, whole or 120/1.001, else 90.
    func testASessionRunsAt120WhereTheDisplayOffersIt() {
        XCTAssertEqual(VrDisplay.rate(modes), 120)
        let measured = [mode(4000, 2040, points: 4000, 119.88), mode(4000, 2040, points: 4000, 89.91)]
        XCTAssertEqual(VrDisplay.rate(measured), 120)
        XCTAssertEqual(VrDisplay.rate(measured, asked: "90"), 90)
        XCTAssertEqual(VrDisplay.rate(Array(measured.reversed())), 120, "whatever the order")
        XCTAssertEqual(VrDisplay.rate(modes.filter { $0.hz == 90 }), 90)
        let otherSize = modes.filter { $0.hz == 90 || $0.pixelWidth != 4000 }
        XCTAssertEqual(VrDisplay.rate(otherSize), 90, "120 in another size is no mode for the panel")
        XCTAssertEqual(VrDisplay.rate([mode(4000, 2040, points: 4000, 119)]), 90)
        XCTAssertEqual(VrDisplay.rate([]), 90)
        var now90 = modes
        now90[5].current = true
        XCTAssertEqual(VrDisplay.rate(now90), 120, "the rate it runs at now decides nothing")
    }

    /// `PUNKTFUNK_VR_HZ` picks one of the offered rates; anything else leaves the display's own.
    func testTheDiagnosticSwitchPicksAnOfferedRateOnly() {
        XCTAssertEqual(VrDisplay.rate(modes, asked: "90"), 90)
        XCTAssertEqual(VrDisplay.rate(modes, asked: "120"), 120)
        let only90 = modes.filter { $0.hz == 90 }
        XCTAssertEqual(VrDisplay.rate(only90, asked: "120"), 90)
        let only120 = modes.filter { $0.hz == 120 }
        XCTAssertEqual(VrDisplay.rate(only120, asked: "90"), 120)
        for no in ["", "fast", "0", "-90", "119.88", "60"] {
            XCTAssertEqual(VrDisplay.rate(modes + [mode(4000, 2040, points: 4000, 60)], asked: no), 120, no)
            XCTAssertEqual(VrDisplay.rate(only90, asked: no), 90, no)
        }
    }

    /// The time between refreshes is the panel's, not that of the mode's whole hertz.
    func testTheRefreshPeriodIsThePanelsOwn() throws {
        XCTAssertEqual(try VrPresenter.period(refreshHz: 120), 1 / 119.88, accuracy: 1e-12)
        XCTAssertEqual(try VrPresenter.period(refreshHz: 90), 1 / 90.0)
        XCTAssertThrowsError(try VrPresenter.period(refreshHz: 60)) {
            XCTAssertEqual($0 as? VrPresenterError, .badRate(60))
        }
    }

    func testTheCurrentModeIsKeptWhenItFits() {
        var m = modes
        m[2].current = true
        XCTAssertEqual(VrDisplay.pick(m, hz: 90), 2, "no mode change, nothing to restore")
        m[2].current = false
        m[0].current = true
        XCTAssertEqual(VrDisplay.pick(m, hz: 90), 5, "a current mode of another size is changed")
    }

    func testAPresentGapOfNRefreshesMissesNMinusOne() {
        let tally = VrTally()
        tally.reset(period: 0.01)
        for (i, t) in [1.00, 1.01, 1.02, 1.05, 1.06, 1.08, 1.09].enumerated() {
            tally.refreshed(at: t - 0.009, target: t, drawable: i, poseAgeMs: 30, predictionMs: 12, cpuMs: 0.2)
            tally.presented(i, at: t)
        }
        tally.presented(99, at: 0)
        let s = tally.snapshot()
        XCTAssertEqual(s.presented, 7)
        XCTAssertEqual(s.dropped, 1)
        XCTAssertEqual(s.missedRefreshes, 3, "two missed before 1.05, one before 1.08")
        XCTAssertEqual(s.missedAt.count, 2)
        XCTAssertEqual(s.missedAt[0], 0.05, accuracy: 1e-9)
        XCTAssertEqual(s.lateCallbacks, 2)
        XCTAssertEqual(s.presentLagMs.max, 0, accuracy: 1e-9)
        XCTAssertEqual(s.poseAgeMs.median, 30, accuracy: 0.05)
        XCTAssertEqual(s.poseAgeMs.count, 7)
    }

    /// Draws the waiting room through the real lens meshes with the head level and checks it is
    /// dim, has a horizon brighter than the sky above it, and is dark outside the lenses.
    func testTheWaitingRoomIsDimAndHasAHorizon() throws {
        let r = try XCTUnwrap(VrRenderer(optics: Self.optics), "no Metal device")
        let px = try Self.draw(r, view: .standing, room: .zero)
        func at(_ x: Int, _ y: Int) -> SIMD3<Float> { px[y * VrDisplay.panelWidth + x] }
        let brightest = px.map { max($0.x, $0.y, $0.z) }.max() ?? 1
        XCTAssertLessThan(brightest, 0.25, "a dim room, not a bright field")
        XCTAssertEqual(at(0, 0), .zero, "the panel's corner lies outside the lens's picture")
        // The left eye's lens centre is near u = 0.6 of its half; the horizon crosses it.
        let column = (0..<1500).map { at(1200, $0).y }
        let horizon = column.indices.max { column[$0] < column[$1] }!
        XCTAssertTrue((900...1140).contains(horizon), "horizon at row \(horizon)")
        XCTAssertGreaterThan(column[horizon], column[300] + 0.02, "the horizon outshines the sky")
    }

    /// The room's floor and the pose the host gets share height 0: the captured headset, which
    /// lies on a desk, answers with the eyes 1.6 m above both.
    func testTheRoomsFloorIsTheSentPosesFloor() throws {
        let tracker = try XCTUnwrap(Psvr2Tracker())
        var last: Int64 = 0
        for (stream, ns, data) in try VrWrapperTests.still() where stream == 1 || stream == 2 {
            if stream == 1 { try tracker.feedMotion(data, arrivalNs: ns) } else { try tracker.feedPose(data, arrivalNs: ns) }
            last = ns
        }
        let pose = try XCTUnwrap(tracker.pose(at: last))
        let sent = VrStreamSession.state(pose, hostNs: 1, photonLatencyUs: 0, ipdMM: 63).c.head.position
        let floor = VrPresenter.roomCentre(under: pose.position)
        XCTAssertEqual(floor, SIMD3(sent.0, 0, sent.2))
        XCTAssertEqual(sent.1, 1.6, accuracy: 0.01)
    }

    /// `PUNKTFUNK_VR_PNG_DIR=<dir>` writes what the headset would show, for a person to look at:
    /// the left eye's waiting room before the lens correction, both eyes after it, and a test
    /// pattern drawn for a head 10° to the right of where it is now, before and after the lens.
    func testWritesWhatTheHeadsetShowsAsPNGs() throws {
        let dir = try Self.pngDir()
        let plain = try XCTUnwrap(VrRenderer(optics: Self.optics, meshes: Self.plainMeshes))
        let panel = (VrDisplay.panelWidth, VrDisplay.panelHeight)
        try Self.png(Self.leftHalf(Self.draw(plain, view: .standing, room: .zero)), size: (panel.0 / 2, panel.1),
                     to: dir.appendingPathComponent("a-room-left-eye-before-lens.png"))
        let lens = try XCTUnwrap(VrRenderer(optics: Self.optics))
        try Self.png(Self.draw(lens, view: .standing, room: .zero), size: panel,
                     to: dir.appendingPathComponent("b-room-both-eyes-after-lens.png"))

        let planes = try Self.frame(lens.device, eye: 1024, Self.pattern)
        let render = simd_quatf(angle: -10 * .pi / 180, axis: SIMD3(0, 1, 0))
        for (name, r) in [("c-pattern-turned-10deg-before-lens.png", plain), ("c-pattern-turned-10deg-after-lens.png", lens)] {
            let texture = try XCTUnwrap(r.convert(.planar(planes)))
            let draw = VrFrameDraw(
                texture: texture, toFrame: VrReprojection.toFrame(render: render, now: VrView.origin.orientation),
                weight: 1)
            try Self.png(Self.draw(r, view: .standing, room: .zero) { cb, target in
                r.encode(cb, into: target, view: .standing, room: .zero, frame: draw)
            }, size: panel, to: dir.appendingPathComponent(name))
        }
    }

    /// A grid every sixteenth of the eye, a cross where the eye looks straight ahead, and a tint
    /// that tells the eyes apart: red left, blue right.
    static func pattern(_ eye: Int, _ u: Float, _ v: Float) -> SIMD3<Float> {
        let t = optics.projection(eye == 0 ? .left : .right)
        let ahead = SIMD2(-t.x / (t.y - t.x), -t.z / (t.w - t.z))
        if abs(u - ahead.x) < 0.002 || abs(v - ahead.y) < 0.002 { return SIMD3(0.9, 0.9, 0.9) }
        let cell = SIMD2(u, v) * 16
        if min(abs(cell.x - cell.x.rounded()), abs(cell.y - cell.y.rounded())) < 0.03 { return SIMD3(0.55, 0.55, 0.55) }
        return eye == 0 ? SIMD3(0.3, 0.18, 0.18) : SIMD3(0.18, 0.18, 0.3)
    }

    static func pngDir() throws -> URL {
        guard let path = ProcessInfo.processInfo.environment["PUNKTFUNK_VR_PNG_DIR"] else {
            throw XCTSkip("set PUNKTFUNK_VR_PNG_DIR to write the VR presenter's pictures")
        }
        let dir = URL(fileURLWithPath: path, isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    static func leftHalf(_ px: [SIMD3<Float>]) -> [SIMD3<Float>] {
        let w = VrDisplay.panelWidth
        return (0..<VrDisplay.panelHeight).flatMap { px[($0 * w)..<($0 * w + w / 2)] }
    }

    /// Meshes whose lens picture is the panel itself: what each eye shows before the lens.
    static let plainMeshes = Psvr2Lens.Eye.allCases.map { _ in
        Psvr2Lens.grid(cols: 8, rows: 8) { u, v in
            Psvr2Lens.Sample(r: SIMD2(u, v), g: SIMD2(u, v), b: SIMD2(u, v))
        }
    }

    /// 8 bits a channel: enough to look at.
    static func png(_ px: [SIMD3<Float>], size: (Int, Int), to url: URL) throws {
        var bytes = [UInt8](repeating: 255, count: px.count * 4)
        for (i, p) in px.enumerated() {
            for c in 0..<3 { bytes[i * 4 + c] = UInt8((min(max(p[c], 0), 1) * 255).rounded()) }
        }
        let data = CFDataCreate(nil, bytes, bytes.count)!
        let image = try XCTUnwrap(CGImage(
            width: size.0, height: size.1, bitsPerComponent: 8, bitsPerPixel: 32,
            bytesPerRow: size.0 * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
            provider: CGDataProvider(data: data)!, decode: nil, shouldInterpolate: false,
            intent: .defaultIntent))
        let dest = try XCTUnwrap(CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil))
        CGImageDestinationAddImage(dest, image, nil)
        XCTAssertTrue(CGImageDestinationFinalize(dest))
    }

    /// A side-by-side frame of two square `eye`-pixel eyes, coloured by `rgb(eye, u, v)` at each
    /// pixel centre. Its planes hold R, G and B, and its rows pass them through.
    static func frame(_ device: MTLDevice, eye: Int,
                      _ rgb: (Int, Float, Float) -> SIMD3<Float>) throws -> WaveletPlanes {
        let w = eye * 2
        var bytes = [[UInt8]](repeating: [UInt8](repeating: 0, count: w * eye), count: 3)
        for y in 0..<eye {
            for x in 0..<w {
                let c = rgb(x / eye, (Float(x % eye) + 0.5) / Float(eye), (Float(y) + 0.5) / Float(eye))
                for p in 0..<3 { bytes[p][y * w + x] = UInt8((min(max(c[p], 0), 1) * 255).rounded()) }
            }
        }
        let planes = try bytes.map { b in
            let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .r8Unorm, width: w, height: eye, mipmapped: false)
            let t = try XCTUnwrap(device.makeTexture(descriptor: d))
            t.replace(region: MTLRegionMake2D(0, 0, w, eye), mipmapLevel: 0, withBytes: b, bytesPerRow: w)
            return t
        }
        let pass = CscUniform(r0: SIMD4(1, 0, 0, 0), r1: SIMD4(0, 1, 0, 0), r2: SIMD4(0, 0, 1, 0))
        return WaveletPlanes(y: planes[0], cb: planes[1], cr: planes[2], csc: pass, pq: false)
    }

    static let optics = Psvr2Optics(
        distortion: Psvr2Distortion(params: Psvr2LensTests.measured, version: 4), ipdMM: 64)

    /// One refresh drawn into an offscreen texture, read back as 0...1 RGB, row by row.
    static func draw(_ r: VrRenderer, view: VrView, room: SIMD3<Float>,
                     size: (Int, Int) = (VrDisplay.panelWidth, VrDisplay.panelHeight),
                     encode: ((MTLCommandBuffer, MTLTexture) -> Void)? = nil) throws -> [SIMD3<Float>] {
        let d = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: VrRenderer.pixelFormat, width: size.0, height: size.1, mipmapped: false)
        d.usage = [.renderTarget, .shaderRead]
        d.storageMode = .managed
        let target = try XCTUnwrap(r.device.makeTexture(descriptor: d))
        let cb = try XCTUnwrap(r.queue.makeCommandBuffer())
        if let encode { encode(cb, target) } else { r.encode(cb, into: target, view: view, room: room) }
        let blit = try XCTUnwrap(cb.makeBlitCommandEncoder())
        blit.synchronize(resource: target)
        blit.endEncoding()
        cb.commit()
        cb.waitUntilCompleted()
        XCTAssertNil(cb.error)
        var words = [UInt32](repeating: 0, count: size.0 * size.1)
        target.getBytes(&words, bytesPerRow: size.0 * 4, from: MTLRegionMake2D(0, 0, size.0, size.1), mipmapLevel: 0)
        // bgr10a2: blue in bits 0-9, green 10-19, red 20-29.
        return words.map {
            SIMD3(Float(($0 >> 20) & 0x3FF), Float(($0 >> 10) & 0x3FF), Float($0 & 0x3FF)) / 1023
        }
    }
}
#endif
