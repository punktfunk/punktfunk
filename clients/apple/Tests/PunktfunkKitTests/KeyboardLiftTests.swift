import PunktfunkShared
import XCTest
@testable import PunktfunkKit

@MainActor
final class KeyboardLiftTests: XCTestCase {
    /// A picture that fills its view pixel for point, 400 of its 1080 rows above the keyboard.
    private func lift(free: CGFloat = 400, pointer: CGFloat? = nil) -> KeyboardLift {
        let lift = KeyboardLift()
        let at = VideoFit.fit.place(view: (1920, 1080), frame: (1920, 1080))
        lift.placed = { (at, 1) }
        lift.free = free
        lift.pointer = pointer.map { CGPoint(x: 960, y: $0) }
        return lift
    }

    func testThePictureMovesOnlyAsFarAsThePointerNeeds() {
        XCTAssertEqual(lift(free: .infinity, pointer: 1070).wanted, 0)
        XCTAssertEqual(lift(pointer: 200).wanted, 0)
        XCTAssertEqual(lift(pointer: 500).wanted, 200)
        XCTAssertEqual(lift(pointer: 1070).wanted, 680)
        XCTAssertEqual(lift().wanted, 680)
    }

    func testTheLiftIsWholePixels() {
        let lift = lift(free: 150)
        let at = VideoFit.fit.place(view: (1920, 1080), frame: (1920, 1080))
        lift.placed = { (at, 3) }
        lift.pointer = CGPoint(x: 960, y: 500)
        XCTAssertEqual(lift.wanted * 3, (lift.wanted * 3).rounded(), accuracy: 0.001)
        XCTAssertGreaterThan(lift.wanted, 0)
    }

    func testThePictureStaysWhileNoPlaceIsKnownForIt() {
        let lift = lift(pointer: 1070)
        lift.placed = { nil }
        XCTAssertEqual(lift.wanted, 0)
    }

    func testTheGestureThatOpensTheKeyboardIsNoPlace() {
        let lift = lift(pointer: 200)
        lift.touched = true
        lift.pointer = CGPoint(x: 960, y: 1070)
        lift.disregardGesture()
        XCTAssertEqual(lift.wanted, 0)
    }

    func testThePictureWaitsForTheFingers() async throws {
        let lift = lift()
        lift.touched = true
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertEqual(lift.height, 0)
        lift.touched = false
        try await Task.sleep(for: .milliseconds(600))
        XCTAssertEqual(lift.height, 680)
    }
}
