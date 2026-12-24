// The two PS VR2 Sense controllers of a VR stream: which HID device is which hand, its reports
// into the core's `punktfunk_psvr2_controllers_*`, and the core's output reports back out.
// `SenseHid.swift` is the devices themselves, behind the protocols of `SenseDevice.swift`;
// `SenseControllersTests` replaces them with fakes.

#if os(macOS)
import Foundation
import os
import PunktfunkCore

/// The controllers, as `VrStreamSession` uses them. No call waits for a controller: a read or a
/// write under way on one that just died has no time limit.
protocol VrControllersPort: AnyObject, Sendable {
    /// Has the headset's cameras place the hands from here to `close`, when the core has the hand
    /// library: by this Mac's hand calibration, and without one by what the core learns of the cameras
    /// during play. The headset then gives its light reports and camera calibration to the answer.
    /// Nil: the hands stay at their assumed place beside the head.
    /// `setCameras` sends the headset one camera mode request and may block. Call it before `open`.
    func startHands(setCameras: @escaping @Sendable (Psvr2CameraMode) throws -> Void) -> SenseCameras?
    /// Takes the controllers: those connected now, and each one that connects until `close`. A
    /// second open changes nothing. `onReport` runs at each report the core took, on the thread
    /// that read it: it must not wait.
    func open(onReport: @escaping @Sendable () -> Void)
    /// Stops their motors, frees their triggers and gives them back to macOS and to other apps,
    /// after any read or write under way. With `startHands` their lights go off before that, which
    /// takes about a second. `released` ends once they are back and the cameras are off too. Safe
    /// when not open.
    func close(in released: DispatchGroup)
    /// Adds both to `state` as they are at `ns` on `CLOCK_UPTIME_RAW`, with the poses of their
    /// hands. One that is off or silent is left out. `toHostNs` turns a time on that clock into
    /// host time.
    func add(to state: inout PunktfunkVrState, at ns: Int64, toHostNs: Int64)
    /// Plays what the host wants from now, also on a controller that connects later.
    func play(_ output: PunktfunkVrOutput)
}

private let senseLog = ClientLog(category: "vr")

/// The controllers of one VR stream. Which device holds each hand is `SenseHands`'s to say: the
/// first one, until it leaves or falls silent.
///
/// The state below belongs to `queue`, which never waits for a controller: each one in use has a
/// queue of its own for its reads, its writes and its close, since it takes one writer and each of
/// those waits for the radio. Input reports go straight into the core from yet another queue, so
/// no write makes one late. The cameras' reports have their own queue, in `SenseCameras`. The owner
/// calls `close` before it lets go.
final class SenseControllers: VrControllersPort, @unchecked Sendable {
    /// Calibration is read again after each of these waits: a controller that is waking refuses
    /// it, and another reader can take one of its two halves.
    static let calibrationWaitsS = [0.25, 0.5, 1, 2, 3]
    /// A refused output report goes again after each of these waits. The last one before a close
    /// has only the first three: the stream's end waits for it.
    static let resendWaitsS = [0.02, 0.05, 0.1, 0.5, 2]
    private static let calibrationReport: UInt8 = 0x05
    /// How long the lights' "off" may take: a controller takes one light command a second, and the
    /// rest is for the report on its way. After this the controllers go back all the same.
    static let handsEndS = 1.5
    /// How often the end asks whether every "off" went.
    private static let handsPollS = 0.02
    /// One headset's hand calibration, made outside the app. While it is there nothing is learned. The
    /// app's sandbox puts Application Support in its container.
    static let handsFile = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)
        .first?.appendingPathComponent("vr/hands-calibration.json")

    private final class Held {
        let device: SenseDevice
        let queue = DispatchQueue(label: "io.unom.punktfunk.vr-sense-out", qos: .userInteractive)
        /// Fires on `queue` when the next output report is due.
        let timer: DispatchSourceTimer
        /// Holding this lock keeps a report under way out of the next device's state.
        let reports = OSAllocatedUnfairLock(initialState: Reports())
        /// The same for the core calls of `queue`. A lock of its own: a calibration can wait for the
        /// core's solve of a light report, and no input report waits for that.
        let calls = OSAllocatedUnfairLock(initialState: Calls())
        /// The newest output report while macOS refuses it, the waits it has left and when it goes
        /// again. Touched on `queue` alone.
        var refused: (report: [UInt8], waits: ArraySlice<Double>, due: Int64)?

        init(_ device: SenseDevice) {
            self.device = device
            timer = DispatchSource.makeTimerSource(flags: .strict, queue: queue)
        }
    }

    private struct Reports {
        /// False once the device is released.
        var live = true
        let openedNs = SenseControllers.now()
        /// When the newest report came, or the device was opened.
        var heardNs = SenseControllers.now()
        /// Reports the core took, and those it refused.
        var taken = 0
        var refused = 0
        /// When the newest report the core took arrived, and the longest time between two of them.
        var takenNs: Int64?
        var longestGapNs: Int64 = 0
        /// The longest that a report lay with macOS before the app read it.
        var lateNs: Int64 = 0
    }

    private struct Calls {
        /// False once the device is released.
        var live = true
        /// `ask` queued a look at what is due, which has not run yet.
        var asked = false
    }

    /// The hands' placing by the cameras, from `startHands` until a close gives the controllers back.
    private struct Placing {
        let cameras: SenseCameras
        /// The core's numbers at the end of the placing.
        var status = PunktfunkPsvr2Hands()
        /// `dark` once every "off" went, or had its time.
        var ending = false, dark = false
        /// What waits for the dark.
        var then: [() -> Void] = []
    }

    private let core: SenseCore
    private let handsFile: URL?
    /// Where the core keeps what it learned, one file a headset. It makes the directory with the first.
    private var handsStore: URL? {
        handsFile?.deletingLastPathComponent().appendingPathComponent("hands", isDirectory: true)
    }
    private let makeBus: () -> SenseBus
    private let openWaitsS: [Double]
    private let silentS: Double
    private let queue = DispatchQueue(label: "io.unom.punktfunk.vr-sense", qos: .userInteractive)
    private var bus: SenseBus?
    private var hands: SenseHands?
    private var onReport: @Sendable () -> Void = {}
    private var held: [SenseHand: Held] = [:]
    private var placing: Placing?

    /// Nil when the core cannot make its side.
    convenience init?(tracker: Psvr2Tracker, openWaitsS: [Double] = SenseHands.openWaitsS,
                      silentS: Double = SenseHands.silentS, makeBus: @escaping () -> SenseBus = { SenseHidBus() }) {
        guard let core = SenseCore(tracker: tracker) else { return nil }
        self.init(core: core, openWaitsS: openWaitsS, silentS: silentS, makeBus: makeBus)
    }

    init(core: SenseCore, handsFile: URL? = SenseControllers.handsFile,
         openWaitsS: [Double] = SenseHands.openWaitsS, silentS: Double = SenseHands.silentS,
         makeBus: @escaping () -> SenseBus) {
        (self.core, self.handsFile) = (core, handsFile)
        (self.openWaitsS, self.silentS) = (openWaitsS, silentS)
        self.makeBus = makeBus
    }

    deinit { assert(bus == nil && placing == nil, "released while open") }

    func startHands(setCameras: @escaping @Sendable (Psvr2CameraMode) throws -> Void) -> SenseCameras? {
        guard core.hasHands else {
            senseLog.debug("vr hands stay beside the head: built without the hand library")
            return nil
        }
        let file = handsFile.flatMap { FileManager.default.fileExists(atPath: $0.path) ? $0 : nil }
        return queue.sync {
            let status = file.map { core.startHands($0.path) } ?? core.learnHands(handsStore?.path)
            guard status == PUNKTFUNK_STATUS_OK.rawValue else {
                // The name alone: the path to it can hold the player's.
                let start = file?.lastPathComponent ?? "a start without a calibration"
                senseLog.warning("vr hands stay beside the head: \(start) refused, status \(status)")
                return nil
            }
            if file == nil {
                // The name alone: the path to it can hold the player's.
                senseLog.info("vr hands start without a calibration, store=\(handsStore?.lastPathComponent ?? "-")")
            }
            let cameras = SenseCameras(
                core: core,
                foreign: file == nil
                    ? "the headset's camera calibration is no headset's" : "the headset is not the calibration file's",
                setMode: setCameras,
                onFed: { [weak self] in self?.queue.async { [weak self] in self?.askAll() } },
                onLost: { [weak self] why in self?.queue.async { [weak self] in self?.loseHands(why) } })
            placing = Placing(cameras: cameras)
            return cameras
        }
    }

    func open(onReport: @escaping @Sendable () -> Void) {
        queue.async { [self] in
            guard self.bus == nil else { return }
            self.onReport = onReport
            // The log names each controller found after this line.
            senseLog.info("sense controllers wanted")
            let bus = makeBus()
            let hands = SenseHands(
                queue: queue, openWaitsS: openWaitsS, silentS: silentS,
                take: { [weak self] in self?.take($0) ?? false },
                heardNs: { [weak self] in self?.held[$0]?.reports.withLock { $0.heardNs } ?? 0 },
                release: { [weak self] device in
                    guard let self, let old = held[device.hand], old.device === device else { return }
                    release(old, connected: false)
                },
                forget: { bus.forget($0) })
            (self.bus, self.hands) = (bus, hands)
            bus.start(on: queue, found: { hands.found($0) }, left: { hands.left($0) })
        }
    }

    func close(in released: DispatchGroup = DispatchGroup()) {
        released.enter()
        queue.async { [self] in
            // Also for a hand without a controller: an effect waits there for the next one.
            for hand in SenseHand.allCases { core.play(.silence(hand), at: Self.now()) }
            endHands { [self] in
                if let placing {
                    senseLog.info("\(SenseCameras.line(placing.status, dropped: placing.cameras.dropped))")
                }
                let cameras = placing?.cameras
                placing = nil
                hands?.clear()
                for held in Array(held.values) { release(held, connected: true, in: released) }
                bus?.stop()
                (bus, hands) = (nil, nil)
                // The controllers do not wait for the cameras, which a headset can hold up.
                if let cameras { cameras.off { released.leave() } } else { released.leave() }
            }
        }
    }

    func add(to state: inout PunktfunkVrState, at ns: Int64, toHostNs: Int64) {
        core.add(to: &state, at: ns, toHostNs: toHostNs)
    }

    func play(_ output: PunktfunkVrOutput) {
        let now = Self.now()
        queue.async { [weak self] in
            guard let self, bus != nil else { return }
            core.play(output, at: now)
            guard let hand = SenseHand(rawValue: output.hand), let held = held[hand] else { return }
            held.queue.async { [weak self] in self?.sendDue(held) }
        }
    }

    private static func now() -> Int64 { Int64(Psvr2Device.now()) }

    // MARK: The end of the cameras' placing, on `queue`

    /// The cameras place no hand any more. The stream goes on, and so do the controllers.
    private func loseHands(_ why: String) {
        guard let placing, !placing.ending else { return }
        senseLog.warning("vr hands go back beside the head: \(why)")
        endHands {}
    }

    /// Ends the placing if it runs, then calls `then`: once every controller had its lights' "off",
    /// or after `handsEndS`. At once when no placing runs, or its lights are off already.
    private func endHands(then: @escaping () -> Void) {
        guard let placing, !placing.dark else { return then() }
        self.placing?.then.append(then)
        guard !placing.ending else { return }
        self.placing?.ending = true
        placing.cameras.stop()
        if let status = core.handsStatus(at: Self.now()) { self.placing?.status = status }
        core.endHands()
        waitForDark(until: Self.now() + Int64(Self.handsEndS * 1e9))
    }

    /// Has each controller sent what is due, the motors' stop at once, until the core says that
    /// every "off" went.
    private func waitForDark(until end: Int64) {
        // The core looks at the end only when asked for a report.
        if held.isEmpty { _ = core.nextOutput(.left, at: Self.now()) } else { askAll() }
        let dark = core.handsStatus(at: Self.now()) == nil
        guard dark || Self.now() >= end else {
            queue.asyncAfter(deadline: .now() + Self.handsPollS) { [self] in waitForDark(until: end) }
            return
        }
        if !dark {
            senseLog.warning("a sense controller may still be lit: no lights-off in \(Self.handsEndS) s")
            core.isLate = true
        }
        let then = placing?.then ?? []
        placing?.then = []
        placing?.dark = true
        then.forEach { $0() }
        // A close among them took the placing, and switches the cameras off itself.
        placing?.cameras.off {}
    }

    /// Has each controller sent what is due, as after a light report.
    private func askAll() { held.values.forEach(ask) }

    /// At most one look waits behind a write that stalls.
    private func ask(_ held: Held) {
        guard held.calls.withLock({ c in defer { c.asked = true }; return !c.asked }) else { return }
        held.queue.async { [weak self] in
            held.calls.withLock { $0.asked = false }
            self?.sendDue(held)
        }
    }

    // MARK: The controller of each hand, on `queue`; `SenseHands` says which

    /// False when macOS refuses it. The log has each silence of `silentS` or more that ends while the
    /// device stays connected. Its `late_ms` tells why: about as long as the silence when the app was
    /// held up, near 0 when macOS had no report.
    private func take(_ device: SenseDevice) -> Bool {
        let source = Int32(device.hand.rawValue), onReport = onReport, silentNs = Int64(silentS * 1e9)
        let held = Held(device)
        held.timer.setEventHandler { [weak self, weak held] in
            if let held { self?.sendDue(held) }
        }
        held.timer.activate()
        let opened = device.open { [weak self, weak held] bytes, ns, lateNs in
            guard let self, let held else { return }
            let (took, first, gapNs) = held.reports.withLockUnchecked { r -> (Bool?, Bool, Int64) in
                guard r.live else { return (nil, false, 0) }
                r.heardNs = Self.now()
                r.lateNs = max(r.lateNs, lateNs)
                guard self.core.feed(source, bytes, at: ns) else {
                    r.refused += 1
                    return (false, false, 0)
                }
                r.taken += 1
                let gapNs = r.takenNs.map { ns - $0 } ?? 0
                r.takenNs = ns
                r.longestGapNs = max(r.longestGapNs, gapNs)
                return (true, r.taken == 1, gapNs)
            }
            if took == true { onReport() }
            if let took { self.core.recording?.input(held.device.hand, bytes, took: took, at: ns) }
            if gapNs >= silentNs {
                senseLog.info("""
                    sense controller reports again hand=\(held.device.hand) \
                    silent_ms=\(gapNs / 1_000_000) late_ms=\(lateNs / 1_000_000)
                    """)
            }
            // It says which form of report the controller takes, so what its hand plays goes out.
            if first { held.queue.async { [weak self] in self?.sendDue(held) } }
        }
        guard opened else { return false }
        self.held[device.hand] = held
        held.queue.async { [weak self] in self?.calibrate(held, waits: Self.calibrationWaitsS[...]) }
        return true
    }

    /// Takes a controller out of its hand, and gives it back to macOS once a read or write under
    /// way on it returns. One still connected gets a last report of what its hand plays, or the
    /// one it refused when that already says so.
    private func release(_ old: Held, connected: Bool, in released: DispatchGroup? = nil) {
        let device = old.device, hand = device.hand
        let counts = old.reports.withLock { r -> Reports in
            r.live = false
            return r
        }
        let now = Self.now()
        let livedS = Double(now - counts.openedNs) / 1e9
        let silentMs = max(0, now - (counts.takenNs ?? counts.openedNs)) / 1_000_000
        old.calls.withLock { $0.live = false }
        old.timer.cancel()
        held[hand] = nil
        // From here only this queue makes reports for the hand.
        let last = connected ? core.nextOutput(hand, at: Self.now()).report : nil
        core.detach(hand)
        // The block holds the recording and not the core: a write to a dead controller can wait forever.
        old.queue.async(group: released) { [recording = core.recording] in
            if connected, let last = last ?? old.refused?.report {
                var waits = Self.resendWaitsS.prefix(3)
                var sent = device.send(last)
                while !sent, let wait = waits.popFirst() {
                    Thread.sleep(forTimeInterval: wait)
                    sent = device.send(last)
                }
                if sent { recording?.sent(last, to: hand) }
            }
            device.close()
            senseLog.info("""
                sense controller released hand=\(hand) reports=\(counts.taken) refused=\(counts.refused) \
                lived_s=\(livedS, format: .fixed(precision: 1)) silent_ms=\(silentMs) \
                longest_gap_ms=\(counts.longestGapNs / 1_000_000) late_ms=\(counts.lateNs / 1_000_000)
                """)
        }
    }

    // MARK: One controller, on its own queue

    /// Reads the calibration's two halves, each read giving the other one, and tries again after
    /// `waits`. Until it is read the core uses an average one.
    private func calibrate(_ held: Held, waits: ArraySlice<Double>) {
        let hand = held.device.hand
        guard held.calls.withLock({ $0.live }) else { return }
        if let a = held.device.feature(Self.calibrationReport),
           let b = held.device.feature(Self.calibrationReport), a.count == b.count,
           held.calls.withLock({ $0.live && core.calibrate(hand, a, b) }) {
            senseLog.info("sense controller calibration read hand=\(hand)")
            return
        }
        guard let wait = waits.first else {
            senseLog.warning("sense controller calibration not read hand=\(hand)")
            return
        }
        held.queue.asyncAfter(deadline: .now() + wait) { [weak self] in
            self?.calibrate(held, waits: waits.dropFirst())
        }
    }

    /// Sends every output report that is due, and sets the timer for the next one. A report is
    /// made right before it is sent, so none waits behind a stalled write and plays late. Each
    /// says everything its hand plays, so a refused one goes again unless a newer one is due.
    private func sendDue(_ held: Held) {
        while let next = held.calls.withLock({
            $0.live ? core.nextOutput(held.device.hand, at: Self.now()) : nil
        }) {
            if let report = next.report {
                send(report, to: held, waits: Self.resendWaitsS[...])
                continue
            }
            if let refused = held.refused, refused.due <= Self.now() {
                send(refused.report, to: held, waits: refused.waits)
                continue
            }
            let due = min(next.due, held.refused?.due ?? .max)
            // `DispatchTime` counts `CLOCK_UPTIME_RAW` too.
            held.timer.schedule(
                deadline: due == .max ? .distantFuture : DispatchTime(uptimeNanoseconds: UInt64(due)))
            return
        }
    }

    private func send(_ report: [UInt8], to held: Held, waits: ArraySlice<Double>) {
        if held.device.send(report) {
            held.refused = nil
            core.recording?.sent(report, to: held.device.hand)
        } else {
            held.refused = (report, waits.dropFirst(), waits.first.map { Self.now() + Int64($0 * 1e9) } ?? .max)
        }
    }
}
#endif
