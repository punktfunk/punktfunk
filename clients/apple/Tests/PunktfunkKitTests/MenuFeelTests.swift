import CoreHaptics
import GameController
import XCTest

@testable import PunktfunkKit

/// A console cue's JSON as Core Haptics events, and the part of a controller it plays on. No
/// actuator involved.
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
            {"feel":{"cue":"move","hands":"pad","pan":-1.0,\
            "beats":[{"at":0,"len":0,"i":0.450,"s":0.750}],\
            "motors":[{"at":0,"ms":30,"low":0.000,"high":0.202}]}}
            """))
        XCTAssertFalse(step.onBody)
        XCTAssertEqual(step.pan, -1)
        XCTAssertEqual(step.events.count, 1)
        XCTAssertEqual(step.events[0].type, .hapticTransient)
        XCTAssertEqual(step.events[0].relativeTime, 0)
        XCTAssertEqual(value(step.events[0], .hapticIntensity), 0.45)
        XCTAssertEqual(value(step.events[0], .hapticSharpness), 0.75)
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
