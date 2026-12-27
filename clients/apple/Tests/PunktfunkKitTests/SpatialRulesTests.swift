// The rules of the Sense controllers on a Vision Pro: inputs to the wire's values, press counts, the
// long press, the grip pose and the pulses. No controller and no headset.

#if os(macOS)
import PunktfunkCore
import simd
import XCTest
@testable import PunktfunkKit

final class SpatialRulesTests: XCTestCase {
    private let ms: Int64 = 1_000_000

    // MARK: Inputs

    /// The wire's numbers, as `crates/core/punktfunk-core/src/quic/v2/vr.rs` has them in `button`.
    private let numbers: [(VrButtons, Int)] = [
        (.trigger, 0), (.grip, 1), (.stick, 2), (.system, 3), (.menu, 4), (.lower, 5), (.upper, 6),
    ]

    func testEachButtonHasItsNumberOnTheWire() {
        for (button, number) in numbers {
            var buttons = SpatialButtons(hasLongPress: false)
            buttons.take(button, at: 0)
            var expected = SIMD8<UInt8>.zero
            expected[number] = 1
            XCTAssertEqual(buttons.edges, expected, "button \(number)")
            let wire = SpatialInputs(touched: button).wire(edges: .zero, reportedNs: 0)
            XCTAssertEqual(wire.touched, 1 << number, "button \(number)")
        }
    }

    func testAControllerCrossesFieldByField() {
        let inputs = SpatialInputs(
            pressed: [.trigger, .lower], touched: [.trigger, .stick], trigger: 0.75, stick: SIMD2(-0.5, 0.25),
            charge: 0.756, power: .charging)
        let c = inputs.wire(edges: SIMD8(1, 2, 3, 4, 5, 6, 7, 8), reportedNs: 77)
        XCTAssertEqual(c.model, 1, "a PS VR2 Sense")
        XCTAssertEqual(c.plays, 1, "pulses, and neither waveforms nor trigger effects")
        XCTAssertEqual(c.charge, 76)
        XCTAssertEqual(c.power, 2)
        XCTAssertEqual(c.touched, 0b100101, "the two touched, and the lower button, which is pressed")
        XCTAssertEqual([c.edges.0, c.edges.1, c.edges.2, c.edges.3], [1, 2, 3, 4])
        XCTAssertEqual([c.edges.4, c.edges.5, c.edges.6, c.edges.7], [5, 6, 7, 8])
        XCTAssertEqual(c.reported_ns, 77)
        XCTAssertEqual([c.stick.0, c.stick.1], [-0.5, 0.25])
        XCTAssertEqual(c.trigger, 0.75)
        XCTAssertEqual([c.grip, c.trigger_near, c.grip_near], [0, 1, 0])
    }

    func testTheGripIsPressedOrNotAndNearWhenTouchedOrPressed() {
        let held = SpatialInputs(pressed: .grip).wire(edges: .zero, reportedNs: 0)
        XCTAssertEqual([held.grip, held.grip_near, held.trigger_near], [1, 1, 0], "a grip without a touch sensor")
        XCTAssertEqual(held.touched, 0b10)
        let pulled = SpatialInputs(pressed: .trigger).wire(edges: .zero, reportedNs: 0)
        XCTAssertEqual([pulled.trigger_near, pulled.grip_near], [1, 0])
        let near = SpatialInputs(touched: .grip).wire(edges: .zero, reportedNs: 0)
        XCTAssertEqual([near.grip, near.grip_near, near.trigger_near], [0, 1, 0])
    }

    func testAButtonIsDownUnderAnyOfItsNames() {
        for (first, second) in [(true, false), (false, true)] {
            var inputs = SpatialInputs()
            inputs.add(.menu, isPressed: first, isTouched: second)
            inputs.add(.menu, isPressed: second, isTouched: first)
            XCTAssertEqual(inputs, SpatialInputs(pressed: .menu, touched: .menu))
        }
        var inputs = SpatialInputs()
        inputs.add(.menu, isPressed: false, isTouched: false)
        XCTAssertEqual(inputs, SpatialInputs())
    }

    func testTheBattery() {
        let charge = { (level: Float) in SpatialInputs(charge: level).wire(edges: .zero, reportedNs: 0).charge }
        XCTAssertEqual(charge(0), 255, "GameController says 0 for a level it does not know")
        XCTAssertEqual(charge(.nan), 255)
        XCTAssertEqual([charge(0.01), charge(0.5), charge(1), charge(1.5)], [1, 50, 100, 100])
        let power = { (p: SpatialInputs.Power) in SpatialInputs(power: p).wire(edges: .zero, reportedNs: 0).power }
        XCTAssertEqual([power(.unknown), power(.battery), power(.charging), power(.full)], [0, 1, 2, 3])
    }

    // MARK: Counts

    func testOneCountForEachPressAndEachRelease() {
        var b = SpatialButtons(hasLongPress: false)
        b.take([.lower], at: 0)
        b.take([.lower], at: 1)
        XCTAssertEqual(b.edges[5], 1, "still held is no press")
        b.take([.lower, .upper], at: 2)
        XCTAssertEqual([b.edges[5], b.edges[6]], [1, 1])
        b.take([.upper], at: 3)
        XCTAssertEqual([b.edges[5], b.edges[6]], [2, 1])
        // A press that began and ended between two states.
        b.take([.upper, .trigger], at: 4)
        b.take([.upper], at: 4)
        XCTAssertEqual([b.edges[0], b.edges[6]], [2, 1])
    }

    func testTheCountWrapsAndStaysOddWhileHeld() {
        var b = SpatialButtons(hasLongPress: false)
        for n in 0..<300 {
            b.take([.grip], at: 0)
            XCTAssertEqual(b.edges[1], UInt8(truncatingIfNeeded: 2 * n + 1))
            b.take([], at: 0)
            XCTAssertEqual(b.edges[1], UInt8(truncatingIfNeeded: 2 * n + 2))
        }
    }

    // MARK: The long press

    /// The counts of menu and system.
    private func menuAndSystem(_ b: SpatialButtons) -> [UInt8] { [b.edges[4], b.edges[3]] }

    /// The left hand, its menu button down since 0.
    private func menuHeld() -> SpatialButtons {
        var b = SpatialButtons(hasLongPress: true)
        b.take([.menu], at: 0)
        return b
    }

    func testTheMenuButtonPassesThroughAsItIs() {
        var b = menuHeld()
        XCTAssertEqual(menuAndSystem(b), [1, 0], "down at once")
        b.take([], at: 80 * ms)
        XCTAssertEqual(menuAndSystem(b), [2, 0])
        b.look(at: 5000 * ms)
        XCTAssertEqual(menuAndSystem(b), [2, 0], "a released button is no long press")
    }

    func testAHoldJustUnderASecondIsAMenuPressAlone() {
        var b = menuHeld()
        b.look(at: 990 * ms)
        b.take([], at: 990 * ms)
        XCTAssertEqual(menuAndSystem(b), [2, 0])
    }

    func testAHoldOfASecondPressesTheSystemButtonToo() {
        var b = SpatialButtons(hasLongPress: true)
        b.take([.menu], at: 100 * ms)
        b.look(at: 1099 * ms)
        XCTAssertEqual(menuAndSystem(b), [1, 0])
        b.look(at: 1100 * ms)
        XCTAssertEqual(menuAndSystem(b), [1, 1])
        b.look(at: 3000 * ms)
        b.take([.menu], at: 3000 * ms)
        XCTAssertEqual(menuAndSystem(b), [1, 1], "held once")
        b.take([], at: 3100 * ms)
        XCTAssertEqual(menuAndSystem(b), [2, 2], "up together")
        // The next press starts its own second.
        b.take([.menu], at: 3200 * ms)
        b.take([], at: 3300 * ms)
        XCTAssertEqual(menuAndSystem(b), [4, 2])
    }

    func testAHoldWithTheStickIsTheDPad() {
        var b = menuHeld()
        b.take(rightStick: SIMD2(0, -0.6), at: 300 * ms)
        b.look(at: 1000 * ms)
        b.take(rightStick: .zero, at: 1100 * ms)
        b.look(at: 9000 * ms)
        XCTAssertEqual(menuAndSystem(b), [1, 0], "also once the stick is back at rest")
        b.take([], at: 9000 * ms)
        b.take([.menu], at: 9100 * ms)
        b.look(at: 10_100 * ms)
        XCTAssertEqual(menuAndSystem(b), [3, 1], "the next hold is a new one")
    }

    func testAStickThatIsOutBeforeTheHoldCountsToo() {
        var b = SpatialButtons(hasLongPress: true)
        b.take(rightStick: SIMD2(1, 0), at: 0)
        b.take([.menu], at: 100 * ms)
        b.take(rightStick: .zero, at: 200 * ms)
        b.look(at: 5000 * ms)
        XCTAssertEqual(menuAndSystem(b), [1, 0])
    }

    /// The host makes the touchpad's click of the menu button and the right stick's.
    func testAHoldWithTheRightStickPressedInIsTheTouchpad() {
        var b = menuHeld()
        b.take(rightStick: .zero, isPressed: true, at: 300 * ms)
        b.take(rightStick: .zero, at: 400 * ms)
        b.look(at: 5000 * ms)
        XCTAssertEqual(menuAndSystem(b), [1, 0], "pressed during the hold")
        b.take([], at: 5000 * ms)
        b.take(rightStick: .zero, isPressed: true, at: 5100 * ms)
        b.take([.menu], at: 5200 * ms)
        b.take(rightStick: .zero, at: 5300 * ms)
        b.look(at: 9000 * ms)
        XCTAssertEqual(menuAndSystem(b), [3, 0], "pressed before it")
        b.take([], at: 9000 * ms)
        b.take([.menu], at: 9100 * ms)
        b.look(at: 10_100 * ms)
        XCTAssertEqual(menuAndSystem(b), [5, 1], "the next hold is a new one")
    }

    func testAStickIsAtRestUnderAQuarterOfItsWayInAnyDirection() {
        for (stick, system) in [
            (SIMD2<Float>(0.24, 0), UInt8(1)), (SIMD2(0, -0.24), 1), (SIMD2(-0.17, 0.17), 1),
            (SIMD2(0.18, -0.18), 0), (SIMD2(0.25, 0), 0), (SIMD2(-0.25, 0), 0),
            (SIMD2(0, 0.25), 0), (SIMD2(0, -0.25), 0), (SIMD2(.nan, 0), 0),
        ] {
            var b = menuHeld()
            b.take(rightStick: stick, at: 500 * ms)
            b.look(at: 1000 * ms)
            XCTAssertEqual(menuAndSystem(b), [1, system], "\(stick)")
        }
    }

    func testTheStickLeavesASystemButtonThatIsDown() {
        var b = menuHeld()
        b.look(at: 1000 * ms)
        b.take(rightStick: SIMD2(1, 0), at: 1200 * ms)
        b.take([.menu, .trigger], at: 1300 * ms)
        XCTAssertEqual(menuAndSystem(b), [1, 1])
        b.take([.trigger], at: 1400 * ms)
        XCTAssertEqual(menuAndSystem(b), [2, 2])
    }

    func testALongPressThatNoStateSawIsStillOne() {
        var b = menuHeld()
        b.take([], at: 1000 * ms)
        XCTAssertEqual(menuAndSystem(b), [2, 2])
        // The stick moved after the second was over.
        b = menuHeld()
        b.take(rightStick: SIMD2(1, 0), at: 1000 * ms)
        XCTAssertEqual(menuAndSystem(b), [1, 1])
    }

    func testOtherButtonsNeitherRestartNorEndTheHold() {
        var b = menuHeld()
        b.take([.menu, .trigger], at: 600 * ms)
        b.take([.menu], at: 700 * ms)
        b.take([.menu, .trigger], at: 1000 * ms)
        XCTAssertEqual(menuAndSystem(b), [1, 1])
        b.take([.trigger], at: 1200 * ms)
        XCTAssertEqual(menuAndSystem(b), [2, 2])
        XCTAssertEqual(b.edges[0], 3)
    }

    func testTheRightMenuButtonHasNoLongPress() {
        var b = SpatialButtons(hasLongPress: false)
        b.take([.menu], at: 0)
        b.look(at: 5000 * ms)
        b.take([], at: 5000 * ms)
        XCTAssertEqual(menuAndSystem(b), [2, 0])
    }

    func testAControllerThatLeavesHoldsNothingAndPressesNothing() {
        var b = SpatialButtons(hasLongPress: true)
        b.take([.menu, .grip], at: 0)
        b.letGo()
        b.look(at: 5000 * ms)
        XCTAssertEqual(menuAndSystem(b), [2, 0], "no system press from a hold cut off")
        XCTAssertEqual(b.edges[1], 2)
        b.take([.menu], at: 6000 * ms)
        b.look(at: 7000 * ms)
        b.letGo()
        XCTAssertEqual(menuAndSystem(b), [4, 2], "and one that was down goes up")
    }

    // MARK: The pose

    private func turned(_ degrees: Float, about axis: SIMD3<Float>, at p: SIMD3<Float> = .zero) -> simd_float4x4 {
        var m = simd_float4x4(simd_quatf(angle: degrees * .pi / 180, axis: axis))
        m.columns.3 = SIMD4(p, 1)
        return m
    }

    /// A controller turned a quarter to the left at (1, 2, 3), its grip location 10 cm ahead of its origin.
    private func anchor(_ tracking: SpatialAnchor.Tracking = .positionOrientationTracked) -> SpatialAnchor {
        SpatialAnchor(
            originFromController: turned(90, about: SIMD3(0, 1, 0), at: SIMD3(1, 2, 3)),
            controllerFromGrip: turned(0, about: SIMD3(1, 0, 0), at: SIMD3(0, 0, -0.1)),
            velocity: SIMD3(0, 0, -1), angularVelocity: SIMD3(1, 2, 0), tracking: tracking)
    }

    private func assertEqual(
        _ a: SIMD3<Float>, _ b: SIMD3<Float>, _ what: String = "", line: UInt = #line
    ) {
        XCTAssertLessThan(simd_distance(a, b), 1e-5, "\(what) \(a) \(b)", line: line)
    }

    func testTheHandIsAtTheGripInTheAxesOfTheRoom() throws {
        let hand = try XCTUnwrap(anchor().body(gripFromPose: matrix_identity_float4x4))
        assertEqual(hand.position, SIMD3(0.9, 2, 3), "ahead is now to the left")
        // `w, x, y, z`: a quarter turn about +y.
        let q = hand.c.orientation, half = Float(0.5).squareRoot()
        for (is_, want) in zip([q.0, q.1, q.2, q.3], [half, 0, half, 0]) { XCTAssertEqual(is_, want, accuracy: 1e-5) }
        assertEqual(hand.angularVelocity, SIMD3(0, 2, -1))
        // Forward at 1 m/s, and the turn sweeps the grip on its arm of 10 cm.
        assertEqual(hand.linearVelocity, SIMD3(-1, 0.1, 0.2))
    }

    func testTheGripLocationsTurnAndTheCorrectionCount() throws {
        var a = anchor()
        a.controllerFromGrip = turned(90, about: SIMD3(1, 0, 0), at: SIMD3(0, 0, -0.1))
        let plain = try XCTUnwrap(a.body(gripFromPose: matrix_identity_float4x4))
        // The grip's −z, turned up by its own turn, is up in the room too.
        assertEqual(plain.orientation.act(SIMD3(0, 0, -1)), SIMD3(0, 1, 0))
        let moved = try XCTUnwrap(a.body(gripFromPose: turned(-90, about: SIMD3(1, 0, 0), at: SIMD3(0, 0, -0.05))))
        assertEqual(moved.position, plain.position + SIMD3(0, 0.05, 0), "along the grip's own axes")
        assertEqual(moved.orientation.act(SIMD3(0, 0, -1)), SIMD3(-1, 0, 0), "the correction undoes the turn")
    }

    /// The camera picture shows the controller 2 cm off its real place, and the spaces' ancestor is turned
    /// and shifted against the session's origin. The hand is where the controller really is.
    func testTheHandIsInTheSessionsAxesWhateverTheSpacesAncestor() throws {
        let real = anchor()
        let shown = turned(0, about: SIMD3(1, 0, 0), at: SIMD3(0.02, 0, 0)) * real.originFromController
        for ancestorFromOrigin in [
            matrix_identity_float4x4, turned(0, about: SIMD3(1, 0, 0), at: SIMD3(5, -1, 2)),
            turned(70, about: simd_normalize(SIMD3(1, 2, 3)), at: SIMD3(-3, 0.5, 4)),
        ] {
            let made = SpatialAnchor(
                originFromAnchor: shown, ancestorFromAnchor: ancestorFromOrigin * shown,
                ancestorFromController: ancestorFromOrigin * real.originFromController,
                ancestorFromGrip: ancestorFromOrigin * real.originFromController * real.controllerFromGrip,
                velocity: real.velocity, angularVelocity: real.angularVelocity, tracking: real.tracking)
            let hand = try XCTUnwrap(made.body(gripFromPose: matrix_identity_float4x4))
            assertEqual(hand.position, SIMD3(0.9, 2, 3))
            assertEqual(hand.orientation.act(SIMD3(0, 0, -1)), SIMD3(-1, 0, 0), "ahead is to the left")
            assertEqual(hand.orientation.act(SIMD3(0, 1, 0)), SIMD3(0, 1, 0))
            assertEqual(hand.linearVelocity, SIMD3(-1, 0.1, 0.2))
            assertEqual(hand.angularVelocity, SIMD3(0, 2, -1))
        }
    }

    func testHowWellAHandIsTracked() throws {
        let tracking = { [self] (t: SpatialAnchor.Tracking) in anchor(t).body()?.c.tracking }
        XCTAssertEqual(tracking(.untracked), 0)
        XCTAssertEqual(tracking(.positionOrientationTracked), 1)
        XCTAssertEqual(tracking(.orientationTracked), 2)
        XCTAssertEqual(tracking(.positionOrientationTrackedLowAccuracy), 3)
        let turning = try XCTUnwrap(anchor(.orientationTracked).body())
        assertEqual(turning.linearVelocity, .zero)
        assertEqual(turning.angularVelocity, SIMD3(0, 2, -1))
    }

    func testANumberThatIsNoneMakesNoHand() {
        for bad in [Float.nan, .infinity] {
            var a = anchor()
            a.velocity.y = bad
            XCTAssertNil(a.body())
            a = anchor()
            a.angularVelocity.x = bad
            XCTAssertNil(a.body())
            a = anchor()
            a.originFromController.columns.3.x = bad
            XCTAssertNil(a.body())
            a = anchor()
            a.originFromController.columns.0.x = bad
            XCTAssertNil(a.body())
        }
    }

    // MARK: Pulses

    private func output(_ pulse: UInt8, _ amplitude: Float, ms: UInt32 = 100, hz: Float = 120) -> PunktfunkVrOutput {
        var o = PunktfunkVrOutput.silence(.left)
        (o.pulse, o.amplitude, o.frequency_hz, o.remaining_us) = (pulse, amplitude, hz, ms * 1000)
        return o
    }

    private func start(_ intensity: Float, _ sharpness: Float, _ seconds: Double) -> SpatialPulses.Step {
        .start(SpatialVibration(intensity: intensity, sharpness: sharpness, seconds: seconds))
    }

    func testAPulseStartsOnceAndANewNumberIsANewOne() {
        var p = SpatialPulses()
        XCTAssertEqual(p.take(output(7, 0.5), at: 0), start(0.5, 0.5, 0.1))
        XCTAssertNil(p.take(output(7, 0.5, ms: 60), at: 40 * ms), "the same pulse, said again")
        XCTAssertNil(p.take(output(7, 0.5), at: 500 * ms), "also after its end")
        XCTAssertEqual(p.take(output(8, 0.5), at: 510 * ms), start(0.5, 0.5, 0.1))
        XCTAssertEqual(p.take(output(9, 1, ms: 50), at: 520 * ms), start(1, 0.5, 0.05), "in place of the last one")
    }

    func testSilenceStopsWhatPlaysAndForgetsIt() {
        for amplitude in [Float(0), .nan, -1] {
            var p = SpatialPulses()
            _ = p.take(output(3, 0.5), at: 0)
            XCTAssertEqual(p.take(output(3, amplitude), at: 50 * ms), .stop)
            XCTAssertNil(p.take(output(3, amplitude), at: 51 * ms), "stopped once")
            XCTAssertEqual(p.take(output(3, 0.5, ms: 40), at: 60 * ms), start(0.5, 0.5, 0.04), "it goes on")
        }
        var p = SpatialPulses()
        XCTAssertNil(p.take(output(0, 0), at: 0), "nothing plays")
        _ = p.take(output(1, 0.5), at: 0)
        XCTAssertNil(p.take(output(1, 0), at: 100 * ms), "it ended by itself")
        _ = p.take(output(2, 0.5), at: 200 * ms)
        XCTAssertEqual(p.take(output(3, 0.5, ms: 0), at: 250 * ms), .stop, "a pulse with no time left")
    }

    func testAPulsesLengthAndStrengthHaveBounds() {
        var p = SpatialPulses()
        XCTAssertEqual(p.take(output(1, 5, ms: 1), at: 0), start(1, 0.5, 0.02))
        XCTAssertEqual(p.take(output(2, 0.01, ms: 60_000), at: 0), start(0.01, 0.5, 10))
    }

    func testAControllerThatComesDuringAPulsePlaysTheRest() {
        var p = SpatialPulses()
        XCTAssertNil(p.rest(at: 0))
        _ = p.take(output(1, 0.5), at: 0)
        XCTAssertEqual(p.rest(at: 75 * ms), start(0.5, 0.5, 0.025))
        XCTAssertNil(p.rest(at: 100 * ms))
        _ = p.take(output(1, 0), at: 50 * ms)
        XCTAssertNil(p.rest(at: 60 * ms))
    }

    func testAPitchIsASharpnessByItsOctaves() {
        for (hz, sharpness) in [(Float(0), Float(0)), (15.26, 0), (60, 0), (120, 0.5), (240, 1), (3333, 1)] {
            XCTAssertEqual(SpatialPulses.sharpness(hz), sharpness, accuracy: 1e-6, "\(hz) Hz")
        }
        XCTAssertEqual(SpatialPulses.sharpness(120 * Float(0.5).squareRoot()), 0.25, accuracy: 1e-5)
        for hz in [Float.nan, .infinity, -.infinity, -120] {
            XCTAssertEqual(SpatialPulses.sharpness(hz), 0, "\(hz) Hz")
        }
    }
}
#endif
