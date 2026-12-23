// VrHeadsetWait: when a started VR stream may open the headset, and what it names as missing.

#if os(macOS)
import XCTest

@testable import PunktfunkKit

final class VrHeadsetWaitTests: XCTestCase {
    private let up = VrHeadsetFacts(usb: true, display: .desktop)
    private let off = VrHeadsetFacts()
    private let kept = VrHeadsetFacts(usb: true, display: .offDesktop)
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

    func testAPortIsStuckWithASuperSpeedLinkAndNoDevice() {
        let cases: [(Int, Bool, Bool)] = [
            (0x1400, false, true), (0x1405, false, true),  // USB-A, USB-C
            (0x1400, true, false), (0x1300, false, false), (0, false, false),
            (0x0400, false, false), (0x1C00, false, false),  // not enabled, resetting
        ]
        for (status, hasDevice, stuck) in cases {
            XCTAssertEqual(UsbPort(status: status, hasDevice: hasDevice).stuck, stuck, String(status, radix: 16))
        }
    }

    /// What this Mac sees, with one stuck port among healthy ones.
    private func stuck(usb: Bool = false, _ display: VrDisplay.Place) -> VrHeadsetFacts {
        var facts = VrHeadsetFacts(usb: usb, display: display)
        facts.look { [UsbPort(status: 0x1300, hasDevice: true), UsbPort(status: 0x1400, hasDevice: false)] }
        return facts
    }

    func testAStuckPortCountsOnlyForADisplayWithoutUsb() {
        XCTAssertEqual(stuck(.desktop).missing, .port)
        XCTAssertEqual(stuck(.offDesktop).missing, .port)
        XCTAssertEqual(stuck(.nowhere), off)
        for display in [VrDisplay.Place.nowhere, .offDesktop, .desktop] {
            XCTAssertEqual(stuck(usb: true, display), VrHeadsetFacts(usb: true, display: display))
        }

        var facts = stuck(.desktop)
        facts.look { [UsbPort(status: 0x1400, hasDevice: true), UsbPort(status: 0, hasDevice: false)] }
        XCTAssertEqual(facts.missing, .usb, "the port made its device")
        XCTAssertEqual(
            VrHeadsetMissing.port.message,
            "The USB port didn't connect the headset. Unplug the device in the port next to it, or unplug "
                + "the headset and plug it back in.")
    }

    /// Every port that a device is plugged into looks stuck for a moment: only one that stays so is
    /// told, and the headset opens once its USB is there.
    func testAStuckPortIsToldOnceItStaysStuck() {
        var wait = VrHeadsetWait()
        wait.note(VrHeadsetFacts(display: .desktop), at: 0)
        wait.begin()
        XCTAssertEqual(wait.step(at: 9), .wait(.usb))
        wait.note(stuck(.desktop), at: 10)
        XCTAssertEqual(wait.step(at: 9.9 + settled), .wait(.usb))
        XCTAssertEqual(wait.step(at: 10 + settled), .wait(.port))
        wait.note(stuck(usb: true, .desktop), at: 20)
        XCTAssertEqual(wait.step(at: 21), .wait(nil))
        XCTAssertEqual(wait.step(at: 20 + settled), .open)
    }

    /// macOS takes the display off the desktop again 0.4 s after it came: nothing opens.
    func testADisplayTakenOffTheDesktopAgainDoesNotOpen() {
        var wait = VrHeadsetWait()
        wait.begin()
        wait.note(up, at: 10)
        wait.note(kept, at: 10.4)
        XCTAssertEqual(wait.step(at: 10 + settled), .wait(nil))
        XCTAssertEqual(wait.step(at: 10.4 + settled), .ask)
    }

    /// One step, with an ask that macOS takes at once.
    private func step(_ wait: inout VrHeadsetWait, at now: TimeInterval) -> VrHeadsetWait.Step {
        let step = wait.step(at: now)
        if step == .ask { wait.askReturned(.taken, at: now) }
        return step
    }

    /// Steps once a second from `start`; the number of asks, and the last step.
    private func run(_ wait: inout VrHeadsetWait, from start: TimeInterval) -> (asks: Int, last: VrHeadsetWait.Step) {
        let steps = (0..<30).map { step(&wait, at: start + Double($0)) }
        return (steps.filter { $0 == .ask }.count, steps.last!)
    }

    /// The first ask brings the display for half a second, the second for good.
    func testADisplayOffTheDesktopIsAskedForUntilItStays() {
        var wait = VrHeadsetWait()
        wait.begin()
        wait.note(kept, at: 10)
        XCTAssertEqual(step(&wait, at: 9.9 + settled), .wait(nil))
        XCTAssertEqual(step(&wait, at: 10 + settled), .ask)
        wait.note(up, at: 12.1)
        wait.note(kept, at: 12.6)
        XCTAssertEqual(step(&wait, at: 14), .wait(nil), "its time off the desktop starts over")
        XCTAssertEqual(step(&wait, at: 12.6 + settled), .ask)
        wait.note(up, at: 15)
        XCTAssertEqual(step(&wait, at: 14.9 + settled), .wait(nil))
        XCTAssertEqual(step(&wait, at: 15 + settled), .open)
    }

    /// After the last ask the player is told, and nothing asks again until an unplug or a new start.
    func testTheAsksAreCounted() {
        var wait = VrHeadsetWait()
        wait.begin()
        wait.note(kept, at: 0)
        for n in 0..<VrHeadsetWait.asks {
            XCTAssertEqual(step(&wait, at: settled * Double(n + 1)), .ask)
            XCTAssertEqual(step(&wait, at: settled * Double(n + 1) + 1), .wait(nil), "no sooner than 2 s apart")
        }
        XCTAssertEqual(step(&wait, at: settled * Double(VrHeadsetWait.asks + 1)), .wait(.desktop))
        XCTAssertEqual(run(&wait, from: 100).asks, 0)

        wait.note(off, at: 200)
        XCTAssertEqual(step(&wait, at: 200 + settled), .wait(.headset))
        wait.note(kept, at: 210)
        XCTAssertEqual(run(&wait, from: 210).asks, VrHeadsetWait.asks, "after a USB unplug")

        wait.note(VrHeadsetFacts(usb: true), at: 300)
        XCTAssertEqual(step(&wait, at: 300 + settled), .wait(.display))
        wait.note(kept, at: 310)
        XCTAssertEqual(run(&wait, from: 310).asks, VrHeadsetWait.asks, "after a display unplug")

        wait.begin()
        let again = run(&wait, from: 400)
        XCTAssertEqual(again.asks, VrHeadsetWait.asks, "after a new start")
        XCTAssertEqual(again.last, .wait(.desktop))
    }

    /// Only a taken ask of this start counts, and neither an unplug nor the advice before the end.
    func testWhetherTheAppBroughtTheDisplay() {
        func asked(_ answer: VrDisplay.Asked = .taken) -> VrHeadsetWait {
            var wait = VrHeadsetWait()
            wait.begin()
            wait.note(kept, at: 0)
            XCTAssertFalse(wait.broughtDisplay)
            XCTAssertEqual(wait.step(at: settled), .ask)
            wait.askReturned(answer, at: settled)
            wait.note(answer == .taken ? up : kept, at: 3)
            return wait
        }
        XCTAssertTrue(asked().broughtDisplay)
        XCTAssertFalse(asked(.refused).broughtDisplay)
        XCTAssertFalse(asked(.unavailable).broughtDisplay)

        var wait = asked()
        wait.note(VrHeadsetFacts(display: .desktop), at: 10)
        XCTAssertEqual(wait.step(at: 10 + settled), .wait(.usb))
        XCTAssertTrue(wait.broughtDisplay, "only its USB is gone")
        wait.note(off, at: 20)
        XCTAssertEqual(wait.step(at: 21), .wait(.usb))
        XCTAssertTrue(wait.broughtDisplay, "a short loss")
        XCTAssertEqual(wait.step(at: 20 + settled), .wait(.headset))
        wait.note(up, at: 30)
        XCTAssertEqual(wait.step(at: 30 + settled), .open)
        XCTAssertFalse(wait.broughtDisplay, "macOS put it there at the next plug-in")

        wait = asked()
        wait.note(kept, at: 10)
        XCTAssertEqual(run(&wait, from: 10).last, .wait(.desktop))
        XCTAssertFalse(wait.broughtDisplay, "the player was told")
        wait.note(off, at: 100)
        _ = run(&wait, from: 100)
        wait.note(kept, at: 200)
        XCTAssertGreaterThan(run(&wait, from: 200).asks, 0)
        XCTAssertFalse(wait.broughtDisplay, "told once in this start")

        wait = asked()
        wait.begin()
        XCTAssertFalse(wait.broughtDisplay, "a new start")
    }

    /// An ask takes back the advice of an earlier missing part.
    func testAnAskClearsTheText() {
        var wait = VrHeadsetWait()
        wait.begin()
        wait.note(VrHeadsetFacts(usb: true), at: 0)
        XCTAssertEqual(step(&wait, at: settled), .wait(.display))
        wait.note(kept, at: 10)
        XCTAssertEqual(step(&wait, at: 10 + settled), .ask)
        XCTAssertEqual(step(&wait, at: 11 + settled), .wait(nil))
    }

    /// A display that every ask drops for a moment, or a loose cable that drops the USB, is not
    /// an unplug: the asks still end, and the player is told.
    func testAShortLossKeepsTheCount() {
        for lost in [VrHeadsetFacts(usb: true), VrHeadsetFacts(display: .offDesktop), off] {
            var wait = VrHeadsetWait()
            wait.begin()
            var steps: [VrHeadsetWait.Step] = []
            for n in 0..<20 {
                let now = Double(n) * 10
                wait.note(kept, at: now)
                steps.append(step(&wait, at: now + settled))
                wait.note(lost, at: now + 3)
                XCTAssertNotEqual(step(&wait, at: now + 4), .ask)
                wait.note(kept, at: now + 4.5)
            }
            XCTAssertEqual(steps.filter { $0 == .ask }.count, VrHeadsetWait.asks, "\(lost)")
            XCTAssertEqual(steps.last, .wait(.desktop), "\(lost)")
        }
    }

    /// Without USB the headset may be off, and a display on the desktop needs no ask.
    func testOnlyADisplayOffTheDesktopWithUsbIsAskedFor() {
        for facts in [off, VrHeadsetFacts(display: .offDesktop), VrHeadsetFacts(display: .desktop), VrHeadsetFacts(usb: true), up] {
            var wait = VrHeadsetWait()
            wait.note(facts, at: 0)
            wait.begin()
            XCTAssertEqual(run(&wait, from: 0).asks, 0, "\(facts)")
        }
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
