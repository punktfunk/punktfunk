// The two PS VR2 Sense controllers of a VR stream: which HID device is which hand, its reports
// into the core's `punktfunk_psvr2_controllers_*`, and the core's output reports back out.
// `SenseHid.swift` is the devices themselves; `SenseControllersTests` replaces them with fakes.

#if os(macOS)
import Foundation
import os
import PunktfunkCore

/// The controllers, as `VrStreamSession` uses them. No call waits for a controller: a read or a
/// write under way on one that just died has no time limit.
protocol VrControllersPort: AnyObject, Sendable {
    /// Takes the controllers: those connected now, and each one that connects until `close`. A
    /// second open changes nothing. `onPress` runs at each report that changes a button or a
    /// touch, on the thread that read it: it must not wait.
    func open(onPress: @escaping @Sendable () -> Void)
    /// Stops their motors, frees their triggers and gives them back to macOS and to other apps,
    /// after any read or write under way. `released` ends when that is done. Safe when not open.
    func close(in released: DispatchGroup)
    /// Adds both to `state` as they are at `ns` on `CLOCK_UPTIME_RAW`, with the poses of their
    /// hands. One that is off or silent is left out. `toHostNs` turns a time on that clock into
    /// host time.
    func add(to state: inout PunktfunkVrState, at ns: Int64, toHostNs: Int64)
    /// Plays what the host wants from now, also on a controller that connects later.
    func play(_ output: PunktfunkVrOutput)
}

/// One Sense controller on this Mac's HID system. `open` comes from the bus's queue, every later
/// call from a queue this device has to itself.
protocol SenseDevice: AnyObject {
    var hand: SenseHand { get }
    /// Opens it, from other apps too when macOS allows, and hands on each input report, report id
    /// first, with its arrival on `CLOCK_UPTIME_RAW`. False when macOS refuses; ask again later.
    /// `onReport` runs on another queue, and for one report under way even after `close`.
    func open(onReport: @escaping (UnsafeRawBufferPointer, Int64) -> Void) -> Bool
    /// False when macOS did not take it.
    func send(_ report: [UInt8]) -> Bool
    /// Reads one feature report, report id first. Blocks for the radio.
    func feature(_ id: UInt8) -> [UInt8]?
    func close()
}

/// Watches for Sense controllers, those already connected first.
protocol SenseBus: AnyObject {
    /// Both callbacks run on `queue`, which also makes every other call.
    func start(on queue: DispatchQueue, found: @escaping (SenseDevice) -> Void,
               left: @escaping (SenseDevice) -> Void)
    func stop()
}

private let senseLog = ClientLog(category: "vr")

/// The controllers of one VR stream. The first device of a hand keeps that hand; another one of
/// the same hand stays untouched until the first leaves. A device that comes back is a new one.
///
/// The state below belongs to `queue`, which never waits for a controller: each one in use has a
/// queue of its own for its reads, its writes and its close, since it takes one writer and each of
/// those waits for the radio. Input reports go straight into the core from yet another queue, so
/// no write makes one late. The owner calls `close` before it lets go.
final class SenseControllers: VrControllersPort, @unchecked Sendable {
    /// Calibration is read again after each of these waits: a controller that is waking refuses
    /// it, and another reader can take one of its two halves.
    static let calibrationWaitsS = [0.25, 0.5, 1, 2, 3]
    /// A refused open is tried again after each of these waits, since the app that has the
    /// controller may quit. After the last one it is tried whenever a controller comes or goes.
    static let openWaitsS = [0.5, 2, 5, 15, 30]
    /// A refused output report goes again after each of these waits. The last one before a close
    /// has only the first three: the stream's end waits for it.
    static let resendWaitsS = [0.02, 0.05, 0.1, 0.5, 2]
    private static let calibrationReport: UInt8 = 0x05

    private final class Held {
        let device: SenseDevice
        let queue = DispatchQueue(label: "io.unom.punktfunk.vr-sense-out", qos: .userInteractive)
        /// Fires on `queue` when the next output report is due.
        let timer: DispatchSourceTimer
        /// Holding this lock keeps a report under way out of the next device's state.
        let reports = OSAllocatedUnfairLock(initialState: Reports())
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
        /// Reports the core took, and those it refused.
        var taken = 0
        var refused = 0
    }

    private let core: OpaquePointer
    private let makeBus: () -> SenseBus
    private let openWaitsS: [Double]
    private let queue = DispatchQueue(label: "io.unom.punktfunk.vr-sense", qos: .userInteractive)
    private var bus: SenseBus?
    private var onPress: @Sendable () -> Void = {}
    private var held: [SenseHand: Held] = [:]
    /// Connected and not open: the hand has another one, or macOS refused.
    private var spare: [SenseDevice] = []
    /// Counts the calls of `openSpares`; only the newest one's wait goes on.
    private var attempt = 0

    /// Nil when the core cannot make its side.
    init?(tracker: Psvr2Tracker, openWaitsS: [Double] = SenseControllers.openWaitsS,
          makeBus: @escaping () -> SenseBus = { SenseHidBus() }) {
        guard let core = punktfunk_psvr2_controllers_new(tracker.handle) else { return nil }
        self.core = core
        self.openWaitsS = openWaitsS
        self.makeBus = makeBus
    }

    deinit {
        assert(bus == nil, "released while open")
        punktfunk_psvr2_controllers_free(core)
    }

    func open(onPress: @escaping @Sendable () -> Void) {
        queue.async { [self] in
            guard self.bus == nil else { return }
            self.onPress = onPress
            // The log names each controller found after this line.
            senseLog.info("sense controllers wanted")
            let bus = makeBus()
            self.bus = bus
            bus.start(
                on: queue, found: { [weak self] in self?.found($0) },
                left: { [weak self] in self?.left($0) })
        }
    }

    func close(in released: DispatchGroup = DispatchGroup()) {
        queue.async(group: released) { [self] in
            // Also for a hand without a controller: an effect waits there for the next one.
            for hand in SenseHand.allCases { tell(.silence(hand), at: Self.now()) }
            for held in Array(held.values) { release(held, connected: true, in: released) }
            spare = []
            bus?.stop()
            bus = nil
        }
    }

    func add(to state: inout PunktfunkVrState, at ns: Int64, toHostNs: Int64) {
        _ = punktfunk_psvr2_controllers_at(core, ns, toHostNs, &state)
    }

    func play(_ output: PunktfunkVrOutput) {
        let now = Self.now()
        queue.async { [weak self] in
            guard let self, bus != nil else { return }
            tell(output, at: now)
            guard let hand = SenseHand(rawValue: output.hand), let held = held[hand] else { return }
            held.queue.async { [weak self] in self?.sendDue(held) }
        }
    }

    /// Tells the core what a hand plays from `ns` on. The next report to its controller says so.
    private func tell(_ output: PunktfunkVrOutput, at ns: Int64) {
        var output = output
        _ = punktfunk_psvr2_controllers_output(core, &output, ns)
    }

    private static func now() -> Int64 { Int64(Psvr2Device.now()) }

    // MARK: Which controller is in which hand, on `queue`

    private func found(_ device: SenseDevice) {
        if held[device.hand] != nil {
            senseLog.info("sense controller waits hand=\(device.hand): another one is in use")
        }
        spare.append(device)
        openSpares(waits: openWaitsS[...])
    }

    private func left(_ device: SenseDevice) {
        spare.removeAll { $0 === device }
        if let held = held[device.hand], held.device === device {
            senseLog.info("sense controller disconnected hand=\(device.hand)")
            release(held, connected: false)
        }
        openSpares(waits: openWaitsS[...])
    }

    /// Opens a spare controller for each hand that has none. While macOS refuses one, it tries
    /// again after each of `waits`.
    private func openSpares(waits: ArraySlice<Double>) {
        attempt += 1
        for device in spare where held[device.hand] == nil {
            if take(device) { spare.removeAll { $0 === device } }
        }
        guard let wait = waits.first, spare.contains(where: { held[$0.hand] == nil }) else { return }
        let attempt = attempt
        queue.asyncAfter(deadline: .now() + wait) { [weak self] in
            guard let self, self.attempt == attempt else { return }
            openSpares(waits: waits.dropFirst())
        }
    }

    /// False when macOS refuses it.
    private func take(_ device: SenseDevice) -> Bool {
        let core = core, hand = device.hand.rawValue, onPress = onPress
        let held = Held(device)
        held.timer.setEventHandler { [weak self, weak held] in
            if let held { self?.sendDue(held) }
        }
        held.timer.activate()
        let opened = device.open { [weak self, weak held] bytes, ns in
            guard let held else { return }
            var changed: UInt8 = 0
            let first = held.reports.withLockUnchecked { r -> Bool in
                guard r.live else { return false }
                let rc = punktfunk_psvr2_controllers_feed(
                    core, hand, bytes.bindMemory(to: UInt8.self).baseAddress, UInt(bytes.count), ns,
                    &changed)
                let took = rc == PUNKTFUNK_STATUS_OK.rawValue
                if took { r.taken += 1 } else { r.refused += 1 }
                return took && r.taken == 1
            }
            if changed != 0 { onPress() }
            // It says which form of report the controller takes, so what its hand plays goes out.
            if first { held.queue.async { self?.sendDue(held) } }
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
        old.timer.cancel()
        held[hand] = nil
        // From here only this queue makes reports for the hand.
        let last = connected ? nextOutput(hand).report : nil
        _ = punktfunk_psvr2_controllers_detach(core, hand.rawValue)
        old.queue.async(group: released) {
            if connected, let last = last ?? old.refused?.report {
                var waits = Self.resendWaitsS.prefix(3)
                while !device.send(last), let wait = waits.popFirst() { Thread.sleep(forTimeInterval: wait) }
            }
            device.close()
            senseLog.info(
                "sense controller released hand=\(hand) reports=\(counts.taken) refused=\(counts.refused)")
        }
    }

    // MARK: One controller, on its own queue

    /// Reads the calibration's two halves, each read giving the other one, and tries again after
    /// `waits`. Until it is read the core uses an average one.
    private func calibrate(_ held: Held, waits: ArraySlice<Double>) {
        let hand = held.device.hand
        guard held.reports.withLock({ $0.live }) else { return }
        if let a = held.device.feature(Self.calibrationReport),
           let b = held.device.feature(Self.calibrationReport), a.count == b.count,
           held.reports.withLockUnchecked({
               $0.live && punktfunk_psvr2_controllers_calibrate(core, hand.rawValue, a, b, UInt(a.count))
                   == PUNKTFUNK_STATUS_OK.rawValue
           }) {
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
        while let next = held.reports.withLockUnchecked({ $0.live ? nextOutput(held.device.hand) : nil }) {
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
        } else {
            held.refused = (report, waits.dropFirst(), waits.first.map { Self.now() + Int64($0 * 1e9) } ?? .max)
        }
    }

    private func nextOutput(_ hand: SenseHand) -> (report: [UInt8]?, due: Int64) {
        var out = PunktfunkPsvr2Report()
        out.due_ns = .max
        guard punktfunk_psvr2_controllers_next_output(core, hand.rawValue, Self.now(), &out)
            == PUNKTFUNK_STATUS_OK.rawValue
        else { return (nil, out.due_ns) }
        return (withUnsafeBytes(of: out.bytes) { [UInt8]($0.prefix(Int(out.length))) }, out.due_ns)
    }
}
#endif
