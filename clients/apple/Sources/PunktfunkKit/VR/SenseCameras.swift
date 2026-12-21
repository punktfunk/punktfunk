// The headset's cameras while they place the hands. The headset finds the controllers' lights in
// its cameras' pictures and sends them 60 times a second, with its camera calibration once at the
// start. `SenseCameras` takes both from the USB queue to the core on a queue of its own, and
// switches the cameras on and off. `SenseControllers` makes it when a hand calibration file is
// there, and ends it. `VrHandsTests` drives it with fakes.

#if os(macOS)
import Foundation
import os
import PunktfunkCore

private let camerasLog = ClientLog(category: "vr")

/// The cameras' reports of one VR stream on their way to the core, and the cameras' switch.
final class SenseCameras: @unchecked Sendable {
    /// Light reports that may wait while the core solves one; past it the oldest goes. Three are
    /// 50 ms at 60 a second, as far as the core carries a hand's place meanwhile.
    static let mostLights = 3

    private struct Report {
        let source: Int32
        let bytes: [UInt8]
        let ns: Int64
    }

    private struct Waiting {
        /// False once the placing ends: nothing more is taken.
        var live = true
        var reports: [Report] = []
        var dropped = 0
    }

    private let core: SenseCore
    private let setMode: @Sendable (Psvr2CameraMode) throws -> Void
    private let onFed: @Sendable () -> Void
    private let onLost: @Sendable (String) -> Void
    /// The reports go into the core here: a light report can take 14 ms there.
    private let queue = DispatchQueue(label: "io.unom.punktfunk.vr-lights", qos: .userInteractive)
    private let waiting = OSAllocatedUnfairLock(initialState: Waiting())
    /// The cameras' mode requests, one at a time: each blocks for the headset.
    private let modes = DispatchQueue(label: "io.unom.punktfunk.vr-cameras", qos: .userInitiated)
    /// A request to switch them on went out, also one that failed. Touched on `modes`.
    private var asked = false

    /// `setMode` sends the headset one request and may block. `onFed` runs after each light report
    /// the core was given, `onLost` with the reason when the cameras can place no hand any more.
    init(core: SenseCore, setMode: @escaping @Sendable (Psvr2CameraMode) throws -> Void,
         onFed: @escaping @Sendable () -> Void, onLost: @escaping @Sendable (String) -> Void) {
        (self.core, self.setMode, self.onFed, self.onLost) = (core, setMode, onFed, onLost)
    }

    /// Light reports that went before the core saw them.
    var dropped: Int { waiting.withLock { $0.dropped } }

    // MARK: From the headset

    /// Switches the cameras on, once the headset is open. Blocks up to a second.
    func begin() {
        modes.sync {
            guard waiting.withLock({ $0.live }) else { return }
            asked = true
            do {
                try setMode(.controllers)
                camerasLog.info("vr cameras on, for the hands")
            } catch { fail("\(error)") }
        }
    }

    /// One light report. Copies it and returns.
    func lights(_ bytes: UnsafeRawBufferPointer, at ns: Int64) {
        take(Report(source: PUNKTFUNK_PSVR2_SOURCE_LIGHTS, bytes: [UInt8](bytes), ns: ns))
    }

    /// One transfer of the camera calibration, without which no hand is placed: never dropped.
    func calibration(_ bytes: UnsafeRawBufferPointer, at ns: Int64) {
        take(Report(source: PUNKTFUNK_PSVR2_SOURCE_CAMERA_CALIBRATION, bytes: [UInt8](bytes), ns: ns))
    }

    /// The light or the calibration stream failed, alone.
    func lost(_ error: Error) { fail("\(error)") }

    private func fail(_ why: String) {
        stop()
        onLost(why)
    }

    private func take(_ report: Report) {
        let taken = waiting.withLock { w -> Bool in
            guard w.live else { return false }
            w.reports.append(report)
            let lights = w.reports.filter { $0.source == PUNKTFUNK_PSVR2_SOURCE_LIGHTS }.count
            if lights > Self.mostLights,
               let oldest = w.reports.firstIndex(where: { $0.source == PUNKTFUNK_PSVR2_SOURCE_LIGHTS }) {
                w.reports.remove(at: oldest)
                w.dropped += 1
            }
            return true
        }
        if taken { queue.async { [self] in feedNext() } }
    }

    /// One block runs for each report taken, so the ones for dropped reports find nothing.
    private func feedNext() {
        guard let next = waiting.withLock({ $0.reports.isEmpty ? nil : $0.reports.removeFirst() }) else { return }
        _ = next.bytes.withUnsafeBytes { core.feed(next.source, $0, at: next.ns) }
        if next.source == PUNKTFUNK_PSVR2_SOURCE_LIGHTS {
            onFed()
        } else if let status = core.handsStatus(at: next.ns), Int32(status.headset) == PUNKTFUNK_PSVR2_HEADSET_FOREIGN {
            fail("the headset is not the calibration file's")
        }
    }

    // MARK: The end

    /// Takes no report from here on. One the core is solving goes on.
    func stop() {
        waiting.withLock { ($0.live, $0.reports) = (false, []) }
    }

    /// Switches the cameras off if they may be on, then calls `then`. After `stop`.
    func off(then: @escaping @Sendable () -> Void) {
        modes.async { [self] in
            if asked {
                asked = false
                do { try setMode(.off) } catch { camerasLog.warning("vr cameras may still be on: \(error)") }
            }
            then()
        }
    }

    /// The numbers of one placing for the log. A light delay of -1 is not known.
    static func line(_ s: PunktfunkPsvr2Hands, dropped: Int) -> String {
        let headset = switch Int32(s.headset) {
        case PUNKTFUNK_PSVR2_HEADSET_SAME: "same"
        case PUNKTFUNK_PSVR2_HEADSET_FOREIGN: "foreign"
        default: "unknown"
        }
        let hand = { (name: String, h: PunktfunkPsvr2HandStatus) in
            "\(name)_seen=\(h.seen) \(name)_restarts=\(h.restarts) \(name)_light_delay_us=\(h.light_delay_us)"
        }
        return "vr hands solved=\(s.exposures) dropped=\(dropped) headset=\(headset) "
            + "\(hand("left", s.left)) \(hand("right", s.right))"
    }
}
#endif
