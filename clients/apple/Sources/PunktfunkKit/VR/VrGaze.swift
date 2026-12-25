// Where the player looks (CONTEXT.md, *Gaze*), on its way from the headset to a VR game. It goes out
// only while the player agreed and the host's newest frames ask for it (CONTEXT.md, *Gaze wanted*),
// and only about as long is the headset asked for it and its gaze stream read. `VrStreamSession`
// holds one `VrGaze` a stream, `VrGazeTests` drives it with a fake headset. No direction reaches a
// log line.

#if os(macOS)
import Foundation
import os
import PunktfunkCore
import PunktfunkShared

private let gazeLog = ClientLog(category: "vr")

/// The player's answer to the question before the first VR stream, on this Mac. Two values, because
/// an answer that was never given is not a no.
public enum VrGazeConsent {
    public static func isAsked(_ defaults: UserDefaults = .standard) -> Bool {
        defaults.bool(forKey: DefaultsKey.vrGazeAsked)
    }

    static func isGiven(_ defaults: UserDefaults) -> Bool {
        defaults.object(forKey: DefaultsKey.vrShareGaze) as? Bool ?? SettingDefault.vrShareGaze
    }

    public static func answer(_ share: Bool, _ defaults: UserDefaults = .standard) {
        defaults.set(share, forKey: DefaultsKey.vrShareGaze)
        defaults.set(true, forKey: DefaultsKey.vrGazeAsked)
    }
}

/// One gaze report and when it reached this Mac, in `CLOCK_UPTIME_RAW` ns. Printed, it shows no
/// direction, as `Psvr2Gaze` shows none.
struct VrGazeReading: Sendable {
    var gaze: Psvr2Gaze
    var ns: Int64
}

/// Which of the headset's directions the host gets. `PUNKTFUNK_VR_GAZE_FROM`, a diagnostic switch,
/// picks one to compare them. The openness is each eye's own.
enum VrGazeFrom: String {
    case both, left, right
    /// The headset's one direction for both eyes, sent for each.
    case combined

    init(asked: String?) { self = asked.flatMap(Self.init(rawValue:)) ?? .both }

    func eyes(_ gaze: Psvr2Gaze, measuredNs: UInt64) -> VrEyes {
        let openness = { (eye: Psvr2Eye) -> Float? in eye.blink.map { $0 ? 0 : 1 } }
        var eyes = VrEyes(
            measuredNs: measuredNs, leftGaze: gaze.left.direction, rightGaze: gaze.right.direction,
            leftOpenness: openness(gaze.left), rightOpenness: openness(gaze.right))
        switch self {
        case .both: break
        case .left: (eyes.rightGaze, eyes.rightOpenness) = (nil, nil)
        case .right: (eyes.leftGaze, eyes.leftOpenness) = (nil, nil)
        case .combined: (eyes.leftGaze, eyes.rightGaze) = (gaze.combinedDirection, gaze.combinedDirection)
        }
        return eyes
    }
}

/// The gaze of one VR stream: has the headset report it and adds it to the states.
///
/// `frame` comes from a decoder's thread, `add` from the pose queue, `look`, `linkLost` and `end`
/// from the session's control queue. The headset's requests go out on a queue of its own, one at a
/// time, because each may block for a second.
final class VrGaze: @unchecked Sendable {
    /// The headset goes on this long after the last frame that asked, so that a loading screen does
    /// not switch it off and on.
    static let keepNs: Int64 = 1_000_000_000
    /// A frame that asked, or a report, counts for a state no longer than this.
    static let freshNs: Int64 = 100_000_000
    /// From a request that the headset did not take to the next: the first wait, and the longest one
    /// after it doubled with each further refusal. Brightness and cameras share the control endpoint.
    static let retryNs: Int64 = 1_000_000_000
    static let mostRetryNs: Int64 = 30_000_000_000

    private struct State {
        /// The newest render pose asked for gaze.
        var wanted = false
        /// When a frame last asked.
        var askedNs: Int64?
        /// What the headset shall do.
        var on = false
        /// When a request that failed goes out again.
        var retryNs: Int64?
        /// The states that may hold a gaze, and those that had a direction.
        var states = 0, withGaze = 0
    }

    private let headset: VrHeadsetPort
    private let defaults: UserDefaults
    private let from: VrGazeFrom
    private let now: @Sendable () -> Int64
    private let state = OSAllocatedUnfairLock(initialState: State())
    private let requests: DispatchQueue
    // Touched on `requests`.
    /// What the headset was told last; nil after a request that failed, which it may have taken.
    private var told: Bool? = false
    /// The refusals in a row of one request, and the wait after the newest.
    private var refused: (on: Bool, waitNs: Int64)?
    private var over = false
    private var onSinceNs: Int64?
    private var onNs: Int64 = 0

    init(headset: VrHeadsetPort, defaults: UserDefaults = .standard,
         from: VrGazeFrom = VrGazeFrom(asked: ProcessInfo.processInfo.environment["PUNKTFUNK_VR_GAZE_FROM"]),
         now: @escaping @Sendable () -> Int64 = { Int64(Psvr2Device.now()) },
         requests: DispatchQueue = DispatchQueue(label: "io.unom.punktfunk.vr-gaze", qos: .userInitiated)) {
        (self.headset, self.defaults, self.from) = (headset, defaults, from)
        (self.now, self.requests) = (now, requests)
    }

    /// One frame of the live link. A frame that lost its render pose says nothing about gaze.
    func frame(_ pose: VrRenderPose?) {
        guard let pose else { return }
        let now = now()
        state.withLock {
            $0.wanted = pose.gazeWanted
            if pose.gazeWanted { $0.askedNs = now }
        }
    }

    /// Has the headset report gaze or not, as the player's answer, the frames and its gaze stream say
    /// now.
    func look() {
        let now = now(), may = VrGazeConsent.isGiven(defaults) && !headset.gazeLost
        let due = state.withLock { s -> Bool in
            let was = s.on
            s.on = may && s.askedNs.map { now - $0 < Self.keepNs } ?? false
            let again = s.retryNs.map { now >= $0 } ?? false
            if s.on != was || again { s.retryNs = nil }
            return s.on != was || again
        }
        if due { requests.async { [self] in request() } }
    }

    /// Adds both eyes to a complete state, with the time their report came. `toHostNs` takes an
    /// uptime to the host's clock. The answer is read for every state.
    func add(to vrState: inout PunktfunkVrState, toHostNs: Int64) {
        guard vrState.present & UInt8(PUNKTFUNK_VR_STATE_COMPLETE) != 0 else { return }
        let now = now()
        let wanted = state.withLock { s in s.wanted && s.askedNs.map { now - $0 <= Self.freshNs } ?? false }
        guard wanted, VrGazeConsent.isGiven(defaults) else { return }
        let reading = headset.gaze.flatMap { now - $0.ns <= Self.freshNs ? $0 : nil }
        let eyes = reading.map { from.eyes($0.gaze, measuredNs: UInt64(clamping: $0.ns &+ toHostNs)) }
        state.withLock {
            $0.states += 1
            if eyes?.leftGaze != nil || eyes?.rightGaze != nil { $0.withGaze += 1 }
        }
        guard let eyes else { return }
        (vrState.eyes, vrState.eyes_ns) = (eyes.c, eyes.measuredNs)
        vrState.present |= UInt8(PUNKTFUNK_VR_STATE_EYES)
    }

    /// The link is gone, and with it what its frames asked for.
    func linkLost() {
        state.withLock { ($0.wanted, $0.askedNs) = (false, nil) }
        look()
    }

    /// After `linkLost`: waits until the headset was asked to stop, and switches nothing more. A
    /// request that the headset refused gets one last try first. The stream's end waits no longer than
    /// one request takes: with another still under way, "off" goes out after this returned.
    func end() {
        let last = DispatchWorkItem { [self] in
            if told == nil { request() }
            over = true
            let s = state.withLock { $0 }
            gazeLog.info("vr gaze on_s=\(onNs / 1_000_000_000) states=\(s.states) with_gaze=\(s.withGaze)")
        }
        requests.async(execute: last)
        _ = last.wait(timeout: .now() + Psvr2Device.sendS)
    }

    private func request() {
        let on = state.withLock { $0.on }
        guard !over, told != on else { return }
        do {
            let sent = try headset.setGaze(on)
            (told, refused) = (on, nil)
            if sent { gazeLog.info("vr gaze \(on ? "on" : "off")") }
        } catch {
            let before = refused.flatMap { $0.on == on ? $0.waitNs : nil }
            if before == nil { gazeLog.warning("switch vr gaze \(on ? "on" : "off"): \(error)") }
            let wait = before.map { min(2 * $0, Self.mostRetryNs) } ?? Self.retryNs
            (told, refused) = (nil, (on, wait))
            state.withLock { $0.retryNs = now() + wait }
        }
        if told == true { onSinceNs = now() } else if let since = onSinceNs {
            onNs += now() - since
            onSinceNs = nil
        }
    }
}
#endif
