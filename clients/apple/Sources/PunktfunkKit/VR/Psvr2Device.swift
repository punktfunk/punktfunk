// The PS VR2 headset over USB, read with IOUSBHost. Interface, endpoint and control-request
// numbers are Halliday's (MIT, github.com/ThiagoTelho/halliday at 328ce69):
// `core/halliday-core/src/psvr2/protocol.rs` and `usb.rs`. No code is copied from it.

#if os(macOS)

import Foundation
import IOKit
import IOUSBHost

/// The PS VR2 headset on USB: notices it come and go, opens its three report streams with
/// IOUSBHost and hands each report to one callback, unparsed. `pf-psvr2` parses the reports.
///
/// Watching costs one IOKit match notification; nothing is open until `open`. A session claims
/// interfaces 7, 3 and 5, and the headset's HID, audio and display interfaces stay with macOS.
/// The motion stream is read first, and the pose and gaze streams start at its first report: a
/// pose that an earlier reader left in the endpoint then arrives after a motion sample, and the
/// tracker refuses it as stale.
///
/// `onPresence`, `onReport` and `onEnd` run on one private serial queue, one call at a time.
/// `onReport` must not block: each stream has four reads queued, 8 ms of motion reports. Its
/// bytes are valid only during the call. Its time is `CLOCK_UPTIME_RAW` in nanoseconds, taken
/// first thing in the read's completion.
///
/// A read error or an unplug ends the session: every stream stops, `onEnd` fires once, and
/// `open` works again. `close` ends the session without `onEnd`; once it returns, no `onReport`
/// or `onEnd` of that session runs. `onPresence` keeps firing until the device is released.
final class Psvr2Device {
    enum Stream: Int, CaseIterable, Sendable {
        case motion, pose, gaze

        var interface: Int { [7, 3, 5][rawValue] }
        /// The motion stream exists only in interface 7's alternate setting 1.
        var alternateSetting: Int { self == .motion ? 1 : 0 }
        var endpoint: Int { [0x88, 0x83, 0x85][rawValue] }
    }

    typealias ReportHandler = (Stream, UnsafeRawBufferPointer, UInt64) -> Void

    static let vendorID = 0x054C
    static let productID = 0x0CDE
    /// The motion endpoint sends at most 1024 bytes an interval; pose and gaze reports are 512
    /// and 328 bytes, each a short packet on SuperSpeed's 1024.
    static let bufferSize = 1024
    static let queuedReads = 4

    private let queue = DispatchQueue(label: "io.unom.punktfunk.psvr2", qos: .userInteractive)
    private let queueKey = DispatchSpecificKey<Void>()
    private let onPresence: (Bool) -> Void
    // On `queue`.
    private var port: IONotificationPortRef?
    private var iterators: [io_iterator_t] = []
    private var attached = 0
    private var session: Session?

    /// Starts watching. `onPresence(true)` also fires for a headset attached before the call.
    init(onPresence: @escaping (Bool) -> Void) {
        self.onPresence = onPresence
        queue.setSpecific(key: queueKey, value: ())
        queue.async { [weak self] in self?.watch() }
    }

    deinit {
        onQueue {
            session?.end(nil)
            iterators.forEach { IOObjectRelease($0) }
            if let port { IONotificationPortDestroy(port) }
        }
    }

    /// Claims the headset's interfaces and starts the motion stream. Throws `busy` while another
    /// process holds an interface: try again later.
    func open(onReport: @escaping ReportHandler, onEnd: @escaping (Psvr2Error) -> Void) throws {
        try onQueue {
            if let session, !session.gate.ended { throw Psvr2Error.alreadyOpen }
            let s = Session(queue: queue, onReport: onReport, onEnd: onEnd)
            do {
                for stream in Stream.allCases {
                    let interface = try openInterface(stream, for: s)
                    s.interfaces.append(interface)
                    if stream.alternateSetting != 0 {
                        try interface.selectAlternateSetting(stream.alternateSetting)
                    }
                    s.pipes.append(try interface.copyPipe(withAddress: stream.endpoint))
                }
                try s.start(.motion)
            } catch {
                s.end(nil)
                throw error as? Psvr2Error ?? .io("open psvr2 streams: \(Psvr2Error.cause(error))")
            }
            session = s
        }
    }

    /// Ends the session. Safe from any thread, the callbacks included, and when nothing is open.
    func close() {
        onQueue {
            session?.end(nil)
            session = nil
        }
    }

    /// Sends one control request and returns the reply's payload (empty for a SET). Blocks up to
    /// a second; never call it from a callback. A gaze SET is sent again by the session whenever
    /// the gaze stream has been silent for 500 ms, since a display change stops the stream.
    @discardableResult
    func send(_ request: Psvr2Request) throws -> [UInt8] {
        dispatchPrecondition(condition: .notOnQueue(queue))
        let (setup, bytes) = try request.transfer()
        let (s, interface): (Session, IOUSBHostInterface) = try queue.sync {
            guard let session, !session.gate.ended else { throw Psvr2Error.notOpen }
            return (session, session.interfaces[0])
        }
        let data = NSMutableData(bytes: bytes, length: bytes.count)
        var n = 0
        do {
            try interface.__send(setup, data: data, bytesTransferred: &n, completionTimeout: 1)
        } catch {
            throw Psvr2Error.io(
                "send psvr2 report \(Psvr2Error.hex(request.report)): \(Psvr2Error.cause(error))")
        }
        switch request {
        case .lensCalibration:
            // The reply starts with the 8-byte control header (`CONTROL_HEADER_SIZE`).
            guard n >= 8, n <= bytes.count else {
                throw Psvr2Error.io("read psvr2 report 0x8f: \(n)-byte reply")
            }
            return [UInt8](UnsafeRawBufferPointer(start: data.bytes, count: n)[8...])
        case .gazeStream(let packet):
            queue.sync { s.wantGaze(packet, at: Psvr2Device.now()) }
        case .brightness, .cameraMode:
            break
        }
        return []
    }

    static func now() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }

    private func onQueue<T>(_ body: () throws -> T) rethrows -> T {
        DispatchQueue.getSpecific(key: queueKey) != nil ? try body() : try queue.sync(execute: body)
    }

    /// Plain property matching: the USB family's own rules want `bConfigurationValue` beside
    /// `bInterfaceNumber`.
    private static func matching(_ className: String, interface: Int? = nil) -> NSMutableDictionary {
        var properties: [String: Int] = ["idVendor": vendorID, "idProduct": productID]
        if let interface { properties["bInterfaceNumber"] = interface }
        let d = IOServiceMatching(className) as NSMutableDictionary
        d[kIOPropertyMatchKey] = properties
        return d
    }

    private func watch() {
        guard let port = IONotificationPortCreate(kIOMainPortDefault) else { return }
        IONotificationPortSetDispatchQueue(port, queue)
        self.port = port
        let me = Unmanaged.passUnretained(self).toOpaque()
        var added: io_iterator_t = 0
        var removed: io_iterator_t = 0
        IOServiceAddMatchingNotification(
            port, kIOFirstMatchNotification, Self.matching("IOUSBHostDevice"),
            { me, it in Unmanaged<Psvr2Device>.fromOpaque(me!).takeUnretainedValue().count(it, 1) },
            me, &added)
        IOServiceAddMatchingNotification(
            port, kIOTerminatedNotification, Self.matching("IOUSBHostDevice"),
            { me, it in Unmanaged<Psvr2Device>.fromOpaque(me!).takeUnretainedValue().count(it, -1) },
            me, &removed)
        iterators = [added, removed]
        // Draining an iterator arms its notification.
        count(added, 1)
        count(removed, -1)
    }

    private func count(_ iterator: io_iterator_t, _ delta: Int) {
        let was = attached > 0
        while case let service = IOIteratorNext(iterator), service != 0 {
            attached = max(attached + delta, 0)
            IOObjectRelease(service)
        }
        if (attached > 0) != was { onPresence(attached > 0) }
    }

    private func openInterface(_ stream: Stream, for s: Session) throws -> IOUSBHostInterface {
        let service = IOServiceGetMatchingService(
            kIOMainPortDefault, Self.matching("IOUSBHostInterface", interface: stream.interface))
        guard service != 0 else { throw Psvr2Error.notFound }
        defer { IOObjectRelease(service) }
        // A held interface refuses with the same IOReturn as a sandbox without the exception.
        let owner = IORegistryEntryCreateCFProperty(service, "UsbExclusiveOwner" as CFString, nil, 0)
        if owner?.takeRetainedValue() != nil { throw Psvr2Error.busy }
        do {
            // The interest handler runs on IOUSBHost's own queue.
            return try IOUSBHostInterface(__ioService: service, options: [], queue: queue) {
                [weak s, queue] _, message, _ in
                guard message == Self.serviceTerminated else { return }
                queue.async { s?.end(.unplugged) }
            }
        } catch {
            throw Psvr2Error.io(
                "open psvr2 interface \(stream.interface): \(Psvr2Error.cause(error))")
        }
    }

    /// `kIOMessageServiceIsTerminated`, a macro Swift does not import.
    private static let serviceTerminated: UInt32 = 0xE000_0010

    /// One open of the headset. Everything here runs on the device's queue.
    private final class Session {
        let queue: DispatchQueue
        let onReport: ReportHandler
        let onEnd: (Psvr2Error) -> Void
        var gate = Psvr2ReadGate()
        var rearm = Psvr2GazeRearm()
        var interfaces: [IOUSBHostInterface] = []
        var pipes: [IOUSBHostPipe] = []
        /// Per stream, one buffer per queued read, reused.
        var buffers: [[NSMutableData]] = Array(repeating: [], count: Stream.allCases.count)
        var timer: DispatchSourceTimer?

        init(queue: DispatchQueue, onReport: @escaping ReportHandler, onEnd: @escaping (Psvr2Error) -> Void) {
            self.queue = queue
            self.onReport = onReport
            self.onEnd = onEnd
        }

        func start(_ stream: Stream) throws {
            let i = stream.rawValue
            for slot in 0..<Psvr2Device.queuedReads {
                buffers[i].append(try interfaces[i].ioData(withCapacity: Psvr2Device.bufferSize))
                try enqueue(stream, slot)
            }
        }

        func enqueue(_ stream: Stream, _ slot: Int) throws {
            let i = stream.rawValue
            try pipes[i].enqueueIORequest(with: buffers[i][slot], completionTimeout: 0) { [self] status, count in
                completed(stream, slot, status, count)
            }
        }

        func completed(_ stream: Stream, _ slot: Int, _ status: IOReturn, _ count: Int) {
            let now = Psvr2Device.now()
            switch gate.completed(stream, status: status, count: count, capacity: Psvr2Device.bufferSize) {
            case .drop:
                return
            case .fail(let error):
                end(error)
                return
            case .deliver(let n, let startOthers):
                if n > 0 {
                    onReport(stream, UnsafeRawBufferPointer(start: buffers[stream.rawValue][slot].bytes, count: n), now)
                }
                if stream == .gaze { rearm.heard(at: now) }
                if startOthers {
                    do {
                        try start(.pose)
                        try start(.gaze)
                    } catch {
                        end(.io("start psvr2 pose and gaze reads: \(Psvr2Error.cause(error))"))
                    }
                }
            }
            // `onReport` may have closed the session.
            guard !gate.ended else { return }
            do { try enqueue(stream, slot) } catch {
                end(.io("queue psvr2 \(stream) read: \(Psvr2Error.cause(error))"))
            }
        }

        func wantGaze(_ packet: [UInt8], at now: UInt64) {
            guard !gate.ended else { return }
            rearm.want(packet, at: now)
            guard timer == nil else { return }
            let t = DispatchSource.makeTimerSource(queue: queue)
            t.schedule(deadline: .now() + .milliseconds(100), repeating: .milliseconds(100), leeway: .milliseconds(20))
            t.setEventHandler { [weak self] in self?.rearmIfSilent() }
            t.resume()
            timer = t
        }

        private func rearmIfSilent() {
            guard !gate.ended, let packet = rearm.due(at: Psvr2Device.now()),
                  let (setup, bytes) = try? Psvr2Request.gazeStream(packet: packet).transfer()
            else { return }
            let data = NSMutableData(bytes: bytes, length: bytes.count)
            // A failure is retried after the next 500 ms of silence; a gone headset ends the reads.
            // The completion holds `data` until the transfer is done.
            try? interfaces[0].__enqueue(setup, data: data, completionTimeout: 1) { _, _ in _ = data }
        }

        /// Stops every stream and reports `error` to the owner, the first time only.
        func end(_ error: Psvr2Error?) {
            guard gate.end() else { return }
            timer?.cancel()
            timer = nil
            // Destroying aborts the queued reads; their completions then find the gate ended.
            interfaces.reversed().forEach { $0.destroy() }
            if let error { onEnd(error) }
        }
    }
}

enum Psvr2Error: Error, Equatable, CustomStringConvertible {
    case notFound, busy, alreadyOpen, notOpen, unplugged
    case badPacket(String)
    case io(String)

    var description: String {
        switch self {
        case .notFound: "find psvr2 headset on usb"
        case .busy: "open psvr2 interface: held by another process"
        case .alreadyOpen: "open psvr2 headset: already open"
        case .notOpen: "send psvr2 request: headset not open"
        case .unplugged: "read psvr2 headset: unplugged"
        case .badPacket(let why): "build psvr2 control packet: \(why)"
        case .io(let line): line
        }
    }

    static func hex(_ value: some BinaryInteger) -> String { "0x" + String(value, radix: 16) }

    /// IOUSBHost's text for an error, with the IOReturn it carries.
    static func cause(_ error: Error) -> String {
        let e = error as NSError
        return "\(e.localizedDescription) (IOReturn \(hex(UInt32(truncatingIfNeeded: e.code))))"
    }
}

/// The only control requests the headset is sent: the ones Halliday sends on every start. Other
/// report numbers are undocumented, and a GET of one (`0x80`) wedged a headset until it was
/// replugged, so no case takes a report number. A SET carries the whole control packet the
/// caller built (`encode_control` in `pf-psvr2`): report id, sub-command, payload length, payload.
enum Psvr2Request: Equatable {
    case gazeStream(packet: [UInt8])
    case brightness(packet: [UInt8])
    case cameraMode(packet: [UInt8])
    case lensCalibration

    /// The report id, sent as `wValue` (`protocol.rs`, `mod report`).
    var report: UInt16 {
        switch self {
        case .gazeStream: 0x0C
        case .brightness: 0x12
        case .cameraMode: 0x0B
        case .lensCalibration: 0x8F
        }
    }

    /// The setup packet and the data stage. `usb.rs` sends vendor requests to recipient endpoint
    /// with `wIndex` 0: OUT is `0x42` with `bRequest` 9 (`CONTROL_SET_REQUEST`), IN is `0xC2` with
    /// `bRequest` 1 (`CONTROL_GET_REQUEST`). A packet is at most 512 bytes (`CONTROL_MAX_PAYLOAD`
    /// plus the 8-byte header); the calibration GET asks for the header and 0x100 bytes
    /// (`DISTORTION_BLOCK_SIZE`). Throws when a packet's header disagrees with its case.
    func transfer() throws -> (setup: IOUSBDeviceRequest, data: [UInt8]) {
        let packet: [UInt8]
        switch self {
        case .lensCalibration:
            let n = 8 + 0x100
            return (IOUSBDeviceRequest(bmRequestType: 0xC2, bRequest: 0x01, wValue: report, wIndex: 0, wLength: UInt16(n)),
                    [UInt8](repeating: 0, count: n))
        case .gazeStream(let p), .brightness(let p), .cameraMode(let p):
            packet = p
        }
        guard (8...512).contains(packet.count) else {
            throw Psvr2Error.badPacket("length \(packet.count), not 8 to 512")
        }
        let id = UInt16(packet[0]) | UInt16(packet[1]) << 8
        guard id == report else {
            throw Psvr2Error.badPacket("report \(Psvr2Error.hex(id)) in a \(Psvr2Error.hex(report)) request")
        }
        let length = packet[4..<8].reversed().reduce(0) { $0 << 8 | Int($1) }
        guard length == packet.count - 8 else {
            throw Psvr2Error.badPacket("length field \(length) for \(packet.count - 8) payload bytes")
        }
        return (IOUSBDeviceRequest(bmRequestType: 0x42, bRequest: 0x09, wValue: report, wIndex: 0, wLength: UInt16(packet.count)),
                packet)
    }
}

/// What one read completion does. The pose and gaze streams start at the first motion report
/// that holds bytes; after the session ends, nothing is delivered. A length past the buffer ends
/// the session.
struct Psvr2ReadGate {
    enum Step: Equatable {
        case drop
        case fail(Psvr2Error)
        case deliver(count: Int, startOthers: Bool)
    }

    private(set) var ended = false
    private(set) var othersStarted = false

    mutating func completed(_ stream: Psvr2Device.Stream, status: IOReturn, count: Int, capacity: Int) -> Step {
        if ended { return .drop }
        guard status == kIOReturnSuccess else {
            return .fail(.io("read psvr2 \(stream) stream: IOReturn \(Psvr2Error.hex(UInt32(bitPattern: status)))"))
        }
        guard (0...capacity).contains(count) else {
            return .fail(.io("read psvr2 \(stream) stream: \(count) bytes into \(capacity)"))
        }
        let startOthers = stream == .motion && count > 0 && !othersStarted
        if startOthers { othersStarted = true }
        return .deliver(count: count, startOthers: startOthers)
    }

    /// True the first time only.
    mutating func end() -> Bool {
        defer { ended = true }
        return !ended
    }
}

/// When to send the gaze SET again: wanted, and nothing heard for 500 ms since the last report or
/// the last SET.
struct Psvr2GazeRearm {
    static let silenceNs: UInt64 = 500_000_000

    private(set) var packet: [UInt8]?
    private var heardAt: UInt64 = 0

    mutating func want(_ packet: [UInt8], at now: UInt64) {
        self.packet = packet
        heardAt = now
    }

    mutating func heard(at now: UInt64) { heardAt = max(heardAt, now) }

    /// The packet to send now, if it is due. Counts as a SET sent.
    mutating func due(at now: UInt64) -> [UInt8]? {
        guard let packet, now >= heardAt, now - heardAt >= Self.silenceNs else { return nil }
        heardAt = now
        return packet
    }
}

#endif
