// The rules of a VR stream that need no headset: the tracking generations, the shape each frame is
// drawn with, the pose lead and the clock conversions.

#if os(macOS) || os(visionOS)
import Foundation

private let sessionLog = ClientLog(category: "vr")

/// The tracking generations the refreshes saw, as (moment, generation) at each change: the newest
/// eight. Moments are `CLOCK_UPTIME_RAW` ns, the instants the presenter predicted poses for.
struct VrGenerationLog {
    static let capacity = 8
    private var changes = [(ns: Int64, generation: UInt64)](repeating: (0, 0), count: capacity)
    private var count = 0

    /// Nothing for the generation noted last.
    mutating func note(_ generation: UInt64, at ns: Int64) {
        guard count == 0 || changes[(count - 1) % Self.capacity].generation != generation else { return }
        changes[count % Self.capacity] = (ns, generation)
        count += 1
    }

    /// The generation in force at `ns`: nil before the oldest change kept, and within `guardNs`
    /// of any change kept.
    func generation(at ns: Int64, guardNs: Int64) -> UInt64? {
        let kept = min(count, Self.capacity)
        var found: UInt64?
        for i in 0..<kept {
            let c = changes[(count - kept + i) % Self.capacity]
            let d = ns.subtractingReportingOverflow(c.ns)
            if !d.overflow, d.partialValue.magnitude < guardNs.magnitude { return nil }
            if c.ns <= ns { found = c.generation }
        }
        return found
    }
}

/// The shape each frame of one VR stream is drawn with (`CONTEXT.md`), and what the stream's last log
/// line says of them. A redial goes on with the shape of the frame before it.
struct VrFrameShapes {
    /// What each connect of the stream names.
    let strongest: SIMD2<Float>
    private var last = VrShape.flat
    /// Frames drawn with a shape, and frames drawn flat because the one they named is over the strongest.
    /// A trailer's numbers that are no shape come from the library as flat, and count in neither.
    private var shaped = 0, refused = 0

    init(strongest: SIMD2<Float>) { self.strongest = strongest }

    /// The strongest shape a stream names by itself. At 0.8 the middle gets about 1.5 times the flat
    /// picture's pixels per degree; 1 looks no sharper in the headset and leaves the rim fewer pixels.
    static let preferred = SIMD2<Float>(repeating: 0.8)

    /// `asked` is `PUNKTFUNK_VR_SHAPE`, a diagnostic switch: one number from 0 to 1 for both axes, 0 for
    /// flat. Unset names `preferred`. Anything else names no shape, and the log says so: a flat picture
    /// must not be judged as a shaped one.
    static func strongest(asked: String?) -> SIMD2<Float> {
        guard let asked else { return preferred }
        if let k = Float(asked), (0...1).contains(k) { return SIMD2(repeating: k) }
        sessionLog.warning("no strongest shape from 0 to 1, every picture flat PUNKTFUNK_VR_SHAPE=\(asked)")
        return VrShape.flat
    }

    /// The shape to draw the next frame with. `named` is the one in its trailer. Without a trailer the
    /// frame is taken to have the shape of the frame before.
    mutating func next(_ named: SIMD2<Float>?) -> SIMD2<Float> {
        if let named {
            // Also false for a number that is not finite.
            let reads = (0...strongest.x).contains(named.x) && (0...strongest.y).contains(named.y)
            if !reads { refused += 1 }
            last = reads ? named : VrShape.flat
        }
        if last != VrShape.flat { shaped += 1 }
        return last
    }

    /// Each shape as x,y.
    var line: String {
        func said(_ k: SIMD2<Float>) -> String { String(format: "%.3f,%.3f", k.x, k.y) }
        return "strongest=\(said(strongest)) shaped=\(shaped) refused=\(refused) last=\(said(last))"
    }
}

/// The pose lead of one link (`CONTEXT.md`), following the light delay of each picture's first
/// drawing. It stays 0 for the first `warmup` pictures, then moves one step toward `share` of each
/// delay, so it settles on the median and one odd picture moves it one step. The delay drifts
/// through a whole refresh as the host's and the headset's refreshes beat, then jumps back; the
/// step keeps the player from seeing either.
struct VrLead {
    /// A fast hand that SteamVR carries over the whole delay overshoots, so the lead covers only
    /// part of the delay.
    static let share = 0.7
    static let warmup = 30
    /// At most once a refresh: 0.2 mm for a hand at 2 m/s.
    static let stepNs: Int64 = 100_000
    static let maxNs: Int64 = 60_000_000
    /// A delay outside this is a wrong number.
    static let trueNs: ClosedRange<Int64> = 0...250_000_000

    private(set) var ns: Int64 = 0
    private var pictures = 0

    /// One picture's light delay; false when it can't be true and was left out.
    @discardableResult
    mutating func shown(delayNs: Int64) -> Bool {
        guard Self.trueNs.contains(delayNs) else { return false }
        pictures += 1
        guard pictures > Self.warmup else { return true }
        let aim = min(Int64(Double(delayNs) * Self.share), Self.maxNs)
        ns += min(max(aim - ns, -Self.stepNs), Self.stepNs)
        return true
    }
}

/// This device's `CLOCK_UPTIME_RAW`, which the tracker and the presenter count in, against the host's
/// session clock, which pose sample times and render poses count in: this device's `CLOCK_REALTIME`
/// plus the connection's clock offset. Wrapping: a host's value never traps.
enum VrClock {
    /// `CLOCK_UPTIME_RAW`, ns: the clock ARKit and the display link stamp on.
    static func uptimeNowNs() -> Int64 { Int64(clock_gettime_nsec_np(CLOCK_UPTIME_RAW)) }

    static func hostNs(uptimeNs: Int64, offsetNs: Int64, realNow: Int64 = realtimeNowNs(),
                       upNow: Int64 = uptimeNowNs()) -> Int64 {
        uptimeNs &- upNow &+ realNow &+ offsetNs
    }

    static func uptimeNs(hostNs: UInt64, offsetNs: Int64, realNow: Int64 = realtimeNowNs(),
                         upNow: Int64 = uptimeNowNs()) -> Int64 {
        Int64(bitPattern: hostNs) &- offsetNs &- realNow &+ upNow
    }
}
#endif
