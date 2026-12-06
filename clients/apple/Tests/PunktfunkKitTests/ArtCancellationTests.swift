// A poster scrolled past must give up its fetch once nobody else wants it.

import XCTest
@testable import PunktfunkKit

final class ArtCancellationTests: XCTestCase {
    /// Polls `condition` for up to 2 s. Each step waits on another task's progress.
    private func eventually(_ condition: () async -> Bool) async -> Bool {
        for _ in 0..<200 {
            if await condition() { return true }
            try? await Task.sleep(for: .milliseconds(10))
        }
        return false
    }

    func testFlightIsCancelledOnlyWithItsLastWaiter() async throws {
        let flights = ArtFlights()
        let started = Flag()
        let cancelled = Flag()
        let fetch: @Sendable () async throws -> Data = {
            started.set()
            do {
                try await Task.sleep(for: .seconds(30))
            } catch {
                cancelled.set()
                throw error
            }
            return Data()
        }
        let a = Task { try await flights.value(for: "k", fetch: fetch) }
        let b = Task { try await flights.value(for: "k", fetch: fetch) }
        let flying = await eventually { started.isSet }
        XCTAssertTrue(flying)
        // Both must be aboard before the first leaves, or the second starts a flight of its own.
        try await Task.sleep(for: .milliseconds(50))

        a.cancel()
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertFalse(cancelled.isSet, "one waiter leaving cancelled a fetch another awaits")

        b.cancel()
        let stopped = await eventually { cancelled.isSet }
        XCTAssertTrue(stopped)
        _ = await a.result
        _ = await b.result
    }
}

private final class Flag: @unchecked Sendable {
    private let lock = NSLock()
    private var value = false
    var isSet: Bool { lock.withLock { value } }
    func set() { lock.withLock { value = true } }
}
