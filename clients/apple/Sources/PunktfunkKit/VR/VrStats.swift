// The VR presenter's numbers: what it counted since its start, each distribution's spread, and
// the counters and trace it writes them into.

#if os(macOS) || os(visionOS)
import Foundation
import os

/// What the presenter counted since `start`. A gap of n refreshes between two presents missed
/// n - 1, measured from the drawables' presented times.
public struct VrPresentStats: Sendable, Equatable {
    /// Display link callbacks, and those over 1.5 refreshes after the one before.
    public var refreshes = 0
    public var lateCallbacks = 0
    /// Drawables shown on the panel, and drawables the system never showed.
    public var presented = 0
    public var dropped = 0
    public var missedRefreshes = 0
    /// Refreshes drawn with the last pose because the tracker had none.
    public var noPose = 0
    /// Frames handed to `submit`, and refreshes by what they showed over the waiting room.
    public var frames = 0
    public var turned = 0
    public var held = 0
    public var roomOnly = 0
    /// The pose's age past its pose report, at the moment it was predicted for.
    public var poseAgeMs = VrSpread()
    /// From the refresh's start to the moment its pose was predicted for.
    public var predictionMs = VrSpread()
    /// From the link's target time to the moment the drawable was shown.
    public var presentLagMs = VrSpread()
    public var cpuMs = VrSpread()
    public var gpuMs = VrSpread()
    /// Seconds from the first present to each gap that missed refreshes; the first 4096.
    public var missedAt: [Double] = []
    /// How long the room screen has waited for its next picture, or for its first since it stopped
    /// being hidden; nil while it is hidden.
    public var roomScreenWaitS: Double?
    /// The room screen's picture is late: the caller says so on the card. The screen never tells by
    /// itself.
    public var roomScreenIsStale: Bool { (roomScreenWaitS ?? 0) > VrRoomScreen.staleS }
}

/// A distribution's count, least, median and most. The median is good to 0.05 ms.
public struct VrSpread: Sendable, Equatable {
    public var count = 0
    public var min = 0.0
    public var median = 0.0
    public var max = 0.0

    func scaled(by k: Double) -> VrSpread {
        VrSpread(count: count, min: min * k, median: median * k, max: max * k)
    }

    /// "count least/median/most", for a log line.
    var logged: String { "\(count) " + [min, median, max].map { String(format: "%.2f", $0) }.joined(separator: "/") }
}

/// One line a refresh, for the hardware test, in storage allocated once.
final class VrTrace {
    struct Row: Equatable {
        /// The callback's time, the link's own deadline for it, and the time its picture is due.
        var at: CFTimeInterval
        var deadline: CFTimeInterval
        var target: CFTimeInterval
        /// When the picture was on the panel; 0 if it never was.
        var shown: CFTimeInterval = 0
    }

    private let rows: UnsafeMutableBufferPointer<Row>
    fileprivate(set) var count = 0

    init(capacity: Int) {
        rows = .allocate(capacity: capacity)
        rows.initialize(repeating: Row(at: 0, deadline: 0, target: 0))
    }

    deinit { rows.deallocate() }

    /// The new row's index; past the end it is dropped.
    func add(_ row: Row) -> Int {
        if count < rows.count { rows[count] = row }
        count += 1
        return count - 1
    }

    func shown(_ row: Int, at time: CFTimeInterval) {
        if row < rows.count { rows[row].shown = time }
    }

    /// `VrTally.traced` reads it under the lock its writers hold.
    var all: [Row] { Array(rows.prefix(count)) }
}

/// The presenter's counters, written from the render thread and Metal's callback threads. Its
/// storage is allocated once, so a write never allocates.
final class VrTally: @unchecked Sendable {
    private let lock = OSAllocatedUnfairLock()
    private var s = VrPresentStats()
    private var period: CFTimeInterval = 1.0 / 90
    private var lastCallback: CFTimeInterval = 0
    private var firstPresent: CFTimeInterval = 0
    private var lastPresent: CFTimeInterval = 0
    /// The last few drawables' target times, by drawable id.
    private var targets = [(id: Int, target: CFTimeInterval, row: Int)](repeating: (-1, 0, 0), count: 8)
    private var nextTarget = 0
    private let misses = UnsafeMutableBufferPointer<Double>.allocate(capacity: 4096)
    private var missCount = 0
    /// Every refresh, for the hardware test. Set before `start`.
    var trace: VrTrace?
    private let poseAge = Histogram(), prediction = Histogram(), presentLag = Histogram()
    private let cpu = Histogram(), gpuTime = Histogram()

    deinit { misses.deallocate() }

    func reset(period: CFTimeInterval) {
        lock.withLockUnchecked {
            s = VrPresentStats()
            self.period = period
            lastCallback = 0
            firstPresent = 0
            lastPresent = 0
            missCount = 0
            targets = targets.map { _ in (-1, 0, 0) }
            trace?.count = 0
            [poseAge, prediction, presentLag, cpu, gpuTime].forEach { $0.reset() }
        }
    }

    func refreshed(at now: CFTimeInterval, deadline: CFTimeInterval = 0, target: CFTimeInterval, drawable: Int,
                   use: VrFrameRule.Use = .room, poseAgeMs: Double?, predictionMs: Double, cpuMs: Double) {
        lock.withLockUnchecked {
            s.refreshes += 1
            switch use {
            case .turned: s.turned += 1
            case .held: s.held += 1
            case .room: s.roomOnly += 1
            }
            if lastCallback > 0, now - lastCallback > period * 1.5 { s.lateCallbacks += 1 }
            lastCallback = now
            let row = trace?.add(.init(at: now, deadline: deadline, target: target)) ?? 0
            targets[nextTarget] = (drawable, target, row)
            nextTarget = (nextTarget + 1) % targets.count
            if let poseAgeMs { poseAge.add(poseAgeMs) } else { s.noPose += 1 }
            prediction.add(predictionMs)
            cpu.add(cpuMs)
        }
    }

    /// True for the first drawable shown since `reset`. A drawable that is not among the last
    /// eight refreshed since then is not counted: a handler can come after the next start.
    @discardableResult
    func presented(_ drawable: Int, at time: CFTimeInterval) -> Bool {
        lock.withLockUnchecked {
            guard let t = targets.first(where: { $0.id == drawable }) else { return false }
            guard time > 0 else {
                s.dropped += 1
                return false
            }
            s.presented += 1
            presentLag.add((time - t.target) * 1000)
            trace?.shown(t.row, at: time)
            if lastPresent > 0 {
                let missed = Int(((time - lastPresent) / period).rounded()) - 1
                if missed > 0 {
                    s.missedRefreshes += missed
                    if missCount < misses.count {
                        misses[missCount] = time - firstPresent
                        missCount += 1
                    }
                }
            } else {
                firstPresent = time
            }
            lastPresent = time
            return s.presented == 1
        }
    }

    /// The refreshes traced so far. Metal's handlers may still write after `stop`.
    func traced() -> [VrTrace.Row] { lock.withLockUnchecked { trace?.all ?? [] } }

    func submitted() { lock.withLockUnchecked { s.frames += 1 } }

    func gpu(ms: Double) { lock.withLockUnchecked { gpuTime.add(ms) } }

    /// Copies the counters under the lock and summarises them outside it, so a reader never holds
    /// up a refresh.
    func snapshot() -> VrPresentStats {
        let copies = [poseAge, prediction, presentLag, cpu, gpuTime].map { _ in Histogram() }
        var missed = [Double](repeating: 0, count: misses.count), n = 0
        var out = lock.withLockUnchecked { () -> VrPresentStats in
            for (copy, h) in zip(copies, [poseAge, prediction, presentLag, cpu, gpuTime]) { copy.copy(h) }
            missed.withUnsafeMutableBufferPointer { _ = $0.update(fromContentsOf: misses) }
            n = missCount
            return s
        }
        out.missedAt = Array(missed.prefix(n))
        out.poseAgeMs = copies[0].spread
        out.predictionMs = copies[1].spread
        out.presentLagMs = copies[2].spread
        out.cpuMs = copies[3].spread
        out.gpuMs = copies[4].spread
        return out
    }

    /// Bins of 0.05 ms from -10 to 100 ms; the ends take what lies past them.
    final class Histogram {
        static let low = -10.0, width = 0.05
        private let bins = UnsafeMutableBufferPointer<UInt32>.allocate(capacity: 2200)
        private var count = 0, least = Double.infinity, most = -Double.infinity

        init() { reset() }
        deinit { bins.deallocate() }

        func reset() {
            bins.initialize(repeating: 0)
            (count, least, most) = (0, .infinity, -.infinity)
        }

        func copy(_ other: Histogram) {
            _ = bins.update(fromContentsOf: other.bins)
            (count, least, most) = (other.count, other.least, other.most)
        }

        func add(_ ms: Double) {
            guard ms.isFinite else { return }
            let i = Int(((ms - Self.low) / Self.width).rounded(.down))
            bins[min(max(i, 0), bins.count - 1)] += 1
            count += 1
            least = Swift.min(least, ms)
            most = Swift.max(most, ms)
        }

        var spread: VrSpread {
            guard count > 0 else { return VrSpread() }
            var seen = 0, median = 0.0
            for i in 0..<bins.count {
                seen += Int(bins[i])
                if seen * 2 >= count {
                    median = Self.low + (Double(i) + 0.5) * Self.width
                    break
                }
            }
            return VrSpread(count: count, min: least, median: Swift.min(Swift.max(median, least), most), max: most)
        }
    }
}
#endif
