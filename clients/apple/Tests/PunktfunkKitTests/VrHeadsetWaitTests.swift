// VrHeadsetWait: when a started VR stream may open the headset, and what it names as missing.

#if os(macOS)
import XCTest

@testable import PunktfunkKit

final class VrHeadsetWaitTests: XCTestCase {
    private let up = VrHeadsetFacts(usb: true, display: .desktop)
    private let off = VrHeadsetFacts()
    private let settled = VrHeadsetWait.settleS

    func testWhatIsMissingFollowsTheFacts() {
        let cases: [(Bool, VrDisplay.Place, VrHeadsetMissing?)] = [
            (false, .nowhere, .headset), (false, .offDesktop, .headset), (false, .desktop, .usb),
            (true, .nowhere, .display), (true, .offDesktop, .desktop), (true, .desktop, nil),
        ]
        for (usb, display, missing) in cases {
            let facts = VrHeadsetFacts(usb: usb, display: display)
            XCTAssertEqual(facts.missing, missing, "\(facts)")
            XCTAssertEqual(facts.complete, missing == nil, "\(facts)")
        }
    }

    func testAHeadsetThatIsUpOpensAtOnce() {
        var wait = VrHeadsetWait()
        wait.note(up, at: 0)
        wait.begin()
        XCTAssertEqual(wait.step(at: settled), .open)
    }

    /// The text keeps still while the headset's parts come up one after the other.
    func testAMissingPartIsNamedOnceTheFactsSettle() {
        var wait = VrHeadsetWait()
        wait.begin()
        XCTAssertEqual(wait.step(at: 0), .wait(.headset))
        wait.note(VrHeadsetFacts(usb: true), at: 10)
        XCTAssertEqual(wait.step(at: 11), .wait(.headset))
        XCTAssertEqual(wait.step(at: 10 + settled), .wait(.display))
        wait.note(up, at: 20)
        XCTAssertEqual(wait.step(at: 21), .wait(nil))
        XCTAssertEqual(wait.step(at: 20 + settled), .open)
    }

    /// macOS takes the display off the desktop again 0.4 s after it came: nothing opens.
    func testADisplayTakenOffTheDesktopAgainDoesNotOpen() {
        var wait = VrHeadsetWait()
        wait.begin()
        wait.note(up, at: 10)
        wait.note(VrHeadsetFacts(usb: true, display: .offDesktop), at: 10.4)
        XCTAssertEqual(wait.step(at: 10 + settled), .wait(nil))
        XCTAssertEqual(wait.step(at: 10.4 + settled), .wait(.desktop))
    }

    /// The same facts told again do not start the settling over.
    func testTheSameFactsKeepTheirAge() {
        var wait = VrHeadsetWait()
        wait.note(up, at: 0)
        wait.note(up, at: 5)
        wait.begin()
        XCTAssertEqual(wait.step(at: 5), .open)
    }

    /// A headset that was up from the start and can't be opened says so, as it does not get
    /// better by itself; one that left is waited for.
    func testAHeadsetThatWasUpFromTheStart() {
        func opened() -> VrHeadsetWait {
            var wait = VrHeadsetWait()
            wait.note(up, at: 0)
            wait.begin()
            XCTAssertEqual(wait.step(at: 10), .open)
            return wait
        }
        for end in [VrStreamEnd.stopped, .headsetUnavailable, .displayUnavailable] {
            var wait = opened()
            XCTAssertFalse(wait.waitsAgain(after: end, at: 10), "\(end)")
        }
        for end in [VrStreamEnd.headsetLeft, .displayGone] {
            var wait = opened()
            XCTAssertTrue(wait.waitsAgain(after: end, at: 10), "\(end)")
            XCTAssertEqual(wait.step(at: 11), .wait(nil), "\(end)")
            XCTAssertEqual(wait.step(at: 10 + settled), .open, "\(end)")
        }
        for end in [VrStreamEnd.headsetUnavailable, .displayUnavailable, .headsetLeft] {
            var wait = opened()
            wait.note(off, at: 10)
            XCTAssertTrue(wait.waitsAgain(after: end, at: 10), "gone: \(end)")
        }
        var wait = opened()
        wait.note(off, at: 10)
        XCTAssertFalse(wait.waitsAgain(after: .stopped, at: 10))
    }

    /// A headset that came up during the wait may still be starting: it gets `opens` tries, and as
    /// many again after it was gone.
    func testAHeadsetThatCameUpGetsAFewTries() {
        var wait = VrHeadsetWait()
        wait.begin()
        XCTAssertEqual(wait.step(at: 0), .wait(.headset))
        var now: TimeInterval = 10
        func tries(_ end: VrStreamEnd) -> Int {
            var count = 0
            repeat {
                now += settled
                XCTAssertEqual(wait.step(at: now), .open)
                count += 1
            } while wait.waitsAgain(after: end, at: now) && count < 10
            return count
        }
        wait.note(up, at: now)
        XCTAssertEqual(tries(.headsetUnavailable), VrHeadsetWait.opens)
        wait.note(off, at: now)
        wait.note(up, at: now)
        XCTAssertEqual(tries(.headsetLeft), VrHeadsetWait.opens)
    }

    /// A new start keeps nothing of the last one: not its wait, its used tries or its text.
    func testANewStartBeginsAfresh() {
        var wait = VrHeadsetWait()
        wait.begin()
        XCTAssertEqual(wait.step(at: 0), .wait(.headset))
        wait.note(up, at: 10)
        for _ in 1...VrHeadsetWait.opens { XCTAssertEqual(wait.step(at: 20), .open) }
        wait.begin()
        XCTAssertEqual(wait.step(at: 20), .open)
        XCTAssertFalse(wait.waitsAgain(after: .headsetUnavailable, at: 20), "this start did not wait")
        XCTAssertTrue(wait.waitsAgain(after: .headsetLeft, at: 20), "this start has tries left")
        wait.note(off, at: 30)
        XCTAssertEqual(wait.step(at: 30 + settled), .wait(.headset))
        wait.note(VrHeadsetFacts(usb: true), at: 40)
        wait.begin()
        XCTAssertEqual(wait.step(at: 41), .wait(nil))
    }
}
#endif
