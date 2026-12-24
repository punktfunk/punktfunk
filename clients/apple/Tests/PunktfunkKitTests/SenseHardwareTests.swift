// Two real PS VR2 Sense controllers, read and nothing else:
// `PUNKTFUNK_SENSE_SECONDS=30 swift test --filter SenseHardwareTests`
// waits for a left and a right one connected to this Mac, opens both as a VR stream does, prints
// their report counts, rates and inputs, and closes them. It sends no report and reads no feature.
// In the first half of the time move only the controller for the left hand, in the second half the
// other one: the printed line of that hand, and no other, then shows the stick moving.
// `swift test` runs outside the App Sandbox; in the app, the `vr` log's `sense controller opened`
// line says the same of a sandboxed open.

#if os(macOS)
import os
import XCTest
@testable import PunktfunkKit

final class SenseHardwareTests: XCTestCase {
    private struct Tally {
        var count = 0
        var first: Int64 = 0
        var last: Int64 = 0
        var maxGap: Int64 = 0
        /// How long after IOKit's time stamp a report was read.
        var leastLate = Int64.max
        var mostLate = Int64.min
        var newest: [UInt8] = []

        mutating func take(_ bytes: [UInt8], _ ns: Int64, _ lateNs: Int64) {
            (leastLate, mostLate) = (min(leastLate, lateNs), max(mostLate, lateNs))
            if count == 0 { first = ns } else { maxGap = max(maxGap, ns - last) }
            (count, last, newest) = (count + 1, ns, bytes)
        }

        /// The inputs are shown for the two full reports only: 0x31 of 78 bytes over Bluetooth,
        /// where they sit one byte further in, and 0x01 of 64 bytes on a cable.
        var line: String {
            guard count > 1, let id = newest.first else { return "\(count) reports" }
            let rate = Double(count - 1) / (Double(last - first) / 1e9)
            let head = String(
                format: "%d reports of %d bytes, id 0x%02x, %.1f a second, longest gap %.0f ms, "
                    + "read %.3f to %.3f ms late",
                count, newest.count, id, rate, Double(maxGap) / 1e6, Double(leastLate) / 1e6,
                Double(mostLate) / 1e6)
            guard newest.count == (id == 0x31 ? 78 : 64) else { return head }
            let at = id == 0x31 ? 2 : 1
            let hex = newest[(at + 7)...(at + 9)].map { String(format: "%02x", $0) }.joined(separator: " ")
            return head + ", stick \(newest[at]) \(newest[at + 1]), trigger \(newest[at + 2]), "
                + "near \(newest[at + 3]) \(newest[at + 4]), buttons \(hex)"
        }
    }

    func testHardwareReadsBothControllers() throws {
        guard let seconds = ProcessInfo.processInfo.environment["PUNKTFUNK_SENSE_SECONDS"].flatMap(Double.init)
        else { throw XCTSkip("set PUNKTFUNK_SENSE_SECONDS to read two connected Sense controllers") }

        let sandboxed = ProcessInfo.processInfo.environment["APP_SANDBOX_CONTAINER_ID"] != nil
        print("sense: sandboxed \(sandboxed)")
        let tallies = OSAllocatedUnfairLock<[SenseHand: Tally]>(initialState: [:])
        let queue = DispatchQueue(label: "sense-hardware-test")
        let bus = SenseHidBus()
        var open: [SenseHidDevice] = [] // the queue's
        queue.sync {
            bus.start(on: queue, found: { device in
                guard let device = device as? SenseHidDevice,
                      !open.contains(where: { $0.hand == device.hand })
                else { return }
                let hand = device.hand
                let opened = device.open { bytes, ns, lateNs in
                    let bytes = [UInt8](bytes)
                    tallies.withLock { $0[hand, default: Tally()].take(bytes, ns, lateNs) }
                }
                print("sense: \(hand) \(device.transport), opened \(opened), exclusive \(device.exclusive)")
                if opened { open.append(device) }
            }, left: { device in
                print("sense: \(device.hand) left")
                device.close()
                open.removeAll { $0 === device }
            })
        }
        for (hand, buttons) in [(SenseHand.left, "square and triangle"), (.right, "cross and circle")] {
            print("sense: hold the controller with the \(buttons) buttons in your \(hand) hand and move its "
                + "stick: only the `\(hand)` lines may show the stick moving")
            let end = Date() + seconds / 2
            while Date() < end {
                Thread.sleep(forTimeInterval: min(2, max(0, end.timeIntervalSinceNow)))
                for (hand, tally) in tallies.withLock({ $0 }) { print("sense: \(hand) \(tally.line)") }
            }
        }
        queue.sync {
            for device in open { device.close() }
            open = []
            bus.stop()
        }
        // Closed, neither reports on.
        Thread.sleep(forTimeInterval: 0.5)
        let closed = tallies.withLock { $0.mapValues(\.count) }
        Thread.sleep(forTimeInterval: 0.5)
        XCTAssertEqual(tallies.withLock { $0.mapValues(\.count) }, closed)
        XCTAssertEqual(Set(closed.keys), [.left, .right], "both controllers reported")
        for (hand, tally) in tallies.withLock({ $0 }) {
            XCTAssertGreaterThanOrEqual(tally.leastLate, 0, "\(hand)")
            XCTAssertLessThanOrEqual(tally.mostLate, 1_000_000_000, "\(hand)")
        }
    }
}
#endif
