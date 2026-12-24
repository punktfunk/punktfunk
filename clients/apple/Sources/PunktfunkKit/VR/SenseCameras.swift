// The headset's cameras while they place the hands. The headset finds the controllers' lights in
// its cameras' pictures and sends them 60 times a second, with its camera calibration as they
// start. `SenseCameras` takes both from the USB queue to the core on a queue of its own, and
// switches the cameras on and off. The pictures themselves are read from USB and dropped there.
// `SenseControllers` makes it when the core starts placing the hands, and ends it. `VrHandsTests`
// drives it with fakes.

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
    /// Calibration transfers that may wait; past it the newest goes. The first two hold what the
    /// core reads. The headset sends other maps after them, about 1.5 times a second.
    static let mostCalibrations = 4
    /// Calibration transfers a recording gets, for the same reason.
    private static let recordedCalibrations = 4
    /// How long switching the cameras off may take in all: an end waits for it.
    static let offS = Psvr2Device.sendS
    private static let offTries = 3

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
    private let foreign: String
    private let setMode: @Sendable (Psvr2CameraMode) throws -> Void
    private let onFed: @Sendable () -> Void
    private let onLost: @Sendable (String) -> Void
    /// The reports go into the core here: a light report can take 14 ms there.
    private let queue = DispatchQueue(label: "io.unom.punktfunk.vr-lights", qos: .userInteractive)
    private let waiting = OSAllocatedUnfairLock(initialState: Waiting())
    /// Calibration transfers that came. Touched on the USB queue.
    private var calibrations = 0
    /// The cameras' mode requests, one at a time: each blocks for the headset.
    private let modes = DispatchQueue(label: "io.unom.punktfunk.vr-cameras", qos: .userInitiated)
    /// A request to switch them on went out, also one that failed, and none to switch them off was
    /// taken since. Touched on `modes`.
    private var asked = false

    /// `setMode` sends the headset one request and may block. `onFed` runs after each light report
    /// the core was given, `onLost` with the reason when the cameras can place no hand any more:
    /// `foreign` when the core cannot use the headset's camera calibration.
    init(core: SenseCore, foreign: String,
         setMode: @escaping @Sendable (Psvr2CameraMode) throws -> Void,
         onFed: @escaping @Sendable () -> Void, onLost: @escaping @Sendable (String) -> Void) {
        (self.core, self.foreign, self.setMode) = (core, foreign, setMode)
        (self.onFed, self.onLost) = (onFed, onLost)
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
        core.recording?.write(.lights, bytes, at: ns)
    }

    /// One transfer of the camera calibration, without which no hand is placed.
    func calibration(_ bytes: UnsafeRawBufferPointer, at ns: Int64) {
        take(Report(source: PUNKTFUNK_PSVR2_SOURCE_CAMERA_CALIBRATION, bytes: [UInt8](bytes), ns: ns))
        calibrations += 1
        if calibrations <= Self.recordedCalibrations {
            core.recording?.write(.cameraCalibration, bytes, at: ns)
        }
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
            let alike = w.reports.filter { $0.source == report.source }.count
            if report.source != PUNKTFUNK_PSVR2_SOURCE_LIGHTS {
                guard alike < Self.mostCalibrations else { return false }
            } else if alike >= Self.mostLights,
                      let oldest = w.reports.firstIndex(where: { $0.source == report.source }) {
                w.reports.remove(at: oldest)
                w.dropped += 1
            }
            w.reports.append(report)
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
            fail(foreign)
        }
    }

    // MARK: The end

    /// Takes no report from here on. One the core is solving goes on.
    func stop() {
        waiting.withLock { ($0.live, $0.reports) = (false, []) }
    }

    /// Switches the cameras off if they may be on, then calls `then`, after `offS` at the latest.
    /// After `stop`. When the headset did not take it, the next call asks again.
    func off(then: @escaping @Sendable () -> Void) {
        modes.async { [self] in
            if asked {
                let refusal = tryOff()
                asked = refusal != nil
                if let refusal { camerasLog.warning("vr cameras may still be on: \(refusal)") }
            }
            then()
        }
    }

    /// Nil once the headset took it, else why not. A try that fails at once goes again: the end of
    /// the USB session cuts a request off, and the next one finds another way. The tries run beside
    /// `modes`, because opening a headset that does not answer has no time limit.
    private func tryOff() -> String? {
        let end = DispatchTime.now() + Self.offS, done = DispatchSemaphore(value: 0)
        let refusal = OSAllocatedUnfairLock<String?>(initialState: "no answer in \(Self.offS) s")
        DispatchQueue.global(qos: .userInitiated).async { [setMode] in
            for _ in 0..<Self.offTries where DispatchTime.now() < end {
                do {
                    try setMode(.off)
                    refusal.withLock { $0 = nil }
                    break
                } catch {
                    refusal.withLock { $0 = "\(error)" }
                    Thread.sleep(forTimeInterval: 0.05)
                }
            }
            done.signal()
        }
        _ = done.wait(timeout: end)
        return refusal.withLock { $0 }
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
