// The core's calls for the two Sense controllers of a headset, `punktfunk_psvr2_controllers_*`, over
// one handle. The order of the calls and what they mean are in `include/punktfunk_core.h`.

#if os(macOS)
import Foundation
import PunktfunkCore

/// Freed with its last reference, so a call under way on any queue keeps the handle. Any thread but
/// a real-time one may call. `calibrate`, `handsStatus` and a transfer of the camera calibration
/// wait for another call's solve: at most 15 ms of work, longer when the thread waits for a core
/// (134 ms measured on a loaded Mac).
/// Not final: a test answers in place of the hand library, which the Mac's framework is built with.
class SenseCore: @unchecked Sendable {
    private let handle: OpaquePointer
    private let free: @Sendable (OpaquePointer) -> Void
    /// The tracker's, which ends it.
    let recording: VrRecording?
    /// A placing did not end in time, so freeing the handle may wait for the learner's thread. Set
    /// on one queue, and read once nobody holds the core.
    var isLate = false

    /// Nil when the core cannot make its side.
    init?(tracker: Psvr2Tracker,
          free: @escaping @Sendable (OpaquePointer) -> Void = { punktfunk_psvr2_controllers_free($0) }) {
        guard let handle = punktfunk_psvr2_controllers_new(tracker.handle) else { return nil }
        (self.handle, self.free, recording) = (handle, free, tracker.recording)
    }

    /// The last reference often goes on the main thread, with the session, which must not wait.
    deinit {
        guard isLate else { return free(handle) }
        nonisolated(unsafe) let handle = handle
        DispatchQueue.global(qos: .utility).async { [free] in free(handle) }
    }

    /// One report of `source`, a `PUNKTFUNK_PSVR2_SOURCE_*`. False when the core refuses it.
    func feed(_ source: Int32, _ bytes: UnsafeRawBufferPointer, at ns: Int64) -> Bool {
        let took = punktfunk_psvr2_controllers_feed(
            handle, UInt8(source), bytes.bindMemory(to: UInt8.self).baseAddress, UInt(bytes.count), ns, nil)
            == PUNKTFUNK_STATUS_OK.rawValue
        // The cameras' reports are recorded by `SenseCameras`, which drops some of them.
        if let recording, let hand = SenseHand(rawValue: UInt8(source)) {
            recording.input(hand, bytes, took: took, at: ns)
        }
        return took
    }

    /// The motion sensor's calibration in two halves of one length. False when they are not that.
    func calibrate(_ hand: SenseHand, _ a: [UInt8], _ b: [UInt8]) -> Bool {
        let took = punktfunk_psvr2_controllers_calibrate(handle, hand.rawValue, a, b, UInt(a.count))
            == PUNKTFUNK_STATUS_OK.rawValue
        if took { recording?.calibration(hand, [a, b]) }
        return took
    }

    func detach(_ hand: SenseHand) { _ = punktfunk_psvr2_controllers_detach(handle, hand.rawValue) }

    /// What a hand plays from `ns` on. The next report to its controller says so.
    func play(_ output: PunktfunkVrOutput, at ns: Int64) {
        var output = output
        _ = punktfunk_psvr2_controllers_output(handle, &output, ns)
    }

    /// The output report to send now, if one is due, and when to ask again.
    func nextOutput(_ hand: SenseHand, at ns: Int64) -> (report: [UInt8]?, due: Int64) {
        var out = PunktfunkPsvr2Report()
        out.due_ns = .max
        guard punktfunk_psvr2_controllers_next_output(handle, hand.rawValue, ns, &out)
            == PUNKTFUNK_STATUS_OK.rawValue
        else { return (nil, out.due_ns) }
        return (withUnsafeBytes(of: out.bytes) { [UInt8]($0.prefix(Int(out.length))) }, out.due_ns)
    }

    func add(to state: inout PunktfunkVrState, at ns: Int64, toHostNs: Int64) {
        _ = punktfunk_psvr2_controllers_at(handle, ns, toHostNs, &state)
        recording?.shown(state, for: ns)
    }

    // MARK: The hands, placed by the headset's cameras

    /// Whether the framework was built with the hand library (`pf-psvr2`'s `hands` feature).
    var hasHands: Bool {
        var out = PunktfunkPsvr2Hands()
        return punktfunk_psvr2_controllers_hands_status(handle, 0, &out) != PUNKTFUNK_STATUS_UNSUPPORTED.rawValue
    }

    /// Places the hands with the calibration file at `path`. The `PunktfunkStatus`.
    func startHands(_ path: String) -> Int32 { punktfunk_psvr2_controllers_hands(handle, path) }

    /// Places the hands without a calibration file: the core learns what it needs of the headset's
    /// cameras during play, and keeps it in the directory `store` for the next start. The
    /// `PunktfunkStatus`.
    func learnHands(_ store: String?) -> Int32 { punktfunk_psvr2_controllers_learn_hands(handle, store) }

    /// From here the output reports turn the controllers' lights off. `handsStatus` is nil once they did.
    func endHands() { _ = punktfunk_psvr2_controllers_hands(handle, nil) }

    /// Nil while the cameras place no hand.
    func handsStatus(at ns: Int64) -> PunktfunkPsvr2Hands? {
        var out = PunktfunkPsvr2Hands()
        return punktfunk_psvr2_controllers_hands_status(handle, ns, &out) == PUNKTFUNK_STATUS_OK.rawValue ? out : nil
    }
}
#endif
