// The display guard's assertions, as macOS lists them for this process.

#if os(macOS)
import IOKit.pwr_mgt
import XCTest
@testable import PunktfunkKit

@MainActor
final class DisplaySleepGuardTests: XCTestCase {
    /// The timeouts of the guard's assertions that keep the display on; 0 for one without.
    private func holds() -> [Double] {
        var out: Unmanaged<CFDictionary>?
        IOPMCopyAssertionsByProcess(&out)
        let all = out?.takeRetainedValue() as? [NSNumber: [[String: Any]]] ?? [:]
        return (all[NSNumber(value: getpid())] ?? []).filter {
            $0[kIOPMAssertionTypeKey] as? String == kIOPMAssertPreventUserIdleDisplaySleep
                && $0[kIOPMAssertionNameKey] as? String == DisplaySleepGuard.reason
        }.map { $0[kIOPMAssertionTimeoutKey] as? Double ?? 0 }.sorted()
    }

    private func waitForHolds(_ want: [Double], line: UInt = #line) {
        let end = Date() + 5
        while holds() != want, Date() < end { RunLoop.main.run(until: Date() + 0.05) }
        XCTAssertEqual(holds(), want, line: line)
    }

    func testTheDisplayStaysOnForAShortTimeAfterAStream() {
        let stream = DisplaySleepGuard()
        stream.acquire()
        waitForHolds([0])
        stream.releaseAfterStream(2)
        XCTAssertFalse(stream.isHeld)
        waitForHolds([2])
        stream.releaseAfterStream(2)
        XCTAssertEqual(holds(), [2], "a second end adds no time")

        stream.acquire()
        waitForHolds([0, 2])
        waitForHolds([0])
        stream.release()
        waitForHolds([])
    }

    /// With "Keep screen awake" off, a quiet stream lets the screen go at once.
    func testAPlainReleaseHoldsNothing() {
        let stream = DisplaySleepGuard()
        stream.releaseAfterStream(2)
        XCTAssertEqual(holds(), [], "nothing was held")
        stream.acquire()
        stream.release()
        waitForHolds([])
    }
}
#endif
