// The panel's change between SDR light and HDR light: the switch over made-up times, and what the
// presenter draws through it, off screen.

#if os(macOS)
import Metal
import QuartzCore
import simd
import XCTest
@testable import PunktfunkKit

final class VrLightTests: XCTestCase {
    static let measured = VrHdr(sdrLevel: 12, white: 0.67, settleS: 0.1, peakOverSdrWhite: 2.4)
    private static let period = 1.0 / 90

    /// A panel and a headset at 90 Hz over made-up times. The headset took its SDR level at 0. A refresh is encoded `lead` before it is
    /// shown and takes a period to reach the whole panel. Its confirmation comes 3 ms after it is
    /// shown, and the headset answers a request in 2 ms.
    private struct Rig {
        var lights: VrLightSwitch
        /// The light whose level the headset has, and since when.
        var level = (light: VrLight.sdr, since: 0.0)
        var refuses: VrLight?
        var confirms = true
        var lead = VrLightTests.period
        var time = 0.0
        var steps: [VrLightSwitch.Step] = []
        var asked: [(VrLight, at: Double)] = []
        private var answer: (Bool, at: Double)?
        private var shown: [(at: Double, black: Bool)] = []
        private var litUntil = 0.0

        init(settleS: Double = 0.1, fixed: Bool = false) {
            lights = VrLightSwitch(settleS: settleS, taken: fixed ? nil : 0)
            if fixed { level.since = -1 }
        }

        /// The display stands still for `refreshes`: what it was about to show comes that much later.
        mutating func hang(_ refreshes: Int) {
            let late = Double(refreshes) * period
            time += late
            litUntil += late
            for i in shown.indices { shown[i].at += late }
        }

        mutating func refresh(_ frame: VrLight?, file: StaticString = #filePath, line: UInt = #line) {
            let now = time, target = now + lead
            if let due = answer, due.at <= now {
                answer = nil
                if due.0 { level = (asked.last!.0, due.at) }
                lights.answered(due.0, at: due.at)
            }
            for s in shown where s.at + 0.003 <= now && s.black && confirms { lights.blackShown(at: s.at) }
            shown.removeAll { $0.at + 0.003 <= now }
            let step = lights.refresh(frame, now: now, target: target, period: period)
            steps.append(step)
            switch step {
            case .show(let light):
                XCTAssertEqual(light, level.light, "a picture only at its own level, \(now)", file: file, line: line)
                XCTAssertGreaterThanOrEqual(target - level.since, lights.settleS, "settled, \(now)", file: file, line: line)
                XCTAssertNil(answer, "a picture while a level is on its way", file: file, line: line)
                litUntil = target + 2 * period
            case .black(let ask):
                if let ask {
                    XCTAssertNil(answer, "one request at a time", file: file, line: line)
                    XCTAssertGreaterThanOrEqual(now, litUntil - 1e-9, "a level under a picture", file: file, line: line)
                    asked.append((ask, now))
                    answer = (ask != refuses, now + 0.002)
                }
            }
            shown.append((target, step.isBlack))
            time += period
        }

        mutating func run(_ frame: VrLight?, _ refreshes: Int) { for _ in 0..<refreshes { refresh(frame) } }
        private var period: Double { VrLightTests.period }
    }

    func testTheLevelChangesBehindBlack() {
        var rig = Rig()
        rig.run(nil, 5)
        rig.run(.sdr, 20)
        XCTAssertTrue(rig.asked.isEmpty)
        // The level sent at the start shows after 100 ms: the ninth refresh is the first one later.
        XCTAssertEqual(rig.steps.map(\.isBlack), (0..<25).map { $0 < 8 })
        rig.steps = []
        rig.run(.hdr, 40)
        XCTAssertEqual(rig.asked.map(\.0), [.hdr])
        XCTAssertEqual(rig.steps.last, .show(.hdr))
        // The level goes out with the third black refresh, once the first one is on the panel, and
        // shows 102 ms later: 122 ms of black for a level that takes 100.
        XCTAssertEqual(rig.steps.filter(\.isBlack).count, 11)
        rig.run(.sdr, 40)
        XCTAssertEqual(rig.asked.map(\.0), [.hdr, .sdr])
        XCTAssertEqual(rig.steps.last, .show(.sdr))
    }

    /// The room alone keeps the light it is in: a stall is no end of HDR.
    func testTheRoomChangesNoLight() {
        var rig = Rig()
        rig.run(.hdr, 40)
        rig.run(nil, 400)
        XCTAssertEqual(rig.asked.map(\.0), [.hdr])
        XCTAssertEqual(rig.steps.suffix(400), ArraySlice(repeating: .show(.hdr), count: 400))
    }

    /// A single picture of the other light, gone again before the level went out, sends none. One
    /// gone while the level settles has the level before sent again, still behind the same black.
    func testALightThatDoesNotLastGoesBack() {
        var rig = Rig()
        rig.run(.sdr, 12)
        rig.run(.hdr, 2)
        rig.run(.sdr, 3)
        XCTAssertTrue(rig.asked.isEmpty)
        XCTAssertEqual(rig.steps.last, .show(.sdr))
        rig.run(.hdr, 8)
        XCTAssertEqual(rig.asked.map(\.0), [.hdr])
        let before = rig.steps.count
        rig.run(.sdr, 30)
        XCTAssertEqual(rig.asked.map(\.0), [.hdr, .sdr])
        XCTAssertFalse(rig.steps[before...].contains(.show(.hdr)))
        XCTAssertEqual(rig.steps.last, .show(.sdr))
    }

    /// A level the headset refuses leaves every later picture in the light before, HDR ones cut at
    /// white, SDR ones at HDR's white; a frame converted for the other light is never drawn.
    func testARefusedLevelKeepsTheLight() {
        for (refused, kept) in [(VrLight.hdr, VrLight.sdr), (.sdr, .hdr)] {
            var rig = Rig()
            rig.run(kept, 40)
            rig.refuses = refused
            rig.run(refused, 60)
            XCTAssertEqual(rig.asked.last?.0, refused)
            XCTAssertTrue(rig.steps.suffix(50).allSatisfy(\.isBlack), "its frame is in codes of the refused light")
            let asked = rig.asked.count
            for pq in [true, false] { XCTAssertEqual(rig.lights.light(pq: pq), kept) }
            rig.run(rig.lights.light(pq: refused == .hdr), 100)
            XCTAssertEqual(rig.steps.suffix(100), ArraySlice(repeating: .show(kept), count: 100))
            XCTAssertEqual(rig.asked.count, asked, "not asked for again")
        }
    }

    func testWithoutLevelsNothingEverGoesBlack() {
        var rig = Rig(fixed: true)
        for pq in [false, true, false] { rig.run(rig.lights.light(pq: pq), 30) }
        XCTAssertTrue(rig.asked.isEmpty)
        XCTAssertEqual(rig.steps, Array(repeating: .show(.sdr), count: 90))
    }

    /// A display that reports no presents does not stay black. One that hangs as the black begins
    /// still shows the last picture, for however long: `Rig.refresh` checks that no level goes out.
    func testBlackThatIsNeverConfirmedGoesOn() {
        for hang in [0, 10, 200] {
            var rig = Rig()
            rig.confirms = false
            rig.run(.sdr, 12)
            rig.run(.hdr, 1)
            rig.hang(hang)
            rig.run(.hdr, 40)
            XCTAssertEqual(rig.asked.map(\.0), [.hdr])
            XCTAssertEqual(rig.steps.last, .show(.hdr))
        }
    }

    /// Any order of pictures: `Rig.refresh` checks each refresh, and two fifths of a second without a
    /// change always end in a picture.
    func testAnyOrderOfPicturesKeepsTheRules() {
        var seed = Seeded(state: 1)
        for _ in 0..<300 {
            var rig = Rig(settleS: Double.random(in: 0...0.15, using: &seed))
            rig.lead = Self.period * Double.random(in: 0.2...3, using: &seed)
            rig.confirms = Int.random(in: 0..<4, using: &seed) > 0
            let refuses = [nil, nil, VrLight.hdr, .sdr].randomElement(using: &seed)!
            for _ in 0..<30 {
                // A refusal from the start would keep the light the rig begins in.
                if rig.steps.count > 100 { rig.refuses = refuses }
                let pq = [nil, true, false].randomElement(using: &seed)!
                for _ in 0..<Int.random(in: 1...12, using: &seed) { rig.refresh(pq.map { rig.lights.light(pq: $0) }) }
                if Int.random(in: 0..<8, using: &seed) == 0 { rig.hang(Int.random(in: 1...30, using: &seed)) }
            }
            for _ in 0..<36 { rig.refresh(rig.lights.light(pq: true)) }
            XCTAssertFalse(rig.steps.last!.isBlack)
        }
    }

    func testALightsLevelAndWhite() {
        XCTAssertEqual([VrLight.sdr, .hdr].map(Self.measured.level), [12, 31])
        XCTAssertEqual([VrLight.sdr, .hdr].map(Self.measured.white), [1, 0.67])
        var unknown = Self.measured
        unknown.sdrLevel = nil
        XCTAssertEqual([VrLight.sdr, .hdr].map(unknown.level), [nil, nil])
    }

    // MARK: The presenter

    /// A presenter without a lens, and what it asked the headset for.
    private final class Drawn {
        let presenter: VrPresenter
        private let renderer: VrRenderer
        private(set) var asked: [VrLight] = []
        private(set) var answer: ((Bool) -> Void)?

        init(levels: Bool) throws {
            renderer = try XCTUnwrap(
                VrRenderer(optics: VrPresenterTests.optics, meshes: VrPresenterTests.plainMeshes), "no Metal device")
            presenter = VrPresenter(tracker: try XCTUnwrap(Psvr2Tracker()), renderer: renderer, hdr: VrLightTests.measured)
            presenter.follow(levels ? { [unowned self] light, then in
                asked.append(light)
                answer = then
            } : nil)
        }

        /// A picture of one colour, in the codes of its own curve.
        func submit(_ code: Float, pq: Bool) throws {
            let p = try VrPresenterTests.frame(renderer.device, eye: 64) { _, _, _ in SIMD3(repeating: code) }
            presenter.submit(.planar(WaveletPlanes(y: p.y, cb: p.cb, cr: p.cr, csc: p.csc, pq: pq)),
                             renderPose: nil, trackingGeneration: nil)
        }

        /// One refresh: the middle of the left eye, and its upper rim, where the frame has faded into
        /// the room. `shown` is what hears of its present.
        func refresh(at now: CFTimeInterval = CACurrentMediaTime())
            throws -> (frame: Float, room: Float, black: Bool, shown: MTLDrawablePresentedHandler) {
            var shown: MTLDrawablePresentedHandler = { _ in }
            let px = try VrPresenterTests.draw(renderer, view: .origin, room: .zero, size: (256, 128)) { cb, target in
                shown = self.presenter.draw(cb, into: target, now: now, target: now + VrLightTests.period).shown
            }
            return (px[64 * 256 + 64].x, px[64].y, px.allSatisfy { $0 == .zero }, shown)
        }

        /// Submits and refreshes until a picture shows.
        func lit(_ submit: () throws -> Void) throws -> (frame: Float, room: Float) {
            let end = Date() + 10
            while Date() < end {
                try submit()
                let r = try refresh()
                if !r.black { return (r.frame, r.room) }
            }
            throw VrTimeout()
        }
    }

    /// A drawable that only says when it was shown.
    final class FakeDrawable: NSObject, MTLDrawable {
        let presentedTime: CFTimeInterval
        let drawableID = 0
        init(shown time: CFTimeInterval) { presentedTime = time }
        func present() {}
        func present(at presentationTime: CFTimeInterval) {}
        func present(afterMinimumDuration duration: CFTimeInterval) {}
        func addPresentedHandler(_ block: @escaping MTLDrawablePresentedHandler) {}
    }

    /// A white frame in PQ over the room, drawn through the change and back: black until the headset
    /// has answered and the level has settled, then the frame and the room both at HDR's white.
    func testThePresenterDrawsTheFrameAndTheRoomAtOneWhite() throws {
        let d = try Drawn(levels: true)
        // PQ's code for 80 nits, SDR white.
        func white(pq: Bool) throws { try d.submit(pq ? 0.4863 : 1, pq: pq) }
        /// The first picture after the headset took a level, no sooner than it has settled.
        func settled(_ pq: Bool, since taken: CFTimeInterval) throws -> (frame: Float, room: Float) {
            let first = try d.lit { try white(pq: pq) }
            XCTAssertGreaterThanOrEqual(CACurrentMediaTime() + Self.period - taken, Self.measured.settleS)
            return first
        }
        func change(_ pq: Bool) throws -> (frame: Float, room: Float) {
            let before = d.asked.count, end = Date() + 10
            while d.asked.count == before, Date() < end {
                try white(pq: pq)
                XCTAssertTrue(try d.refresh().black, "black until the level is asked for")
            }
            try white(pq: pq)
            XCTAssertTrue(try d.refresh().black, "black until the headset answers")
            let answered = CACurrentMediaTime()
            d.answer?(true)
            return try settled(pq, since: answered)
        }
        let start = CACurrentMediaTime()
        let sdr = try settled(false, since: start)
        XCTAssertEqual(sdr.frame, 1)
        XCTAssertGreaterThan(sdr.room, 0.03)
        let hdr = try change(true)
        XCTAssertEqual(hdr.frame, 0.67, accuracy: 0.004)
        XCTAssertEqual(hdr.room, sdr.room * 0.67, accuracy: 0.001)
        let back = try change(false)
        XCTAssertEqual(back.frame, 1)
        XCTAssertEqual(back.room, sdr.room)
        XCTAssertEqual(d.asked, [.hdr, .sdr])
    }

    /// The level goes out once the display says that the black was shown. The present of the picture
    /// before it, however late, says nothing of the kind. A black that is the first picture shown
    /// renews the display's mode as any other does.
    func testTheLevelWaitsForTheDisplayToShowBlack() throws {
        // Past the start's settling, and soon enough that no frame is too old to draw.
        let d = try Drawn(levels: true), start = CACurrentMediaTime() + 0.12
        func refresh(_ i: Double) throws -> MTLDrawablePresentedHandler {
            try d.submit(0.4863, pq: i > 0)
            let r = try d.refresh(at: start + i * Self.period)
            XCTAssertEqual(r.black, i > 0)
            return r.shown
        }
        func shown(_ i: Double) -> FakeDrawable { FakeDrawable(shown: start + i * Self.period) }
        let lit = try refresh(0), black = try refresh(1)
        lit(shown(1.9))
        _ = try refresh(2)
        _ = try refresh(3)
        XCTAssertTrue(d.asked.isEmpty)
        d.presenter.display = VrDisplay.Taken(id: 0xFFFF_FFF1, restore: nil)
        defer { d.presenter.display = nil }
        let renewed = expectation(description: "the mode is renewed")
        d.presenter.renew = { _ in renewed.fulfill() }
        d.presenter.tally.refreshed(at: start, target: start, drawable: 0, poseAgeMs: nil, predictionMs: 10, cpuMs: 0)
        black(shown(2.9))
        _ = try refresh(4)
        XCTAssertEqual(d.asked, [.hdr])
        wait(for: [renewed], timeout: 10)
    }

    /// The last frame before a refused level is in the refused light's codes. Once it is too old to
    /// draw, the room shows in the light that stayed.
    func testARefusedFrameThatIsTooOldLeavesTheRoom() throws {
        let d = try Drawn(levels: true)
        try d.submit(0.4863, pq: true)
        _ = try d.refresh()
        XCTAssertEqual(d.asked, [.hdr], "at once: the panel is still black from the start")
        d.answer?(false)
        let r = try d.refresh(at: CACurrentMediaTime() + 10)
        XCTAssertFalse(r.black)
        XCTAssertGreaterThan(r.room, 0.03)
    }

    /// A picture's depth says nothing of its light: one of 10-bit SDR keeps its codes and the level.
    func testATenBitSdrPictureAsksForNoLevel() throws {
        let d = try Drawn(levels: true), device = try XCTUnwrap(MTLCreateSystemDefaultDevice())
        let code = 700
        let planes = try (0..<3).map { _ in
            let t = try XCTUnwrap(device.makeTexture(descriptor: .texture2DDescriptor(
                pixelFormat: .r16Unorm, width: 128, height: 64, mipmapped: false)))
            let px = [UInt16](repeating: UInt16(Double(code) / 1023 * 65535), count: 128 * 64)
            t.replace(region: MTLRegionMake2D(0, 0, 128, 64), mipmapLevel: 0, withBytes: px, bytesPerRow: 256)
            return t
        }
        let pass = CscUniform(r0: SIMD4(1, 0, 0, 0), r1: SIMD4(0, 1, 0, 0), r2: SIMD4(0, 0, 1, 0))
        let picture = WaveletPlanes(y: planes[0], cb: planes[1], cr: planes[2], csc: pass, pq: false)
        XCTAssertTrue(picture.tenBitSDR)
        let r = try d.lit { d.presenter.submit(.planar(picture), renderPose: nil, trackingGeneration: nil) }
        XCTAssertEqual(r.frame * 1023, Float(code), accuracy: 1)
        XCTAssertTrue(d.asked.isEmpty)
    }

    /// With no way to set a level, an HDR picture shows at once, cut at white.
    func testThePresenterWithoutLevelsCutsHdrAtWhite() throws {
        let d = try Drawn(levels: false)
        for (code, want) in [(Float(0.4863), Float(1)), (0.75, 1), (0.3, 0.394)] {
            try d.submit(code, pq: true)
            XCTAssertEqual(try d.refresh().frame, want, accuracy: 0.004, "PQ \(code)")
        }
    }
}

/// The same numbers in each run (SplitMix64).
private struct Seeded: RandomNumberGenerator {
    var state: UInt64
    mutating func next() -> UInt64 {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }
}

private extension VrLightSwitch.Step {
    var isBlack: Bool { if case .black = self { true } else { false } }
}
#endif
