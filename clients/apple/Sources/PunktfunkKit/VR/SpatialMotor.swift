// The motor of one spatial controller: the newest step in place of those that wait, and what follows when
// Core Haptics refuses or ends an engine. `SpatialHardware.swift` has Core Haptics behind the protocol
// here. `SpatialMotorTests` drives the class with a fake.

#if os(macOS) || os(visionOS)
import Foundation
import os

/// A started haptic engine. Its calls can wait for the system.
protocol SpatialEngine: AnyObject, Sendable {
    /// Plays it from now on.
    func start(_ vibration: SpatialVibration) throws
    /// Ends the vibration that `start` began.
    func stopVibration() throws
    /// Ends the engine and everything it plays.
    func stop()
}

private let motorLog = ClientLog(category: "vr")

/// Plays the steps of one hand on its controller. Everything but `waiting` belongs to `queue`.
final class SpatialMotor: @unchecked Sendable {
    /// A new engine, already started. Nil for a controller without a motor. It calls `ended` when the
    /// system stops or resets it, on any queue.
    typealias Make = @Sendable (_ ended: @escaping @Sendable () -> Void) throws -> SpatialEngine?

    private let make: Make
    private let now: @Sendable () -> Int64
    /// No other work is on it, as starting an engine waits for the system.
    private let queue: DispatchQueue
    /// The newest step that `queue` has not come to.
    private let waiting = OSAllocatedUnfairLock<SpatialPulses.Step?>(initialState: nil)
    private var engine: SpatialEngine?
    /// Counts the engines, so that the end of an old one leaves the new one alone.
    private var engines = 0
    /// When the vibration that was started last ends by itself.
    private var endNs: Int64 = 0
    /// In a row, since a vibration last started.
    private var failures = 0
    private var retryNs: Int64 = 0
    /// The log has the first failure alone.
    private var isLogged = false
    private var isClosed = false

    init(
        queue: DispatchQueue = DispatchQueue(label: "io.unom.punktfunk.vr-spatial-out", qos: .userInteractive),
        now: @escaping @Sendable () -> Int64 = { VrClock.uptimeNowNs() }, make: @escaping Make
    ) {
        (self.queue, self.now, self.make) = (queue, now, make)
    }

    /// Returns at once. A step that still waits gives way to this one.
    func play(_ step: SpatialPulses.Step) {
        let isFirst = waiting.withLock { waiting in
            defer { waiting = step }
            return waiting == nil
        }
        if isFirst { queue.async { [self] in next() } }
    }

    /// Returns at once. `released` ends once the motor was told to stop, after a call under way.
    func close(in released: DispatchGroup) {
        waiting.withLock { $0 = nil }
        released.enter()
        queue.async { [self] in
            isClosed = true
            drop()
            released.leave()
        }
    }

    /// Like `RumbleRenderer`: an engine that throws is stopped, also when only the stop of a vibration
    /// threw, as that one would play on. The next engine waits longer after each failure.
    private func next() {
        guard let step = waiting.withLock({ waiting -> SpatialPulses.Step? in
            defer { waiting = nil }
            return waiting
        }), !isClosed else { return }
        do {
            if now() < endNs {
                endNs = 0
                try engine?.stopVibration()
            }
            guard case .start(let vibration) = step, engine != nil || now() >= retryNs else { return }
            if engine == nil { engine = try start() }
            guard let engine else { return }
            try engine.start(vibration)
            endNs = now() + Int64(vibration.seconds * 1e9)
            failures = 0
        } catch {
            drop()
            failures += 1
            retryNs = now() + Int64(RumbleTuning.retrySeconds(afterFailures: failures) * 1e9)
            if !isLogged { motorLog.warning("spatial controller pulse not played: \(error)") }
            isLogged = true
        }
    }

    private func start() throws -> SpatialEngine? {
        engines += 1
        return try make { [weak self, engines] in
            self?.queue.async { [weak self] in
                if let self, self.engines == engines { engine = nil }
            }
        }
    }

    private func drop() {
        engine?.stop()
        engine = nil
    }
}
#endif
