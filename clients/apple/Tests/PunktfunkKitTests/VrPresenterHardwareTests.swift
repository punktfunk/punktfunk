// The VR presenter on a plugged-in PS VR2, with no session:
// `PUNKTFUNK_VR_SECONDS=600 swift test --filter VrPresenterHardwareTests` draws the waiting room
// on the headset for that long and prints how the refreshes went. `PUNKTFUNK_VR_HZ` picks 90
// (default) or 120. `PUNKTFUNK_VR_FRAME_LAG_MS=40` also feeds a test pattern drawn for the head
// pose that many milliseconds old, turned to the newest pose like a game's frame.

#if os(macOS)
import AppKit
import os
import PunktfunkCore
import XCTest
@testable import PunktfunkKit

final class VrPresenterHardwareTests: XCTestCase {
    /// The Punktfunk client app. While it runs, a stream may be live on this Mac: no picture.
    static let appBundleID = "io.unom.punktfunk"

    func testHardwareDrawsOnTheHeadset() throws {
        let env = ProcessInfo.processInfo.environment
        guard let seconds = env["PUNKTFUNK_VR_SECONDS"].flatMap(Double.init) else {
            throw XCTSkip("set PUNKTFUNK_VR_SECONDS to draw on a plugged-in PS VR2")
        }
        let hz = env["PUNKTFUNK_VR_HZ"].flatMap(Int.init) ?? 90
        let lagMs = env["PUNKTFUNK_VR_FRAME_LAG_MS"].flatMap(Double.init)
        guard NSRunningApplication.runningApplications(withBundleIdentifier: Self.appBundleID).isEmpty else {
            throw XCTSkip("the Punktfunk app is running, and a stream may be live: no picture on the headset")
        }

        let tracker = try XCTUnwrap(Psvr2Tracker())
        let feed = Feed()
        let device = Psvr2Device { _ in }
        Thread.sleep(forTimeInterval: 1)
        let busyUntil = Date() + 120
        while true {
            do {
                try device.open(onReport: { stream, bytes, t in feed.take(stream, bytes, Int64(t), tracker) },
                                onEnd: { e in feed.lock.withLock { feed.ended = e } })
                break
            } catch Psvr2Error.busy where Date() < busyUntil {
                Thread.sleep(forTimeInterval: 5)
            }
        }
        defer { device.close() }
        let calibration = try device.send(.lensCalibration)
        let distortion = try XCTUnwrap(Psvr2Reports.parseDistortion(calibration), "lens calibration")
        Thread.sleep(forTimeInterval: 0.5)
        let before = try XCTUnwrap(feed.lock.withLock { feed.status }, "no motion status")
        let optics = Psvr2Optics(distortion: distortion, ipdMM: before.ipdMM)
        let presenter = try XCTUnwrap(VrPresenter(tracker: tracker, optics: optics))

        // The pattern source: the head pose from `lagMs` ago, as a game's frame would carry it.
        let source = lagMs.map { PatternSource(lagNs: Int64($0 * 1e6)) }
        if let source {
            presenter.onRefresh = { pose, ns in source.remember(pose, at: ns) }
        }
        let display = try XCTUnwrap(Self.headsetDisplay(), "no PS VR2 display")
        let modeBefore = CGDisplayCopyDisplayMode(display)?.ioDisplayModeID
        let load0 = Self.loadAverage()
        let cpu0 = Self.cpu(), wall0 = Date()
        try MainActor.assumeIsolated { try presenter.start(refreshHz: hz) }
        defer { MainActor.assumeIsolated { presenter.stop() } }
        let stopSource = OSAllocatedUnfairLock(initialState: false)
        if let source {
            let planes = try VrPresenterTests.frame(try XCTUnwrap(MetalVideoPresenter.pipelines?.device), eye: 1024, VrPresenterTests.pattern)
            Thread {
                while !stopSource.withLock({ $0 }) {
                    if let (pose, generation) = source.lagged() {
                        presenter.submit(.planar(planes), renderPose: pose, trackingGeneration: generation)
                    }
                    Thread.sleep(forTimeInterval: 1 / Double(hz))
                }
            }.start()
        }
        RunLoop.main.run(until: Date() + seconds / 2)
        let during = feed.lock.withLock { feed.status }
        RunLoop.main.run(until: Date() + seconds / 2)
        stopSource.withLock { $0 = true }
        let s = presenter.stats()
        let wall = Date().timeIntervalSince(wall0), cpu = (Self.cpu() - cpu0) / wall * 100
        let load1 = Self.loadAverage()
        MainActor.assumeIsolated { presenter.stop() }
        XCTAssertEqual(CGDisplayCopyDisplayMode(display)?.ioDisplayModeID, modeBefore, "mode restored")

        func ms(_ v: VrSpread) -> String {
            String(format: "min %.2f, median %.2f, max %.2f ms (%d)", v.min, v.median, v.max, v.count)
        }
        print(String(format: "vr: %.1f s at %d Hz, load %.1f before, %.1f after; process CPU %.1f %% of one core",
                     wall, hz, load0, load1, cpu))
        print("vr: display link \(before.displayLink) before, \(during?.displayLink ?? 255) during; worn \(during?.worn ?? false); lens distance \(before.ipdMM) mm")
        print("vr: \(s.refreshes) refreshes, \(s.lateCallbacks) late callbacks, \(s.presented) presented, \(s.dropped) never shown, \(s.missedRefreshes) missed refreshes, \(s.noPose) without a pose")
        print("vr: frames \(s.frames); refreshes turned \(s.turned), held \(s.held), room only \(s.roomOnly)")
        print("vr: missed at (s): " + s.missedAt.prefix(40).map { String(format: "%.2f", $0) }.joined(separator: " "))
        let gaps = zip(s.missedAt.dropFirst(), s.missedAt).map { $0 - $1 }.sorted()
        if !gaps.isEmpty {
            print(String(format: "vr: seconds between misses: min %.2f, median %.2f, max %.2f",
                         gaps.first!, gaps[gaps.count / 2], gaps.last!))
        }
        print("vr: pose age " + ms(s.poseAgeMs))
        print("vr: prediction " + ms(s.predictionMs))
        print("vr: target to shown " + ms(s.presentLagMs))
        print("vr: refresh CPU " + ms(s.cpuMs) + "; GPU " + ms(s.gpuMs))
        XCTAssertNil(feed.lock.withLock { feed.ended })
        XCTAssertGreaterThan(s.presented, 0)
    }

    static func headsetDisplay() -> CGDirectDisplayID? {
        var ids = [CGDirectDisplayID](repeating: 0, count: 16)
        var n: UInt32 = 0
        CGGetOnlineDisplayList(16, &ids, &n)
        return ids.prefix(Int(n)).first {
            CGDisplayVendorNumber($0) == VrDisplay.vendor && CGDisplayModelNumber($0) == VrDisplay.model
        }
    }

    static func loadAverage() -> Double {
        var l = [0.0, 0, 0]
        getloadavg(&l, 3)
        return l[0]
    }

    static func cpu() -> Double {
        var r = rusage()
        getrusage(RUSAGE_SELF, &r)
        return Double(r.ru_utime.tv_sec + r.ru_stime.tv_sec) + Double(r.ru_utime.tv_usec + r.ru_stime.tv_usec) / 1e6
    }

    /// The USB reports into the tracker, and the newest headset status.
    final class Feed: @unchecked Sendable {
        let lock = NSLock()
        var status: Psvr2Status?
        var ended: Psvr2Error?

        func take(_ stream: Psvr2Device.Stream, _ bytes: UnsafeRawBufferPointer, _ t: Int64, _ tracker: Psvr2Tracker) {
            switch stream {
            case .motion:
                if let s = try? tracker.feedMotion(bytes, arrivalNs: t) { lock.withLock { status = s } }
            case .pose:
                try? tracker.feedPose(bytes, arrivalNs: t)
            case .gaze:
                break
            }
        }
    }

    /// The poses the presenter drew with, for frames that lag the head by `lagNs`.
    final class PatternSource: @unchecked Sendable {
        let lagNs: Int64
        private let lock = OSAllocatedUnfairLock()
        private var ring = [(pose: Psvr2Pose, ns: Int64)?](repeating: nil, count: 256)
        private var next = 0

        init(lagNs: Int64) { self.lagNs = lagNs }

        func remember(_ pose: Psvr2Pose, at ns: Int64) {
            lock.withLockUnchecked {
                ring[next] = (pose, ns)
                next = (next + 1) % ring.count
            }
        }

        /// The newest pose at least `lagNs` before the newest, as a render pose.
        func lagged() -> (VrRenderPose, UInt64)? {
            let found = lock.withLockUnchecked { () -> Psvr2Pose? in
                guard let newest = ring[(next + ring.count - 1) % ring.count]?.ns else { return nil }
                return ring.compactMap { $0 }.filter { $0.ns <= newest - lagNs }.max { $0.ns < $1.ns }?.pose
            }
            guard let p = found else { return nil }
            var c = PunktfunkVrRenderPose()
            c.position = (p.position.x, p.position.y, p.position.z)
            c.orientation = cQuat(p.orientation)
            return (VrRenderPose(c), p.trackingGeneration)
        }
    }
}
#endif
