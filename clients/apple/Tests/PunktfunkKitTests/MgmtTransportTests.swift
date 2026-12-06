// The threads the management transport blocks: how many one host holds, and who never runs.

import os
import XCTest
@testable import PunktfunkKit

final class MgmtTransportTests: XCTestCase {
    /// A host's blocking tunnel calls hold a bounded number of threads, however many callers
    /// ask at once.
    func testTunnelCallsShareAFewThreadsPerHost() async throws {
        let host = "cap-\(UUID().uuidString)"
        let peak = try await peakConcurrency(host: host, width: MgmtTransport.tunnelWidth)
        XCTAssertLessThanOrEqual(peak, MgmtTransport.tunnelWidth)
    }

    /// HTTPS holds core's own cap of requests to one host and no more: the rest wait here, where
    /// a caller that is cancelled can still leave, and not parked inside core.
    func testHTTPSCallsRunNoMoreThanCoreTakesAtOnce() async throws {
        let host = "https:cap-\(UUID().uuidString)"
        let peak = try await peakConcurrency(host: host, width: MgmtTransport.httpsWidth)
        XCTAssertLessThanOrEqual(peak, MgmtTransport.httpsWidth)
    }

    /// The most `work` bodies that ran at once on `host`'s threads, out of `width` + 16 asked.
    private func peakConcurrency(host: String, width: Int) async throws -> Int {
        let gauge = OSAllocatedUnfairLock(initialState: (now: 0, peak: 0))
        try await withThrowingTaskGroup(of: Void.self) { group in
            for _ in 0..<(width + 16) {
                group.addTask {
                    try await MgmtTransport.onTunnelThread(host: host, width: width) {
                        gauge.withLock { $0.now += 1; $0.peak = max($0.peak, $0.now) }
                        Thread.sleep(forTimeInterval: 0.05)
                        gauge.withLock { $0.now -= 1 }
                    }
                }
            }
            try await group.waitForAll()
        }
        return gauge.withLock { $0.peak }
    }

    /// A caller cancelled while the host's threads are busy gives up its turn without running.
    func testCancelledTunnelWaiterNeverRuns() async throws {
        let host = "cancel-\(UUID().uuidString)"
        let running = OSAllocatedUnfairLock(initialState: 0)
        let gate = DispatchSemaphore(value: 0)
        let busy = (0..<MgmtTransport.tunnelWidth).map { _ in
            Task {
                try await MgmtTransport.onTunnelThread(host: host) {
                    running.withLock { $0 += 1 }
                    gate.wait()
                }
            }
        }
        for _ in 0..<500 where running.withLock({ $0 }) < MgmtTransport.tunnelWidth {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertEqual(running.withLock { $0 }, MgmtTransport.tunnelWidth)
        let ran = OSAllocatedUnfairLock(initialState: false)
        let waiter = Task {
            try await MgmtTransport.onTunnelThread(host: host) { ran.withLock { $0 = true } }
        }
        waiter.cancel()
        for _ in busy { gate.signal() }
        do {
            try await waiter.value
            XCTFail("a cancelled waiter ran")
        } catch {
            XCTAssertTrue(error is CancellationError)
        }
        for task in busy { try await task.value }
        XCTAssertFalse(ran.withLock { $0 })
    }
}
