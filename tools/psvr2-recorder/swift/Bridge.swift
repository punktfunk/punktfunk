// The app's own `Psvr2Device` and `SenseHidBus` as C calls for `src/rig.rs`. One recorder a process:
// `psvr2_start` once, `psvr2_stop` once after it. Every packet goes to one C function, on the thread
// that read it, with a number that says what it is: a stream of `pf_psvr2::recording::Stream`, or
// one of `Told`.

import Foundation
import IOKit
import IOKit.hid
import IOUSBHost
import os

typealias Sink = @convention(c) (UInt8, UnsafePointer<UInt8>?, Int, UInt64) -> Void

/// What the recorder hears beside packets. The first two and the last carry text.
private enum Told: UInt8 {
    case log = 200, ended, leftGone, rightGone
}

private extension Psvr2Device.Stream {
    var number: UInt8 {
        switch self {
        case .motion: 1
        case .pose: 2
        case .gaze: 5
        case .pictures: 8
        case .lights: 6
        case .calibration: 7
        }
    }
}

/// Stands in for the app's log: its lines go to the recorder.
struct ClientLog {
    init(category: String) {}
    func info(_ line: String) { recorder?.tell(.log, line) }
    func warning(_ line: String) { recorder?.tell(.log, line) }
    func error(_ line: String) { recorder?.tell(.log, line) }
}

private var recorder: Recorder?

private final class Recorder {
    private final class Held {
        let device: SenseDevice
        /// A controller takes one writer, and each write waits for the radio.
        let queue = DispatchQueue(label: "io.unom.punktfunk.psvr2-recorder.out", qos: .userInteractive)
        /// When the newest report came, or the device was opened.
        let heardNs = OSAllocatedUnfairLock(initialState: Int64(Psvr2Device.now()))
        init(_ device: SenseDevice) { self.device = device }
    }

    /// A refused open is tried again once a second, for an hour: no sitting is longer.
    private static let openWaitsS = Array(repeating: 1.0, count: 3_600)
    private static let reopenS = 3.0
    private static let calibrationWaitsS = [0.25, 0.5, 1, 2, 3]

    private let sink: Sink
    private let headset = Psvr2Device { _ in }
    private let bus = SenseHidBus()
    private let queue = DispatchQueue(label: "io.unom.punktfunk.psvr2-recorder", qos: .userInteractive)
    private var held: [SenseHand: Held] = [:] // `queue`
    private var hands: SenseHands? // `queue`

    init(_ sink: @escaping Sink) { self.sink = sink }

    func tell(_ told: Told, _ text: String = "") {
        Array(text.utf8).withUnsafeBufferPointer { sink(told.rawValue, $0.baseAddress, $0.count, Psvr2Device.now()) }
    }

    private func pass(_ number: UInt8, _ bytes: UnsafeRawBufferPointer, _ ns: UInt64) {
        sink(number, bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, ns)
    }

    func openHeadset() throws {
        try headset.open(
            [.motion, .pose, .lights, .calibration, .pictures],
            onReport: { [unowned self] stream, bytes, ns in pass(stream.number, bytes, ns) },
            onLost: { [unowned self] stream, error in
                // Only the pictures can miss from a recording. The close lets `reopen` open again.
                guard stream != .pictures else { return tell(.log, "\(error)") }
                headset.close()
                tell(.ended, "\(error)")
            },
            onEnd: { [unowned self] in tell(.ended, "\($0)") })
    }

    func cameraMode(_ packet: [UInt8]) throws { try headset.send(.cameraMode(packet: packet)) }

    /// Opens the motion interface alone after the session ended, so that `cameraMode` reaches the
    /// headset again. A headset that does not answer may hold the open, so the wait has an end.
    func reopen() throws {
        final class Outcome { var error: Error? }
        let outcome = Outcome()
        let done = DispatchSemaphore(value: 0)
        DispatchQueue.global(qos: .userInitiated).async { [headset] in
            do { try headset.open([.motion], onReport: { _, _, _ in }, onEnd: { _ in }) } catch {
                outcome.error = error
            }
            done.signal()
        }
        guard done.wait(timeout: .now() + Self.reopenS) == .success else {
            throw Psvr2Error.io("open psvr2 motion interface again: no answer in \(Self.reopenS) s")
        }
        if let error = outcome.error { throw error }
    }

    // MARK: The controllers

    /// `SenseHands` says which controller holds each hand. The recorder hears once of each one
    /// that leaves the hand, whether it left or fell silent.
    func startControllers() {
        queue.async { [self] in
            let hands = SenseHands(
                queue: queue, openWaitsS: Self.openWaitsS, take: { [unowned self] in take($0) },
                heardNs: { [unowned self] in held[$0]?.heardNs.withLock { $0 } ?? 0 },
                release: { [unowned self] device in
                    guard let old = held[device.hand], old.device === device else { return }
                    held[device.hand] = nil
                    old.queue.async { device.close() }
                    tell(device.hand == .left ? .leftGone : .rightGone)
                },
                forget: { [unowned self] in bus.forget($0) })
            self.hands = hands
            bus.start(on: queue, found: { hands.found($0) }, left: { hands.left($0) })
        }
    }

    /// False when macOS refuses it.
    private func take(_ device: SenseDevice) -> Bool {
        let number: UInt8 = device.hand == .left ? 9 : 10
        let held = Held(device)
        let opened = device.open { [unowned self, weak held] bytes, ns, _ in
            held?.heardNs.withLock { $0 = Int64(Psvr2Device.now()) }
            pass(number, bytes, UInt64(ns))
        }
        guard opened else { return false }
        self.held[device.hand] = held
        held.queue.async { [self] in readCalibration(held, number, waits: Self.calibrationWaitsS[...]) }
        return true
    }

    /// Feature report `0x05` holds half of the motion sensor's calibration, and each read gives
    /// the other half. A controller that is waking refuses it.
    private func readCalibration(_ held: Held, _ number: UInt8, waits: ArraySlice<Double>) {
        let halves = [held.device.feature(0x05), held.device.feature(0x05)].compactMap { $0 }
        for half in halves { half.withUnsafeBytes { pass(number, $0, Psvr2Device.now()) } }
        guard halves.count < 2 || halves[0][1] == halves[1][1], let wait = waits.first else { return }
        held.queue.asyncAfter(deadline: .now() + wait) { [weak self, weak held] in
            if let held { self?.readCalibration(held, number, waits: waits.dropFirst()) }
        }
    }

    /// Returns at once. The report comes back through the sink once the controller took it.
    func send(_ hand: SenseHand, _ report: [UInt8]) {
        queue.async { [self] in
            guard let held = held[hand] else { return }
            held.queue.async { [self] in
                guard held.device.send(report) else { return }
                report.withUnsafeBytes { pass(hand == .left ? 11 : 12, $0, Psvr2Device.now()) }
            }
        }
    }

    /// Gives everything back. A write to a controller that died has no end, so the wait has one.
    func stop() {
        headset.close()
        let released = DispatchGroup()
        queue.sync {
            hands?.clear()
            hands = nil
            bus.stop()
            for old in held.values { old.queue.async(group: released) { old.device.close() } }
            held = [:]
        }
        if released.wait(timeout: .now() + 3) == .timedOut { tell(.log, "a controller did not answer at the end") }
    }
}

/// Writes `text` as UTF-8 and returns its length, cut to what fits.
private func write(_ text: String, _ out: UnsafeMutablePointer<UInt8>, _ room: Int) -> Int {
    let bytes = text.utf8.prefix(room)
    for (i, byte) in bytes.enumerated() { out[i] = byte }
    return bytes.count
}

/// 0 when `body` worked, else the length of the reason in `out`.
private func reason(_ out: UnsafeMutablePointer<UInt8>, _ room: Int, _ body: () throws -> Void) -> Int {
    do { try body() } catch { return write("\(error)", out, room) }
    return 0
}

/// Who holds one of the headset's interfaces, from macOS's own registry: nothing is sent to the
/// headset. Interfaces 0 to 2 are its buttons and its sound, which macOS keeps. 0 when nobody does.
@_cdecl("psvr2_holder")
public func psvr2Holder(_ out: UnsafeMutablePointer<UInt8>, _ room: Int) -> Int {
    var iterator: io_iterator_t = 0
    let match = IOServiceMatching("IOUSBHostInterface") as NSMutableDictionary
    match[kIOPropertyMatchKey] = ["idVendor": Psvr2Device.vendorID, "idProduct": Psvr2Device.productID]
    guard IOServiceGetMatchingServices(kIOMainPortDefault, match, &iterator) == KERN_SUCCESS else { return 0 }
    defer { IOObjectRelease(iterator) }
    var holder = ""
    while case let service = IOIteratorNext(iterator), service != 0 {
        defer { IOObjectRelease(service) }
        func property(_ key: String) -> Any? {
            IORegistryEntryCreateCFProperty(service, key as CFString, nil, 0)?.takeRetainedValue()
        }
        guard let number = property("bInterfaceNumber") as? Int, number >= 3,
              let owner = property("UsbExclusiveOwner") as? String else { continue }
        holder = owner
    }
    return write(holder, out, room)
}

@_cdecl("psvr2_now")
public func psvr2Now() -> UInt64 { Psvr2Device.now() }

@_cdecl("psvr2_start")
public func psvr2Start(
    _ sink: @escaping @convention(c) (UInt8, UnsafePointer<UInt8>?, Int, UInt64) -> Void,
    _ out: UnsafeMutablePointer<UInt8>, _ room: Int
) -> Int {
    let started = Recorder(sink)
    recorder = started
    return reason(out, room) {
        try started.openHeadset()
        started.startControllers()
    }
}

@_cdecl("psvr2_camera_mode")
public func psvr2CameraMode(
    _ packet: UnsafePointer<UInt8>, _ length: Int, _ out: UnsafeMutablePointer<UInt8>, _ room: Int
) -> Int {
    reason(out, room) { try recorder?.cameraMode(Array(UnsafeBufferPointer(start: packet, count: length))) }
}

/// Whether the headset's motion interface is on USB, from macOS's registry.
@_cdecl("psvr2_present")
public func psvr2Present() -> Bool {
    let match = Psvr2Device.matching(interface: Psvr2Device.Stream.motion.interface)
    let service = IOServiceGetMatchingService(kIOMainPortDefault, match)
    defer { if service != 0 { IOObjectRelease(service) } }
    return service != 0
}

@_cdecl("psvr2_reopen")
public func psvr2Reopen(_ out: UnsafeMutablePointer<UInt8>, _ room: Int) -> Int {
    reason(out, room) { try recorder?.reopen() }
}

@_cdecl("psvr2_send")
public func psvr2Send(_ hand: UInt8, _ report: UnsafePointer<UInt8>, _ length: Int) {
    guard let hand = SenseHand(rawValue: hand) else { return }
    recorder?.send(hand, Array(UnsafeBufferPointer(start: report, count: length)))
}

@_cdecl("psvr2_stop")
public func psvr2Stop() { recorder?.stop() }
