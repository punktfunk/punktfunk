// The VR presenter on a plugged-in PS VR2, with no session:
// `PUNKTFUNK_VR_SECONDS=600 swift test --filter VrPresenterHardwareTests` draws the waiting room
// on the headset for that long and prints how the refreshes went. `PUNKTFUNK_VR_HZ` picks 90
// (default) or 120. `PUNKTFUNK_VR_FRAME_LAG_MS=40` also feeds a test pattern drawn for the head
// pose that many milliseconds old, turned to the newest pose like a game's frame.
// `PUNKTFUNK_VR_TRACE=<file>` writes one CSV line a refresh there once the run is over.
//
// It draws only while the Punktfunk app is closed or idle, and stops at once if the app turns busy:
// a busy app may be showing a stream. It never signals the app.

#if os(macOS)
import AppKit
import os
import PunktfunkCore
import XCTest
@testable import PunktfunkKit

final class VrPresenterHardwareTests: XCTestCase {
    /// The Punktfunk client app. While it shows a stream, no picture goes on the headset.
    static let appBundleID = "io.unom.punktfunk"
    /// Under this share of one core over `sampleS` the app is idle; a client decoding a stream
    /// runs far above it.
    static let idleShare = 0.02
    static let sampleS = 2.0
    /// How often the app is checked again during a run.
    static let recheckS = 10.0
    /// The most refreshes a run may miss, of all it had.
    static let missedShare = 0.002

    func testHardwareDrawsOnTheHeadset() throws {
        let env = ProcessInfo.processInfo.environment
        guard let seconds = env["PUNKTFUNK_VR_SECONDS"].flatMap(Double.init) else {
            throw XCTSkip("set PUNKTFUNK_VR_SECONDS to draw on a plugged-in PS VR2")
        }
        let hz = env["PUNKTFUNK_VR_HZ"].flatMap(Int.init) ?? 90
        let lagMs = env["PUNKTFUNK_VR_FRAME_LAG_MS"].flatMap(Double.init)
        let verdict = Self.appShare()
        print("vr: guard: Punktfunk app " + (verdict.map { String(format: "running, %.2f %% of one core", $0 * 100) } ?? "not running"))
        guard (verdict ?? 0) < Self.idleShare else {
            throw XCTSkip("the Punktfunk app is busy, and a stream may be live: no picture on the headset")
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
        weak var session = device.sessionObject
        defer { device.close() }
        let calibration = try device.send(.lensCalibration)
        let distortion = try XCTUnwrap(Psvr2Reports.parseDistortion(calibration), "lens calibration")
        Thread.sleep(forTimeInterval: 0.5)
        let before = try XCTUnwrap(feed.lock.withLock { feed.status }, "no motion status")
        let optics = Psvr2Optics(distortion: distortion, ipdMM: before.ipdMM)
        let presenter = try XCTUnwrap(VrPresenter(tracker: tracker, optics: optics))
        let trace = VrTrace(capacity: Int((seconds + 5) * Double(hz)))
        presenter.tally.trace = trace

        // The pattern source: the head pose from `lagMs` ago, as a game's frame would carry it.
        let source = lagMs.map { PatternSource(lagNs: Int64($0 * 1e6)) }
        let display = try XCTUnwrap(Self.headsetDisplay(), "no PS VR2 display")
        let modeBefore = CGDisplayCopyDisplayMode(display)?.ioDisplayModeID
        let load0 = Self.loadAverage()
        let cpu0 = Self.cpu(), wall0 = Date()
        let ended = OSAllocatedUnfairLock<VrPresenterError?>(initialState: nil)
        try MainActor.assumeIsolated {
            try presenter.start(
                refreshHz: hz, onRefresh: source.map { s in { pose, ns, _ in if let pose { s.remember(pose, at: ns) } } },
                onEnd: { why in ended.withLock { $0 = why } })
        }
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
        // The app is sampled off the main thread, so the run loop keeps serving the window.
        let busy = OSAllocatedUnfairLock<Double?>(initialState: nil)
        Thread {
            while !stopSource.withLock({ $0 }) {
                if let share = Self.appShare(), share >= Self.idleShare { busy.withLock { $0 = share } }
                Thread.sleep(forTimeInterval: Self.recheckS - Self.sampleS)
            }
        }.start()
        var during: Psvr2Status?
        let end = Date() + seconds
        while Date() < end, busy.withLock({ $0 }) == nil, ended.withLock({ $0 }) == nil {
            RunLoop.main.run(until: min(end, Date() + 0.25))
            if during == nil, Date() > wall0 + seconds / 2 { during = feed.lock.withLock { feed.status } }
        }
        let s = presenter.stats()
        MainActor.assumeIsolated { presenter.stop() }
        stopSource.withLock { $0 = true }
        let wall = Date().timeIntervalSince(wall0), cpu = (Self.cpu() - cpu0) / wall * 100
        let load1 = Self.loadAverage()
        device.close()
        if let share = busy.withLock({ $0 }) {
            print(String(format: "vr: CUT SHORT after %.1f s: the Punktfunk app turned busy, %.1f %% of one core", wall, share * 100))
        }
        if let why = ended.withLock({ $0 }) { print("vr: CUT SHORT after \(Int(wall)) s: \(why)") }
        XCTAssertEqual(CGDisplayCopyDisplayMode(display)?.ioDisplayModeID, modeBefore, "mode restored")
        // The window server takes a closed window off the screen a moment after `stop`.
        let closing = Date() + 2
        while Self.ourWindows() > 0, Date() < closing { RunLoop.main.run(until: Date() + 0.05) }
        XCTAssertEqual(Self.ourWindows(), 0, "no window of ours left on screen")
        XCTAssertNil(session, "USB session closed")
        print("vr: after: mode \(CGDisplayCopyDisplayMode(display)?.ioDisplayModeID ?? 0) (was \(modeBefore ?? 0)), our windows on screen \(Self.ourWindows()), USB session \(session == nil ? "closed" : "open")")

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
        let run = VrTraceSummary(trace.all, period: try VrPresenter.period(refreshHz: hz))
        print(String(format: "vr: panel at %.3f Hz; missed %.3f %%, at most %d in a row; callbacks off the panel's clock %.1f %%",
                     run.hz, run.missedShare * 100, run.longest, run.offClock * 100))
        print("vr: missed per minute: " + run.perMinute.map(String.init).joined(separator: " "))
        if let path = env["PUNKTFUNK_VR_TRACE"] {
            let lines = trace.all.map { String(format: "%.7f,%.7f,%.7f,%.7f", $0.at, $0.deadline, $0.target, $0.shown) }
            try (["callback,deadline,target,shown"] + lines).joined(separator: "\n")
                .write(toFile: path, atomically: true, encoding: .utf8)
        }
        print("vr: pose age " + ms(s.poseAgeMs))
        print("vr: prediction " + ms(s.predictionMs))
        print("vr: target to shown " + ms(s.presentLagMs))
        print("vr: refresh CPU " + ms(s.cpuMs) + "; GPU " + ms(s.gpuMs))
        XCTAssertNil(feed.lock.withLock { feed.ended })
        XCTAssertGreaterThan(s.presented, 0)
        XCTAssertLessThanOrEqual(run.missedShare, Self.missedShare, "refreshes missed")
    }

    static func headsetDisplay() -> CGDirectDisplayID? {
        var ids = [CGDirectDisplayID](repeating: 0, count: 16)
        var n: UInt32 = 0
        CGGetOnlineDisplayList(16, &ids, &n)
        return ids.prefix(Int(n)).first {
            CGDisplayVendorNumber($0) == VrDisplay.vendor && CGDisplayModelNumber($0) == VrDisplay.model
        }
    }

    /// The Punktfunk app's CPU share of one core over `sampleS`, user and system; nil when it is
    /// not running.
    static func appShare() -> Double? {
        let pids = NSRunningApplication.runningApplications(withBundleIdentifier: appBundleID).map(\.processIdentifier)
        guard !pids.isEmpty else { return nil }
        func ns() -> UInt64 {
            pids.reduce(0) { sum, pid in
                var info = rusage_info_v0()
                let rc = withUnsafeMutablePointer(to: &info) {
                    $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(pid, RUSAGE_INFO_V0, $0) }
                }
                return rc == 0 ? sum + info.ri_user_time + info.ri_system_time : sum
            }
        }
        var tb = mach_timebase_info_data_t()
        mach_timebase_info(&tb)
        let a = ns()
        Thread.sleep(forTimeInterval: sampleS)
        let ticks = Double(ns() - a)
        return ticks * Double(tb.numer) / Double(tb.denom) / 1e9 / sampleS
    }

    /// Windows of this process on screen.
    static func ourWindows() -> Int {
        let all = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]] ?? []
        return all.filter { ($0[kCGWindowOwnerPID as String] as? Int32) == getpid() }.count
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
            case .gaze, .pictures, .lights, .calibration:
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

/// How a traced run went, from the times its pictures were on the panel.
struct VrTraceSummary {
    /// The panel's measured rate.
    var hz = 0.0
    /// Refreshes with no new picture, of all; the most in a row; and by minute of the run.
    var missedShare = 0.0
    var longest = 0
    var perMinute: [Int] = []
    /// Callbacks more than 1 ms from the usual lead on their target. A link on the panel's own
    /// clock has next to none; one off it has many.
    var offClock = 0.0

    init(_ rows: [VrTrace.Row], period: Double) {
        let shown = rows.map(\.shown).filter { $0 > 0 }.sorted()
        guard let first = shown.first, let last = shown.last, last > first else { return }
        perMinute = [Int](repeating: 0, count: Int((last - first) / 60) + 1)
        for (a, b) in zip(shown, shown.dropFirst()) {
            let missed = max(0, Int(((b - a) / period).rounded()) - 1)
            perMinute[Int((b - first) / 60)] += missed
            longest = max(longest, missed)
        }
        let missed = perMinute.reduce(0, +)
        hz = Double(shown.count - 1 + missed) / (last - first)
        missedShare = Double(missed) / Double(shown.count + missed)
        let leads = rows.map { $0.target - $0.at }, usual = leads.sorted()[leads.count / 2]
        offClock = Double(leads.filter { abs($0 - usual) > 0.001 }.count) / Double(leads.count)
    }
}
#endif
