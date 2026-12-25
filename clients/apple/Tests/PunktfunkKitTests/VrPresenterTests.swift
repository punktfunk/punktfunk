// The VR presenter without a headset: which display mode it takes, how it counts refreshes, and
// what the waiting room looks like through the lenses, drawn offscreen.

#if os(macOS)
import CoreText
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

    /// 120 where the display has the panel's own size at that rate, whole or 120/1.001; else 90.
    func testASessionRunsAt120WhereOffered() {
        XCTAssertEqual(VrDisplay.rate(modes), 120)
        let measured = [mode(4000, 2040, points: 4000, 119.88), mode(4000, 2040, points: 4000, 89.91)]
        XCTAssertEqual(VrDisplay.rate(measured), 120)
        XCTAssertEqual(VrDisplay.rate(measured.reversed()), 120, "whatever the order")
        let otherSize = modes.filter { $0.hz == 90 || $0.pixelWidth != 4000 }
        XCTAssertEqual(VrDisplay.rate(otherSize), 90, "120 in another size is no mode for the panel")
        XCTAssertEqual(VrDisplay.rate([mode(4000, 2040, points: 4000, 119)]), 90)
        XCTAssertEqual(VrDisplay.rate(modes.filter { $0.hz == 90 }), 90, "the only rate it can run")
        XCTAssertEqual(VrDisplay.rate(modes.filter { $0.hz == 120 }), 120)
        XCTAssertEqual(VrDisplay.rate([]), 90)
        var now90 = modes
        now90[5].current = true
        XCTAssertEqual(VrDisplay.rate(now90), 120, "the rate it runs at now decides nothing")
    }

    /// `PUNKTFUNK_VR_HZ` picks one of the offered rates; anything else leaves the choice as it is.
    func testTheDiagnosticSwitchPicksAnOfferedRateOnly() {
        XCTAssertEqual(VrDisplay.rate(modes, asked: "90"), 90)
        XCTAssertEqual(VrDisplay.rate(modes, asked: "120"), 120)
        let only90 = modes.filter { $0.hz == 90 }
        let only120 = modes.filter { $0.hz == 120 }
        XCTAssertEqual(VrDisplay.rate(only90, asked: "90"), 90)
        XCTAssertEqual(VrDisplay.rate(only90, asked: "120"), 90)
        XCTAssertEqual(VrDisplay.rate(only120, asked: "90"), 120)
        XCTAssertEqual(VrDisplay.rate(only120, asked: "120"), 120)
        XCTAssertEqual(VrDisplay.rate([], asked: "90"), 90)
        XCTAssertEqual(VrDisplay.rate([], asked: "120"), 90)
        for no in ["", "fast", "0", "-90", "89.91", "60"] {
            XCTAssertEqual(VrDisplay.rate(modes + [mode(4000, 2040, points: 4000, 60)], asked: no), 120, no)
            XCTAssertEqual(VrDisplay.rate(only90, asked: no), 90, no)
        }
    }

    /// The time between refreshes is the panel's, not that of the mode's whole hertz.
    func testTheRefreshPeriodIsThePanelsOwn() throws {
        XCTAssertEqual(try VrPresenter.period(refreshHz: 120), 1 / 119.88, accuracy: 1e-12)
        XCTAssertEqual(try VrPresenter.period(refreshHz: 90), 1 / 89.91, accuracy: 1e-12)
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

    /// The presenter renews the display's mode then, once a start.
    func testOnlyTheFirstDrawableShownIsTheFirst() {
        let tally = VrTally()
        for start in 1...2 {
            tally.reset(period: 0.01)
            XCTAssertFalse(tally.presented(10 * start - 1, at: 0.9), "a drawable of the start before")
            for i in 1...9 {
                tally.refreshed(at: 0.98, target: 1, drawable: 10 * start + i, poseAgeMs: nil, predictionMs: 20, cpuMs: 0)
                XCTAssertEqual(tally.presented(10 * start + i, at: i == 1 ? 0 : 1), i == 2, "\(i): 1 is never shown")
            }
            XCTAssertEqual(tally.snapshot().presented, 8)
            XCTAssertEqual(tally.snapshot().dropped, 1)
        }
    }

    /// Refused before the display is looked for, so nothing of the headset is touched.
    @MainActor
    func testAStoppedPresenterDoesNotStartAgain() throws {
        let presenter = try XCTUnwrap(
            VrPresenter(tracker: XCTUnwrap(Psvr2Tracker()), optics: Self.optics), "no Metal device")
        presenter.stop()
        XCTAssertThrowsError(try presenter.start(refreshHz: 90)) {
            XCTAssertEqual($0 as? VrPresenterError, .startedBefore)
        }
    }

    /// A start that kept the display's mode renews it at the first picture, once; one that changed
    /// the mode does not.
    func testAKeptModeIsRenewedAtTheFirstPicture() throws {
        let r = try XCTUnwrap(VrRenderer(optics: Self.optics, meshes: Self.plainMeshes), "no Metal device")
        // Any display's mode will do, and no display has the number: nothing here is set.
        let modes = [nil, CGDisplayCopyDisplayMode(CGMainDisplayID())]
        if modes[1] == nil { print("vr renewal after a changed mode not tested: no main display") }
        let none: CGDirectDisplayID = 0xFFFF_FFF1
        for (i, restore) in modes.enumerated() where i == 0 || restore != nil {
            let presenter = VrPresenter(tracker: try XCTUnwrap(Psvr2Tracker()), renderer: r, hdr: .psvr2)
            presenter.display = VrDisplay.Taken(id: none, restore: restore)
            defer { presenter.display = nil }
            var renewed: [CGDirectDisplayID] = []
            presenter.renew = { renewed.append($0) }
            var shown: MTLDrawablePresentedHandler = { _ in }
            _ = try Self.draw(r, view: .origin, room: .zero, size: (64, 32)) { cb, target in
                shown = presenter.draw(cb, into: target, now: 1, target: 1.01).shown
            }
            presenter.tally.refreshed(at: 1, target: 1.01, drawable: 0, poseAgeMs: nil, predictionMs: 10, cpuMs: 0)
            for time in [0, 1.01, 1.02] { shown(VrLightTests.FakeDrawable(shown: time)) }
            let queued = expectation(description: "the main queue ran")
            DispatchQueue.main.async { queued.fulfill() }
            wait(for: [queued], timeout: 10)
            XCTAssertEqual(renewed, restore == nil ? [none] : [])
        }
    }

    func testATraceTellsMissesRateAndAStrangeClock() {
        let tally = VrTally(), trace = VrTrace(capacity: 7300)
        tally.trace = trace
        tally.refreshed(at: 1, target: 1.02, drawable: 0, poseAgeMs: nil, predictionMs: 20, cpuMs: 0) // an earlier start's
        tally.reset(period: 0.01)
        // 70 s at 100 Hz: 50 and 150 are left out, 6500 to 6502 are too, and 6600 is never shown.
        for i in 0..<7000 where i != 50 && i != 150 && !(6500...6502).contains(i) {
            let t = 5 + Double(i) * 0.01, early = i % 10 == 0 ? 0.003 : 0
            tally.refreshed(at: t - 0.02 - early, deadline: t - 0.01, target: t, drawable: i, poseAgeMs: nil, predictionMs: 20, cpuMs: 0)
            tally.presented(i, at: i == 6600 ? 0 : t)
        }
        let run = VrTraceSummary(tally.traced(), period: 0.01)
        XCTAssertEqual(run.hz, 100, accuracy: 1e-6)
        XCTAssertEqual(run.refreshes, 7000)
        XCTAssertEqual(run.missedAtStart, 1, "the first second stands by itself")
        XCTAssertEqual(run.perMinute, [1, 4])
        XCTAssertEqual(run.longest, 3)
        XCTAssertEqual(run.missedShare, 5.0 / 6899, accuracy: 1e-12)
        XCTAssertEqual(run.offClock, 0.1, accuracy: 0.001)
        XCTAssertEqual(trace.all[0].deadline, 4.99, accuracy: 1e-9)
    }

    /// The runs a gate on missed refreshes alone lets pass.
    func testARunThatStoppedDrawingIsNotAGoodOne() {
        let good = (0..<1000).map { i in VrTrace.Row(at: Double(i) * 0.01, deadline: 0, target: Double(i) * 0.01 + 0.02, shown: Double(i) * 0.01 + 0.02) }
        XCTAssertNil(VrTraceSummary(good, period: 0.01).fault(seconds: 10, allowed: 0.002))
        XCTAssertNotNil(VrTraceSummary(good, period: 0.01).fault(seconds: 60, allowed: 0.002), "cut short")
        let dark = good.prefix(25).map { VrTrace.Row(at: $0.at, deadline: 0, target: $0.target) }
        for rows in [[], dark, dark + good.prefix(1)] {
            XCTAssertNotNil(VrTraceSummary(rows, period: 0.01).fault(seconds: 0.5, allowed: 0.002), "\(rows.count) rows")
        }
        var holed = good
        holed.removeSubrange(500..<503)
        XCTAssertNotNil(VrTraceSummary(holed, period: 0.01).fault(seconds: 10, allowed: 0.002))
    }

    func testAFullTraceDropsTheRest() {
        let trace = VrTrace(capacity: 1)
        for i in 0..<3 { trace.shown(trace.add(.init(at: 1, deadline: 2, target: 3)), at: 10 + Double(i)) }
        XCTAssertEqual(trace.all, [.init(at: 1, deadline: 2, target: 3, shown: 10)])
    }

    func testAPresentGapOfNRefreshesMissesNMinusOne() {
        let tally = VrTally()
        tally.reset(period: 0.01)
        for (i, t) in [1.00, 1.01, 1.02, 1.05, 1.06, 1.08, 1.09].enumerated() {
            tally.refreshed(at: t - 0.009, target: t, drawable: i, poseAgeMs: 30, predictionMs: 12, cpuMs: 0.2)
            tally.presented(i, at: t)
        }
        tally.refreshed(at: 1.09, target: 1.1, drawable: 99, poseAgeMs: nil, predictionMs: 12, cpuMs: 0.2)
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

    /// The lens meshes cover each eye's half without a gap, and neither eye draws into the other's.
    func testEachEyeFillsItsOwnHalfOnly() throws {
        let r = try XCTUnwrap(VrRenderer(optics: Self.optics), "no Metal device")
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 64, height: 32, mipmapped: false)
        let frame = try XCTUnwrap(r.device.makeTexture(descriptor: d))
        try Self.fill(frame) { x, _ in x < 0.5 ? SIMD4(1, 0, 0, 1) : SIMD4(0, 1, 0, 1) }
        let px = try Self.draw(r, view: .standing, room: .zero) { cb, target in
            r.encode(cb, into: target, view: .standing, room: .zero,
                     frame: VrFrameDraw(texture: frame, toFrame: matrix_identity_float3x3, weight: 1))
        }
        let w = VrDisplay.panelWidth
        var lit = [0, 0], strayed = 0, gaps = 0
        for i in w..<(px.count - w) {
            let eye = i % w < w / 2 ? 0 : 1
            /// Lit on both sides, along a row or along a column.
            func amongLit(_ step: Int) -> Bool { px[i - step][eye] > 0.9 && px[i + step][eye] > 0.9 }
            if px[i][eye] > 0.9 { lit[eye] += 1 }
            if px[i][1 - eye] > 0.3 { strayed += 1 } // the room behind the frame's edge is dimmer
            if px[i][eye] < 0.3, amongLit(1) || amongLit(w) { gaps += 1 }
        }
        XCTAssertGreaterThan(lit.min()!, 2_000_000)
        XCTAssertEqual(strayed, 0)
        XCTAssertEqual(gaps, 0)
    }

    // MARK: The card of text

    private static let under = "behind = carded(behind, d, card, e.card.x, e);"
    private static let over = "seen = carded(seen, d, card, e.card.y, e);"

    /// The lens shader without the lines that draw a card.
    static func without(_ lines: String...) throws -> String {
        try lines.reduce(VrRenderer.shaderSource) { shader, line in
            XCTAssertEqual(shader.components(separatedBy: line).count, 2, line)
            return shader.replacingOccurrences(of: line, with: "")
        }
    }

    /// Without a card every pixel is the one a shader that knows no card draws, over the whole panel,
    /// with a frame and without one. A card that has faded out is no card.
    func testNoCardLeavesThePictureAsItIs() throws {
        let lens = try XCTUnwrap(VrRenderer(optics: Self.optics), "no Metal device")
        let bare = try XCTUnwrap(VrRenderer(optics: Self.optics, shader: Self.without(Self.under, Self.over)))
        try Self.fill(lens.texture(ofCard: 1)) { _, _ in SIMD4(1, 1, 1, 1) }
        let view = VrView(position: SIMD3(0.2, 1.5, 0.1), orientation: simd_quatf(angle: 0.3, axis: SIMD3(0, 1, 0)))
        let faded = VrCardDraw(number: 1, place: VrCardPlace(for: view, last: nil), weight: 0)
        for framed in [false, true] {
            func picture(_ r: VrRenderer, _ card: VrCardDraw? = nil) throws -> [SIMD3<Float>] {
                let frame = try framed ? VrFrameDraw(
                    texture: XCTUnwrap(r.convert(.planar(Self.frame(r.device, eye: 256, Self.pattern)))),
                    toFrame: matrix_identity_float3x3, weight: 0.7) : nil
                return try Self.draw(r, view: view, room: .zero) { cb, target in
                    r.encode(cb, into: target, view: view, room: .zero, white: 0.9, frame: frame, card: card)
                }
            }
            let want = try picture(bare)
            XCTAssertTrue(try picture(lens) == want, "no card, framed \(framed)")
            XCTAssertTrue(try picture(lens, faded) == want, "faded out, framed \(framed)")
            XCTAssertFalse(try picture(lens, VrCardDraw(number: 1, place: faded.place, weight: 1)) == want)
        }
    }

    /// A card that is not over the game is drawn as by a shader that knows no card over one.
    func testACardUnderTheGameIsDrawnAsWithoutTheOther() throws {
        let lens = try XCTUnwrap(VrRenderer(optics: Self.optics), "no Metal device")
        let bare = try XCTUnwrap(VrRenderer(optics: Self.optics, shader: Self.without(Self.over)))
        let view = VrView(position: SIMD3(0.2, 1.5, 0.1), orientation: simd_quatf(angle: 0.3, axis: SIMD3(0, 1, 0)))
        let words = VrWords(headline: "HHHH", body: "HHHHHHHH")
        func picture(_ r: VrRenderer, _ card: VrCardDraw) throws -> [SIMD3<Float>] {
            let frame = VrFrameDraw(
                texture: try XCTUnwrap(r.convert(.planar(Self.frame(r.device, eye: 256, Self.pattern)))),
                toFrame: matrix_identity_float3x3, weight: 0.7)
            return try Self.draw(r, view: view, room: .zero) { cb, target in
                r.encode(cb, into: target, view: view, room: .zero, white: 0.9, frame: frame, card: card)
            }
        }
        var card = VrCardDraw(number: lens.write(words), place: VrCardPlace(for: view, last: nil), weight: 0.8)
        XCTAssertEqual(bare.write(words), card.number)
        XCTAssertTrue(try picture(lens, card) == picture(bare, card))
        card.overGame = true
        XCTAssertFalse(try picture(lens, card) == picture(bare, card))
    }

    /// Over the game the card hides what it covers, whatever that is: the text has the same codes over
    /// a black picture and one at the panel's peak. Around it the picture stays as it is.
    func testTheCardOverTheGameReadsTheSameOnAnyPicture() throws {
        let r = try XCTUnwrap(VrRenderer(optics: Self.optics), "no Metal device")
        let place = VrCardPlace(for: .standing, last: nil)
        // Rows of ink and of ground, clear round them. The second card, all white, tells which pixels lie
        // wholly inside.
        for card in [UInt64(1), 2] {
            try Self.fill(r.texture(ofCard: card)) { u, v in
                guard abs(u - 0.5) < 0.4, abs(v - 0.5) < 0.4 else { return .zero }
                let code = card == 2 ? 1 : Float(Int(v * 24) % 2 == 0 ? VrCardLayout.ink : VrCardLayout.ground)
                return SIMD4(code, code, code, 1)
            }
        }
        for white in [Float(1), VrLightTests.measured.white(.hdr)] {
            func picture(_ code: Float, card: UInt64?) throws -> [SIMD3<Float>] {
                let frame = VrFrameDraw(
                    texture: try XCTUnwrap(r.convert(.planar(Self.frame(r.device, eye: 64) { _, _, _ in SIMD3(repeating: code) }))),
                    toFrame: matrix_identity_float3x3, weight: 1)
                return try Self.draw(r, view: .standing, room: .zero) { cb, target in
                    r.encode(cb, into: target, view: .standing, room: .zero, white: white, frame: frame,
                             card: card.map { VrCardDraw(number: $0, place: place, weight: 1, overGame: true) })
                }
            }
            // `convert` ran at white 1, so 1 is the top code in both lights.
            let dark = try picture(0, card: 1), bright = try picture(1, card: 1)
            let bare = try picture(1, card: nil), inside = try picture(0, card: 2)
            var ink = 0, ground = 0, around = 0
            for i in stride(from: 0, to: dark.count, by: 7) where bare[i].y > 0.999 {
                if inside[i] == .zero {
                    XCTAssertEqual(bright[i], bare[i])
                    around += 1
                } else if inside[i].min() > white - 0.002 {
                    XCTAssertEqual(bright[i], dark[i])
                    ink += abs(dark[i].y - Float(VrCardLayout.ink) * white) < 0.004 ? 1 : 0
                    ground += abs(dark[i].y - Float(VrCardLayout.ground) * white) < 0.004 ? 1 : 0
                }
            }
            XCTAssertGreaterThan(ink, 10000, "white \(white)")
            XCTAssertGreaterThan(ground, 10000, "white \(white)")
            XCTAssertGreaterThan(around, 100_000, "white \(white)")
        }
    }

    /// A game picture covers the card as it covers the room: gone under a full one, half there under
    /// a half one. The card's own weight fades it into the room.
    func testTheCardLiesUnderTheGameOrOverIt() throws {
        let r = try XCTUnwrap(VrRenderer(optics: Self.optics, meshes: Self.plainMeshes), "no Metal device")
        try Self.fill(r.texture(ofCard: 1)) { _, _ in SIMD4(repeating: 0.8) * SIMD4(1, 1, 1, 1.25) }
        let game = try XCTUnwrap(r.convert(.planar(Self.frame(r.device, eye: 64) { _, _, _ in SIMD3(0.2, 0.2, 0.2) })))
        let place = VrCardPlace(for: .standing, last: nil)
        /// What the left eye sees 12° down, in the middle of the card.
        func seen(card: Float?, over: Bool = false, game weight: Float, white: Float = 1) throws -> Float {
            let size = (512, 256), t = Self.optics.projection(.left)
            let px = try Self.draw(r, view: .standing, room: .zero, size: size) { cb, target in
                r.encode(cb, into: target, view: .standing, room: .zero, white: white,
                         frame: weight > 0 ? VrFrameDraw(texture: game, toFrame: matrix_identity_float3x3, weight: weight) : nil,
                         card: card.map { VrCardDraw(number: 1, place: place, weight: $0, overGame: over) })
            }
            let x = -t.x / (t.y - t.x) * 256, y = (tan(12 * .pi / 180) - t.z) / (t.w - t.z) * 256
            return px[Int(y) * size.0 + Int(x)].y
        }
        let room = try seen(card: nil, game: 0)
        XCTAssertLessThan(room, 0.25)
        XCTAssertEqual(try seen(card: 1, game: 0), 0.8, accuracy: 0.003)
        XCTAssertEqual(try seen(card: 1, game: 1), 0.2, accuracy: 0.003, "gone")
        XCTAssertEqual(try seen(card: 1, game: 0.5), 0.5, accuracy: 0.004, "half")
        XCTAssertEqual(try seen(card: 0.5, game: 0), (0.8 + room) / 2, accuracy: 0.004)
        XCTAssertEqual(try seen(card: 1, game: 0, white: 0.67), 0.8 * 0.67, accuracy: 0.003, "in HDR light")
        // A card over the game: on top, whatever the picture under it does.
        for weight in [Float(0), 0.5, 1] {
            XCTAssertEqual(try seen(card: 1, over: true, game: weight), 0.8, accuracy: 0.003, "over a game at \(weight)")
        }
        XCTAssertEqual(try seen(card: 0.5, over: true, game: 1), 0.5, accuracy: 0.004, "half faded")
        XCTAssertEqual(try seen(card: 1, over: true, game: 1, white: 0.67), 0.8 * 0.67, accuracy: 0.003, "in HDR light")
    }

    /// Through the real lens, looking at the card: a bar as high as a small letter of the body covers
    /// at least 14 panel rows. Without its size on the panel nobody can read the text.
    func testASmallLetterIsHighEnoughOnThePanel() throws {
        let r = try XCTUnwrap(VrRenderer(optics: Self.optics), "no Metal device")
        BrandFont.registerIfNeeded()
        let font = CTFontCreateWithName("Geist-Regular" as CFString, VrCardLayout.pixels(VrCardLayout.bodyDeg), nil)
        XCTAssertEqual(CTFontCopyPostScriptName(font) as String, "Geist-Regular")
        let high = Float(CTFontGetXHeight(font)) / Float(VrCardLayout.height)
        try Self.fill(r.texture(ofCard: 1)) { _, v in abs(v - 0.5) < high / 2 ? SIMD4(1, 1, 1, 1) : SIMD4(0, 0, 0, 1) }
        let place = VrCardPlace(for: .standing, last: nil)
        let view = VrView(position: VrView.standing.position,
                          orientation: simd_quatf(angle: -12 * .pi / 180, axis: SIMD3(1, 0, 0)))
        let px = try Self.draw(r, view: view, room: .zero) { cb, target in
            r.encode(cb, into: target, view: view, room: .zero, card: VrCardDraw(number: 1, place: place, weight: 1))
        }
        for x in [1180, 2820] {
            let rows = (0..<VrDisplay.panelHeight).filter { px[$0 * VrDisplay.panelWidth + x].y > 0.5 }
            XCTAssertGreaterThanOrEqual(rows.count, 14, "column \(x)")
            XCTAssertEqual(rows.count, (rows.last ?? 0) - (rows.first ?? 0) + 1, "one bar")
            XCTAssertLessThan(abs((rows.first ?? 0) - 1020), 120, "in the middle")
        }
    }

    /// From `say` to the panel: the words stand in the room, no brighter than their ink, and fade
    /// away; then the picture is the bare room's again.
    func testThePresenterShowsWhatItIsTold() async throws {
        try await MainActor.run {
            let r = try XCTUnwrap(VrRenderer(optics: Self.optics, meshes: Self.plainMeshes), "no Metal device")
            let presenter = VrPresenter(tracker: try XCTUnwrap(Psvr2Tracker()), renderer: r, hdr: .psvr2)
            var time = 100.0
            func shown(after seconds: Double) throws -> [SIMD3<Float>] {
                var last: [SIMD3<Float>] = []
                for _ in 0..<Int((seconds * 50).rounded()) {
                    time += 0.02
                    last = try Self.draw(r, view: .origin, room: .zero, size: (1024, 512)) { cb, target in
                        _ = presenter.draw(cb, into: target, now: time, target: time)
                    }
                }
                return last
            }
            func brightest(_ px: [SIMD3<Float>]) -> Float { px.map(\.y).max() ?? 0 }
            let bare = try shown(after: 0.02)
            presenter.say(VrWords(headline: "HHHHHHHH", body: "HHHHHHHHHHHH"))
            let said = try shown(after: 0.4)
            XCTAssertEqual(brightest(said), Float(VrCardLayout.ink), accuracy: 0.01)
            // Dark ground replaces the room's horizon light nowhere: the card stays below it.
            XCTAssertEqual(Array(said[..<(200 * 1024)]), Array(bare[..<(200 * 1024)]))
            presenter.say(nil)
            XCTAssertTrue(try shown(after: 0.4) == bare)
        }
    }

    /// While pictures come, the presenter hides what it is told under them, and shows on top what
    /// belongs over the game.
    func testThePresenterPutsOnlyANoticeOverTheGame() async throws {
        try await MainActor.run {
            let r = try XCTUnwrap(VrRenderer(optics: Self.optics, meshes: Self.plainMeshes), "no Metal device")
            let presenter = VrPresenter(tracker: try XCTUnwrap(Psvr2Tracker()), renderer: r, hdr: .psvr2)
            let game = ReadyImage.planar(try Self.frame(r.device, eye: 64) { _, _, _ in SIMD3(repeating: 0.3) })
            // Each picture arrives at or after the refresh that shows it, so none is ever old.
            func brightest() throws -> Float {
                var last: [SIMD3<Float>] = []
                for _ in 0..<20 {
                    let time = CACurrentMediaTime()
                    presenter.submit(game, renderPose: nil, trackingGeneration: nil)
                    last = try Self.draw(r, view: .origin, room: .zero, size: (512, 256)) { cb, target in
                        _ = presenter.draw(cb, into: target, now: time, target: time)
                    }
                    Thread.sleep(forTimeInterval: 0.02)
                }
                return last.map(\.y).max() ?? 0
            }
            var words = VrWords(headline: "HHHHHHHH", body: "HHHHHHHHHHHH")
            presenter.say(words)
            XCTAssertEqual(try brightest(), 0.3, accuracy: 0.01)
            words.overGame = true
            presenter.say(words)
            XCTAssertEqual(try brightest(), Float(VrCardLayout.ink), accuracy: 0.02)
            presenter.say(nil)
            XCTAssertEqual(try brightest(), 0.3, accuracy: 0.01)
        }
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

    /// Fills a card texture with premultiplied codes, by the point of the card: (0, 0) top left.
    static func fill(_ texture: MTLTexture, _ rgba: (Float, Float) -> SIMD4<Float>) throws {
        let (w, h) = (texture.width, texture.height)
        var bytes = [UInt8](repeating: 0, count: w * h * 4)
        for y in 0..<h {
            for x in 0..<w {
                let c = rgba((Float(x) + 0.5) / Float(w), (Float(y) + 0.5) / Float(h))
                for (i, v) in [c.z, c.y, c.x, c.w].enumerated() { bytes[(y * w + x) * 4 + i] = UInt8((v * 255).rounded()) }
            }
        }
        texture.replace(region: MTLRegionMake2D(0, 0, w, h), mipmapLevel: 0, withBytes: bytes, bytesPerRow: w * 4)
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
