import CoreHaptics
import GameController
import XCTest

@testable import PunktfunkKit

/// A console cue's JSON as Core Haptics events and as motor writes, and the part of a controller
/// it plays on. No actuator involved.
final class MenuFeelTests: XCTestCase {
    private func feel(_ json: String) throws -> MenuFeel? {
        let event = try JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any]
        return MenuFeel(try XCTUnwrap(event?["feel"] as? [String: Any]))
    }

    private func value(_ event: CHHapticEvent, _ id: CHHapticEvent.ParameterID) -> Float? {
        event.eventParameters.first { $0.parameterID == id }?.value
    }

    /// The text is the one `pf-console-ui`'s bridge test pins.
    func testAStepIsOneClickInTheLeftHand() throws {
        let step = try XCTUnwrap(feel("""
            {"feel":{"cue":"move","hands":"pad","pan":-1.0,"key":"move 0 -1 1",\
            "beats":[{"at":0,"len":0,"i":0.450,"s":0.750}],\
            "motors":[{"at":0,"ms":30,"low":0.000,"high":0.202}]}}
            """))
        XCTAssertFalse(step.onBody)
        XCTAssertEqual(step.pan, -1)
        XCTAssertEqual(step.key, "move 0 -1 1")
        XCTAssertEqual(step.events.count, 1)
        XCTAssertEqual(step.events[0].type, .hapticTransient)
        XCTAssertEqual(step.events[0].relativeTime, 0)
        XCTAssertEqual(value(step.events[0], .hapticIntensity), 0.45)
        XCTAssertEqual(value(step.events[0], .hapticSharpness), 0.75)
        XCTAssertEqual(step.steps, [MotorStep(at: 0, length: 0.03, low: 0, high: 0.202)])
    }

    /// A step that runs into the next gets no stop between them; one with a gap after it does.
    func testMotorWritesStartEachStepAndEndAtRest() {
        func step(_ at: Double, _ length: Double, _ low: Float) -> MotorStep {
            MotorStep(at: at, length: length, low: low, high: 1)
        }
        func write(_ at: Double, _ low: UInt16, _ high: UInt16) -> MotorWrite {
            MotorWrite(at: at, low: low, high: high)
        }
        XCTAssertEqual(
            RumbleTuning.writes([step(0, 0.25, 0), step(0.125, 0.125, 1), step(0.5, 0.25, 2)]),
            [
                write(0, 0, 65535), write(0.125, 65535, 65535), write(0.25, 0, 0),
                write(0.5, 65535, 65535), write(0.75, 0, 0),
            ])
        XCTAssertEqual(
            RumbleTuning.writes([step(0.5, 0.25, 0)]),
            [write(0, 0, 0), write(0.5, 0, 65535), write(0.75, 0, 0)], "silent until it starts")
        XCTAssertEqual(RumbleTuning.writes([]), [write(0, 0, 0)])
    }

    private final class FakePad: ReportRumblePad {
        var writes: [[UInt8]] = []
        let keepaliveSeconds: TimeInterval = 60
        let backendNote = "fake"
        func rumble(low: UInt8, high: UInt8) -> Bool {
            writes.append([low, high])
            return true
        }
        func close() {}
    }

    /// The first cue has a second step 150 ms in, which the second cue replaces.
    func testTheNewestCueWinsOnTheMotors() {
        let pad = FakePad()
        let renderer = RumbleRenderer(reportPad: pad)
        renderer.play([
            MotorStep(at: 0, length: 0.15, low: 1, high: 0),
            MotorStep(at: 0.15, length: 0.05, low: 1, high: 1),
        ])
        renderer.play([MotorStep(at: 0, length: 0.02, low: 0, high: 1)])
        Thread.sleep(forTimeInterval: 0.3)
        renderer.stop()
        XCTAssertEqual(pad.writes, [[255, 0], [0, 255], [0, 0]])
    }

    func testAHeldBeatKeepsItsStartAndLength() throws {
        let open = try XCTUnwrap(feel("""
            {"feel":{"cue":"open","hands":"body","pan":0.0,"beats":[\
            {"at":0,"len":45,"i":0.250,"s":0.300},{"at":50,"len":0,"i":0.600,"s":0.650}],\
            "motors":[]}}
            """))
        XCTAssertTrue(open.onBody)
        XCTAssertEqual(open.events.map(\.type), [.hapticContinuous, .hapticTransient])
        XCTAssertEqual(open.events[0].duration, 0.045, accuracy: 1e-9)
        XCTAssertEqual(open.events[1].relativeTime, 0.05, accuracy: 1e-9)
        XCTAssertNoThrow(try CHHapticPattern(events: open.events, parameters: []))
    }

    func testACueWithNoPlaceOrNoBeatPlaysNothing() throws {
        XCTAssertNil(try feel(#"{"feel":{"hands":"pad","pan":0.0,"beats":[]}}"#))
        XCTAssertNil(try feel(#"{"feel":{"hands":"pad","beats":[{"at":0}]}}"#))
        XCTAssertNil(try feel(
            #"{"feel":{"hands":"seat","beats":[{"at":0,"len":0,"i":0.5,"s":0.5}]}}"#))
    }

    /// Only a pad with the same actuator in both handles plays a panned cue in one of them.
    func testAPannedCueTakesAHandleOnlyWhereBothAreAlike() {
        let both: Set<GCHapticsLocality> = [.default, .handles, .leftHandle, .rightHandle]
        XCTAssertEqual(MenuHaptics.locality(pan: -1, kind: .dualSense, offers: both), .leftHandle)
        XCTAssertEqual(MenuHaptics.locality(pan: 1, kind: .switchPro, offers: both), .rightHandle)
        XCTAssertEqual(MenuHaptics.locality(pan: 0, kind: .dualSense, offers: both), .default)
        XCTAssertEqual(MenuHaptics.locality(pan: -1, kind: .xboxOne, offers: both), .default)
        XCTAssertEqual(MenuHaptics.locality(pan: -1, kind: .dualSense, offers: [.default]), .default)
    }
}
