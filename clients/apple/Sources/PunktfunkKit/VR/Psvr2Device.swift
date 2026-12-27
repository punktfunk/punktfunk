// The PS VR2 headset over USB. Interfaces 3, 5, 6, 7, their endpoints and the control requests
// are Halliday's (MIT, github.com/ThiagoTelho/halliday at 328ce69: `core/halliday-core/src/psvr2/`); interfaces 8, 10
// and endpoints 0x89, 0x8B PSVR2-DriverKit's (BSL-1.0, github.com/mkooner/PSVR2-DriverKit at b7edcf3: `psvr2_protocol.h`).
// The two gaze SETs are Monado's (BSL-1.0, gitlab.freedesktop.org/monado/monado:
// `src/xrt/drivers/psvr2/psvr2_protocol.h`), the first one also GAV PSVR2 Player's (MIT,
// github.com/GAVProject/gav-psvr2-player-mac at 2dea230). No code is copied.

#if os(macOS)

import Foundation
import IOKit
import IOKit.usb

private let deviceLog = ClientLog(category: "vr")

/// The PS VR2 headset on USB: notices it come and go, opens the report streams it is asked for
/// (`UsbInterface`) and hands each report to one callback, unparsed. `pf-psvr2` parses the reports.
///
/// Watching costs IOKit match notifications; nothing is open until `open`. `onPresence(true)`
/// means interfaces 3, 5 and 7 are registered, so `open` can find them. A VR session claims those
/// three; the headset's HID, audio and display interfaces stay with macOS. The motion stream is
/// read first, and the other streams start at its first report: a pose that an earlier reader
/// left in the endpoint then arrives after a motion sample, and the tracker refuses it. The gaze
/// stream alone waits for `.gazeOn` and is read until `.gazeOff`.
///
/// `onPresence`, `onReport` and `onEnd` run on one private serial queue, one call at a time.
/// `onReport` must not block: each stream has four reads queued, 8 ms of motion reports. Its
/// bytes are valid only during the call. Its time is `CLOCK_UPTIME_RAW` in nanoseconds, taken
/// first thing in the read's completion. A callback may call `open`, `close` and release the
/// device; `send` and `gazeOff` block and are refused there.
///
/// A read that finds the headset gone, or a failed read of the motion stream, ends the session:
/// every stream stops, `onEnd` fires once, and `open` works again. Motion reads are always queued,
/// so they notice an unplug at once. A failed read of another stream ends the session too, or with
/// `onLost` that stream alone. `close` ends the session without
/// `onEnd`; once it returns, no `onReport`, `onLost` or `onEnd` of that session runs. `onPresence`
/// stops when the device is released.
final class Psvr2Device {
    enum Stream: Int, CaseIterable, Sendable {
        case motion, pose, gaze
        /// The cameras' pictures, the lights the headset finds in them, and the cameras' factory
        /// calibration.
        case pictures, lights, calibration

        /// What every VR session claims.
        static let session: [Stream] = [.motion, .pose, .gaze]
        /// What one reads besides while the cameras place the hands (`SenseCameras`), in the order
        /// `tools/psvr2-recorder` claims them. The app drops the pictures: they are read because the
        /// cameras are only known to run with their interface claimed.
        static let hands: [Stream] = [.lights, .calibration, .pictures]

        var interface: Int {
            switch self {
            case .motion: 7
            case .pose: 3
            case .gaze: 5
            case .pictures: 6
            case .lights: 8
            case .calibration: 10
            }
        }

        /// The motion stream exists only in interface 7's alternate setting 1.
        var alternateSetting: Int { self == .motion ? 1 : 0 }

        var endpoint: Int {
            switch self {
            case .motion: 0x88
            case .pose: 0x83
            case .gaze: 0x85
            case .pictures: 0x87
            case .lights: 0x89
            case .calibration: 0x8B
            }
        }

        /// The motion endpoint sends at most 1024 bytes an interval. Pose and gaze reports (512
        /// and 328 bytes) end in a short packet only on SuperSpeed, so `open` refuses a slower
        /// link. A picture has up to 1,040,640 bytes and a light report 36,944.
        var bufferSize: Int {
            switch self {
            case .motion, .pose, .gaze: 1024
            case .pictures: 1 << 20
            case .lights: 1 << 16
            case .calibration: 1 << 15
            }
        }

        /// Throws unless `streams` starts with `.motion` and names each stream once: a session
        /// keeps one buffer set per stream and starts the others at the first motion report.
        static func check(_ streams: [Stream]) throws {
            guard streams.first == .motion, Set(streams).count == streams.count else {
                throw Psvr2Error.io("open psvr2 streams: \(streams) is not motion first, each once")
            }
        }
    }

    /// A stream's reads: makes one's buffer, and queues it. The tests give a session their own.
    struct Reads {
        let buffer: (Int) throws -> NSMutableData
        let queue: (NSMutableData, @escaping (IOReturn, Int) -> Void) throws -> Void
    }

    typealias ReportHandler = (Stream, UnsafeRawBufferPointer, UInt64) -> Void

    static let vendorID = 0x054C
    static let productID = 0x0CDE
    static let queuedReads = 4
    /// How long a control request may take, seconds.
    static let sendS: TimeInterval = 1
    /// How long the headset may take to be listed again after a port reset, seconds. It takes about 0.1.
    static let resetS: TimeInterval = 2

    private let queue = DispatchQueue(label: "io.unom.punktfunk.psvr2", qos: .userInteractive)
    private let queueKey = DispatchSpecificKey<Void>()
    private let presence: Presence
    private var session: Session? // on `queue`

    /// Starts watching. `onPresence(true)` also fires for a headset attached before the call.
    init(onPresence: @escaping (Bool) -> Void) {
        queue.setSpecific(key: queueKey, value: ())
        presence = Presence(queue: queue, onChange: onPresence)
        queue.async { [presence] in presence.watch() }
    }

    deinit {
        onQueue {
            presence.stopped = true
            session?.end(nil)
        }
        presence.stop()
    }

    /// Claims the interfaces of `streams` and starts the motion stream. `streams` starts with
    /// `.motion` and names each stream once, else `open` throws before it claims anything. Throws
    /// `busy` while another process holds an interface: try again later. With `onLost`, a failure
    /// of another stream than motion ends that stream alone, and `onLost` hears of it. A headset
    /// that does not answer gets its port reset once (`claimed`), which can take `resetS`.
    func open(_ streams: [Stream] = Stream.session, onReport: @escaping ReportHandler,
              onLost: ((Stream, Psvr2Error) -> Void)? = nil, onEnd: @escaping (Psvr2Error) -> Void) throws {
        try Stream.check(streams)
        try onQueue {
            if let session, !session.gate.ended { throw Psvr2Error.alreadyOpen }
            do {
                session = try Self.claimed(reset: Self.resetPort) {
                    let s = Session(queue: queue, streams: streams, onReport: onReport, onLost: onLost, onEnd: onEnd)
                    do {
                        for stream in streams { try s.claim(stream, Self.library(for: stream)) }
                        try s.start(.motion)
                    } catch {
                        s.end(nil)
                        throw error
                    }
                    return s
                }
            } catch {
                throw error as? Psvr2Error ?? .io("open psvr2 streams: \(Psvr2Error.cause(error))")
            }
        }
    }

    /// Runs `claim`. One that ends as not responding found a device that macOS still lists while
    /// the headset no longer answers on that port: the port told macOS of no unplug. `reset` has
    /// macOS find the headset again, and `claim` is tried until it works or `resetS` passed. Nobody
    /// reads a headset that does not answer, so the reset takes it from no one.
    static func claimed<T>(reset: () -> Bool, now: () -> UInt64 = Psvr2Device.now,
                           pause: () -> Void = { usleep(50_000) }, _ claim: () throws -> T) throws -> T {
        do { return try claim() } catch {
            guard !(error is Psvr2Error), Psvr2Error.status(error) == kIOReturnNotResponding, reset() else {
                throw error
            }
        }
        let end = now() + UInt64(resetS * 1e9)
        while true {
            do { return try claim() } catch {
                guard now() < end else { throw error }
                pause()
            }
        }
    }

    /// Has macOS find the headset again. False without a listed headset, and when macOS refuses.
    private static func resetPort() -> Bool {
        let service = IOServiceGetMatchingService(kIOMainPortDefault, matching(interface: Stream.motion.interface))
        guard service != 0 else { return false }
        defer { IOObjectRelease(service) }
        let asked = UsbInterface.resetPort(of: service)
        deviceLog.warning("vr headset silent on usb: port reset \(asked ? "asked" : "refused")")
        return asked
    }

    /// Ends the session. Safe from any thread and when nothing is open.
    func close() {
        onQueue {
            session?.end(nil)
            session = nil
        }
    }

    /// Sends one control request and returns the reply's payload (empty for a SET). Blocks up to
    /// a second; the end of the session cuts it off. After `.gazeOn` the session sends it again whenever the gaze stream has been
    /// silent for 500 ms, since a display change stops the stream. The gaze reads start before
    /// `.gazeOn` goes out; before `.gazeOff` they end, and so does its repeat.
    @discardableResult
    func send(_ request: Psvr2Request) throws -> [UInt8] {
        dispatchPrecondition(condition: .notOnQueue(queue))
        let (setup, bytes) = try request.transfer()
        let (s, control): (Session, Session.Control) = try queue.sync {
            guard let session, !session.gate.ended, let control = session.control else { throw Psvr2Error.notOpen }
            if request == .gazeOn { try session.startGaze() }
            if request == .gazeOff { session.stopGaze() }
            return (session, control)
        }
        let data = NSMutableData(bytes: bytes, length: bytes.count)
        let n: Int
        do {
            n = try control(setup, data)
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
        case .gazeOn:
            queue.sync { s.wantGaze(at: Psvr2Device.now()) }
        case .gazeOff, .brightness, .cameraMode:
            break
        }
        return []
    }

    /// Ends what `.gazeOn` began. When the headset does not take the request, this throws: it may
    /// report on until its display changes, and nobody reads that. False when no session is open,
    /// so that nothing went out.
    func gazeOff() throws -> Bool {
        do { try send(.gazeOff) } catch Psvr2Error.notOpen { return false }
        return true
    }

    /// Whether the session will send `.gazeOn` again after silence.
    var gazeRearmArmed: Bool { onQueue { session?.timer != nil } }

    /// The open session, for a test's weak reference. A test without a headset sets its own.
    var sessionObject: Session? {
        get { onQueue { session } }
        set { onQueue { session = newValue } }
    }

    static func now() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }

    private func onQueue<T>(_ body: () throws -> T) rethrows -> T {
        DispatchQueue.getSpecific(key: queueKey) != nil ? try body() : try queue.sync(execute: body)
    }

    /// Plain property matching: the USB family's own rules want `bConfigurationValue` beside
    /// `bInterfaceNumber`.
    static func matching(interface: Int) -> NSMutableDictionary {
        let d = IOServiceMatching("IOUSBHostInterface") as NSMutableDictionary
        d[kIOPropertyMatchKey] = ["idVendor": vendorID, "idProduct": productID, "bInterfaceNumber": interface]
        return d
    }

    /// The USB library's object for the interface of `stream`, not claimed yet.
    private static func library(for stream: Stream) throws -> UsbInterface.Library {
        let service = IOServiceGetMatchingService(kIOMainPortDefault, matching(interface: stream.interface))
        guard service != 0 else { throw Psvr2Error.notFound }
        defer { IOObjectRelease(service) }
        let speed = IORegistryEntryCreateCFProperty(service, "USBSpeed" as CFString, nil, 0)?.takeRetainedValue()
        // `kIOUSBHostConnectionSpeedSuper`.
        guard (speed as? Int ?? 0) >= 4 else { throw Psvr2Error.slowLink }
        guard let library = UsbInterface.library(for: service) else { throw Psvr2Error.refused }
        return library
    }

    /// Match notifications for interfaces 3, 5 and 7. IOKit holds this object unretained, so it
    /// lives until `stop` has destroyed the port, on the queue after any callback in progress.
    private final class Presence {
        let queue: DispatchQueue
        let onChange: (Bool) -> Void
        var port: IONotificationPortRef?
        /// Each notification's iterator, with the interface it matches and +1 or -1.
        var registrations: [io_iterator_t: (interface: Int, delta: Int)] = [:]
        var matched: [Int: Int] = [:]
        var stopped = false

        init(queue: DispatchQueue, onChange: @escaping (Bool) -> Void) {
            self.queue = queue
            self.onChange = onChange
        }

        var present: Bool { Stream.session.allSatisfy { matched[$0.interface, default: 0] > 0 } }

        func watch() {
            guard !stopped, let port = IONotificationPortCreate(kIOMainPortDefault) else { return }
            IONotificationPortSetDispatchQueue(port, queue)
            self.port = port
            let me = Unmanaged.passRetained(self).toOpaque()
            let callback: IOServiceMatchingCallback = { me, iterator in
                Unmanaged<Presence>.fromOpaque(me!).takeUnretainedValue().drain(iterator)
            }
            for stream in Stream.session {
                for (type, delta) in [(kIOFirstMatchNotification, 1), (kIOTerminatedNotification, -1)] {
                    var iterator: io_iterator_t = 0
                    IOServiceAddMatchingNotification(
                        port, type, Psvr2Device.matching(interface: stream.interface), callback, me, &iterator)
                    registrations[iterator] = (stream.interface, delta)
                }
            }
            // Draining an iterator arms its notification.
            registrations.keys.forEach(drain)
        }

        func drain(_ iterator: io_iterator_t) {
            guard let (interface, delta) = registrations[iterator] else { return }
            let was = present
            while case let service = IOIteratorNext(iterator), service != 0 {
                matched[interface] = max(matched[interface, default: 0] + delta, 0)
                IOObjectRelease(service)
            }
            if present != was, !stopped { onChange(present) }
        }

        /// Destroys the IOKit objects once the queue is free of their callbacks.
        func stop() {
            queue.async { [self] in
                guard let port else { return }
                registrations.keys.forEach { IOObjectRelease($0) }
                registrations = [:]
                IONotificationPortDestroy(port)
                self.port = nil
                Unmanaged.passUnretained(self).release()
            }
        }
    }

    /// One open of the headset. Everything here runs on the device's queue, but for `control`.
    final class Session {
        /// Sends one control request and gives the bytes moved. Blocks up to `sendS`, or to the end.
        typealias Control = (IOUSBDeviceRequest, NSMutableData) throws -> Int
        let queue: DispatchQueue
        /// `interfaces`, `reads` and `buffers` are in this order.
        let streams: [Stream]
        let onReport: ReportHandler
        let onLost: ((Stream, Psvr2Error) -> Void)?
        let onEnd: (Psvr2Error) -> Void
        var gate = Psvr2ReadGate()
        var rearm = Psvr2GazeRearm()
        var interfaces: [UsbInterface] = []
        /// The motion interface's, until the session ends.
        var control: Control?
        var reads: [Reads] = []
        /// Per stream, one buffer per queued read, reused.
        var buffers: [[NSMutableData]]
        var lost: Set<Stream> = []
        var timer: DispatchSourceTimer?
        private var readsGaze = false
        /// The next gaze report may have waited in the headset since before the reads began. It
        /// would pass for a new one.
        private var dropsGaze = false
        /// The slots of the gaze reads under way. Those of a `stopGaze` last until a report comes.
        private var gazeSlots: Set<Int> = []

        init(queue: DispatchQueue, streams: [Stream], onReport: @escaping ReportHandler,
             onLost: ((Stream, Psvr2Error) -> Void)?, onEnd: @escaping (Psvr2Error) -> Void) {
            self.queue = queue
            self.streams = streams
            self.onReport = onReport
            self.onLost = onLost
            self.onEnd = onEnd
            buffers = Array(repeating: [], count: streams.count)
        }

        private func index(_ stream: Stream) -> Int { streams.firstIndex(of: stream)! }

        /// Claims the interface of `stream`, the next of `streams`. Its reads wait for `start`.
        func claim(_ stream: Stream, _ library: UsbInterface.Library) throws {
            let interface = try UsbInterface(library, stream, queue: queue)
            interfaces.append(interface)
            if stream == .motion { control = interface.send }
            reads.append(Reads(buffer: { NSMutableData(length: $0)! }, queue: interface.read))
        }

        func start(_ stream: Stream) throws {
            let i = index(stream)
            for slot in 0..<Psvr2Device.queuedReads {
                buffers[i].append(try reads[i].buffer(stream.bufferSize))
                try enqueue(stream, slot)
            }
        }

        func enqueue(_ stream: Stream, _ slot: Int) throws {
            let i = index(stream)
            try reads[i].queue(buffers[i][slot]) { [self] status, count in
                completed(stream, slot, status, count)
            }
            if stream == .gaze { gazeSlots.insert(slot) }
        }

        func completed(_ stream: Stream, _ slot: Int, _ status: IOReturn, _ count: Int) {
            let now = Psvr2Device.now()
            // A lost stream's other reads still complete, and are dropped. Its interface stays
            // claimed until the session ends.
            guard !lost.contains(stream) else { return }
            if stream == .gaze {
                gazeSlots.remove(slot)
                // With gaze off the status says nothing: "off" itself may have ended the read. The
                // motion reads notice an unplugged headset.
                guard readsGaze else { return }
            }
            let buffer = buffers[index(stream)][slot]
            switch gate.completed(stream, status: status, count: count, capacity: buffer.length) {
            case .drop:
                return
            case .fail(let error):
                failed(stream, error)
                return
            case .deliver(let n, let startOthers):
                if n > 0 {
                    if stream == .gaze { rearm.heard(at: now) }
                    if stream == .gaze, dropsGaze { dropsGaze = false } else {
                        onReport(stream, UnsafeRawBufferPointer(start: buffer.bytes, count: n), now)
                    }
                }
                if startOthers {
                    // A callback may have closed the session.
                    for other in streams.dropFirst() where other != .gaze && !gate.ended {
                        do { try start(other) } catch {
                            failed(other, Psvr2ReadGate.refused("start psvr2 \(other) reads", error))
                        }
                    }
                }
            }
            guard !gate.ended else { return }
            do { try enqueue(stream, slot) } catch {
                failed(stream, Psvr2ReadGate.refused("queue psvr2 \(stream) read", error))
            }
        }

        /// `stream` gives no more reports: the session ends, or that stream alone.
        private func failed(_ stream: Stream, _ error: Psvr2Error) {
            guard let onLost, Psvr2ReadGate.failsAlone(stream, error), !gate.ended else { return end(error) }
            lost.insert(stream)
            if stream == .gaze { stopGaze() }
            onLost(stream, error)
        }

        /// Queues each gaze read that is not under way. Throws when one does not start, or when the
        /// stream failed before; that ends gaze alone.
        func startGaze() throws {
            guard streams.contains(.gaze), !lost.contains(.gaze) else {
                throw Psvr2Error.io("start psvr2 gaze reads: the stream is not open")
            }
            guard !readsGaze else { return }
            (readsGaze, dropsGaze) = (true, true)
            let i = index(.gaze)
            do {
                for slot in 0..<Psvr2Device.queuedReads where !gazeSlots.contains(slot) {
                    if buffers[i].count == slot { buffers[i].append(try reads[i].buffer(Stream.gaze.bufferSize)) }
                    try enqueue(.gaze, slot)
                }
            } catch {
                let failure = Psvr2Error.io("start psvr2 gaze reads: \(Psvr2Error.cause(error))")
                failed(.gaze, failure)
                throw failure
            }
        }

        func wantGaze(at now: UInt64) {
            guard !gate.ended, !lost.contains(.gaze) else { return }
            rearm.want(at: now)
            guard timer == nil else { return }
            let t = DispatchSource.makeTimerSource(queue: queue)
            t.schedule(deadline: .now() + .milliseconds(100), repeating: .milliseconds(100), leeway: .milliseconds(20))
            t.setEventHandler { [weak self] in self?.rearmIfSilent() }
            t.resume()
            timer = t
        }

        /// No gaze read is queued again, and `.gazeOn` does not go out again.
        func stopGaze() {
            readsGaze = false
            rearm.stop()
            timer?.cancel()
            timer = nil
        }

        private func rearmIfSilent() {
            guard !gate.ended, rearm.due(at: Psvr2Device.now()), let interface = interfaces.first,
                  let (setup, bytes) = try? Psvr2Request.gazeOn.transfer()
            else { return }
            // A failure is retried after the next 500 ms of silence; a gone headset ends the reads.
            try? interface.control(setup, NSMutableData(bytes: bytes, length: bytes.count)) { _, _ in }
        }

        /// Stops every stream and reports `error` to the owner, the first time only. Each queued read
        /// then completes as aborted, finds the gate shut, and lets go of the session.
        func end(_ error: Psvr2Error?) {
            guard gate.end() else { return }
            stopGaze()
            interfaces.reversed().forEach { $0.close() }
            interfaces = []
            control = nil
            reads = []
            if let error { onEnd(error) }
        }
    }
}

enum Psvr2Error: Error, Equatable, CustomStringConvertible {
    case notFound, slowLink, busy, refused, alreadyOpen, notOpen, unplugged
    case badPacket(String)
    case io(String)

    var description: String {
        switch self {
        case .notFound: "find psvr2 headset on usb"
        case .slowLink: "open psvr2 headset: usb link below SuperSpeed"
        case .busy: "open psvr2 interface: held by another process"
        case .refused: "open psvr2 interface: claim refused by the system"
        case .alreadyOpen: "open psvr2 headset: already open"
        case .notOpen: "send psvr2 request: headset not open"
        case .unplugged: "read psvr2 headset: unplugged"
        case .badPacket(let why): "build psvr2 control packet: \(why)"
        case .io(let line): line
        }
    }

    static func hex(_ value: some BinaryInteger) -> String { "0x" + String(value, radix: 16) }

    /// The system's text for an IOReturn, with the code once.
    static func text(_ code: IOReturn) -> String {
        "\(String(cString: mach_error_string(code))) (\(hex(UInt32(bitPattern: code))))"
    }

    static func status(_ error: Error) -> IOReturn { IOReturn(truncatingIfNeeded: (error as NSError).code) }

    static func cause(_ error: Error) -> String { text(status(error)) }
}

/// The only control requests the headset is sent. Other report numbers are undocumented, and a GET
/// of one (`0x80`) wedged a headset until it was replugged, so no case takes a report number. A
/// SET carries the control packet the caller built (`encode_control` in `pf-psvr2`): report id,
/// sub-command, payload length, payload. Each case allows one sub-command and payload length.
enum Psvr2Request: Equatable {
    /// `0C 00 01 00 00 00 00 00`: report `0x0C`, sub-command 1, no payload.
    case gazeOn
    /// `0C 00 02 00 00 00 00 00`: the same with sub-command 2.
    case gazeOff
    /// Sub-command 1, one byte 0 to 31 (`brightness_payload`).
    case brightness(packet: [UInt8])
    /// Sub-command 1, eight bytes: 1, then the mode, little-endian `u32`s (`set_camera_mode`).
    case cameraMode(packet: [UInt8])
    case lensCalibration

    static let gazeOnPacket: [UInt8] = [0x0C, 0, 1, 0, 0, 0, 0, 0]
    static let gazeOffPacket: [UInt8] = [0x0C, 0, 2, 0, 0, 0, 0, 0]

    /// The report id, sent as `wValue` (`protocol.rs`, `mod report`).
    var report: UInt16 {
        switch self {
        case .gazeOn, .gazeOff: 0x0C
        case .brightness: 0x12
        case .cameraMode: 0x0B
        case .lensCalibration: 0x8F
        }
    }

    /// The setup packet and the data stage. `usb.rs` sends vendor requests to recipient endpoint
    /// with `wIndex` 0: OUT is `0x42` with `bRequest` 9 (`CONTROL_SET_REQUEST`), IN is `0xC2` with
    /// `bRequest` 1 (`CONTROL_GET_REQUEST`). The calibration GET asks for the 8-byte header and
    /// 0x100 bytes (`DISTORTION_BLOCK_SIZE`). Throws when a packet is not its case's shape.
    func transfer() throws -> (setup: IOUSBDeviceRequest, data: [UInt8]) {
        let packet: [UInt8]
        let payload: Int
        switch self {
        case .lensCalibration:
            let n = 8 + 0x100
            return (IOUSBDeviceRequest(bmRequestType: 0xC2, bRequest: 0x01, wValue: report, wIndex: 0, wLength: UInt16(n)),
                    [UInt8](repeating: 0, count: n))
        case .gazeOn: (packet, payload) = (Self.gazeOnPacket, 0)
        case .gazeOff: (packet, payload) = (Self.gazeOffPacket, 0)
        case .brightness(let p): (packet, payload) = (p, 1)
        case .cameraMode(let p): (packet, payload) = (p, 8)
        }
        guard packet.count == 8 + payload else {
            throw Psvr2Error.badPacket("length \(packet.count), not \(8 + payload)")
        }
        func word(_ at: Int, _ size: Int) -> Int {
            packet[at..<at + size].reversed().reduce(0) { $0 << 8 | Int($1) }
        }
        guard word(0, 2) == report else {
            throw Psvr2Error.badPacket("report \(Psvr2Error.hex(word(0, 2))) in a \(Psvr2Error.hex(report)) request")
        }
        let subcommand = self == .gazeOff ? 2 : 1
        guard word(2, 2) == subcommand else {
            throw Psvr2Error.badPacket("sub-command \(word(2, 2)), not \(subcommand)")
        }
        guard word(4, 4) == payload else {
            throw Psvr2Error.badPacket("length field \(word(4, 4)), not \(payload)")
        }
        if case .brightness = self, packet[8] > 31 {
            throw Psvr2Error.badPacket("brightness \(packet[8]), not 0 to 31")
        }
        if case .cameraMode = self, word(8, 4) != 1 {
            throw Psvr2Error.badPacket("camera word \(word(8, 4)), not 1")
        }
        return (IOUSBDeviceRequest(bmRequestType: 0x42, bRequest: 0x09, wValue: report, wIndex: 0, wLength: UInt16(packet.count)),
                packet)
    }
}

/// What one read completion does. The other streams start at the first motion report that holds
/// bytes; after the session ends, nothing is delivered. A length past the buffer ends the session.
/// An aborted or gone device ends it as unplugged.
struct Psvr2ReadGate {
    enum Step: Equatable {
        case drop
        case fail(Psvr2Error)
        case deliver(count: Int, startOthers: Bool)
    }

    private(set) var ended = false
    private(set) var othersStarted = false

    /// Whether a session with `onLost` goes on without `stream`. Nothing starts without the motion
    /// stream, and an unplugged headset gives no other one either.
    static func failsAlone(_ stream: Psvr2Device.Stream, _ error: Psvr2Error) -> Bool {
        stream != .motion && error != .unplugged
    }

    static let unplugged: Set<IOReturn> = [kIOReturnAborted, kIOReturnNoDevice, kIOReturnNotResponding, kIOReturnOffline]

    /// Why a read was not queued. A report can come just before the headset is unplugged; its read
    /// then finds the device gone here.
    static func refused(_ what: String, _ error: Error) -> Psvr2Error {
        unplugged.contains(Psvr2Error.status(error)) ? .unplugged : .io("\(what): \(Psvr2Error.cause(error))")
    }

    mutating func completed(_ stream: Psvr2Device.Stream, status: IOReturn, count: Int, capacity: Int) -> Step {
        if ended { return .drop }
        if Self.unplugged.contains(status) { return .fail(.unplugged) }
        guard status == kIOReturnSuccess else {
            return .fail(.io("read psvr2 \(stream) stream: \(Psvr2Error.text(status))"))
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

/// When to send `.gazeOn` again: wanted, and nothing heard for 500 ms since the last gaze report
/// or the last SET.
struct Psvr2GazeRearm {
    static let silenceNs: UInt64 = 500_000_000

    private(set) var wanted = false
    private var heardAt: UInt64 = 0

    mutating func want(at now: UInt64) {
        wanted = true
        heardAt = now
    }

    mutating func stop() { wanted = false }

    mutating func heard(at now: UInt64) { heardAt = max(heardAt, now) }

    /// Whether to send it now. Counts as a SET sent.
    mutating func due(at now: UInt64) -> Bool {
        guard wanted, now >= heardAt, now - heardAt >= Self.silenceNs else { return false }
        heardAt = now
        return true
    }
}

/// One of this Mac's USB ports, as the IO registry has it. Reading it opens nothing.
struct UsbPort {
    /// `port-status`: the bits of `tIOUSBHostPortStatus` (`IOUSBHostFamilyDefinitions.h`).
    var status: Int
    /// macOS made a device of what is plugged in: a port's only child is its device.
    var hasDevice: Bool

    /// The port has a SuperSpeed link, but macOS made no device of it. A healthy port is like this
    /// only for a moment, so the caller waits before it says so.
    var stuck: Bool {
        // Of `ConnectedSpeedMask`, `Resetting` and `Enabled`, exactly `ConnectedSpeedSuper` and
        // `Enabled`. The low bits are the port's type.
        !hasDevice && status & 0x1F00 == 0x1400
    }

    /// Every port, hub ports included.
    static func all() -> [UsbPort] {
        var ports: io_iterator_t = 0
        let matching = IOServiceMatching("AppleUSBHostPort")
        guard IOServiceGetMatchingServices(kIOMainPortDefault, matching, &ports) == KERN_SUCCESS else { return [] }
        defer { IOObjectRelease(ports) }
        var all: [UsbPort] = []
        while case let port = IOIteratorNext(ports), port != 0 {
            defer { IOObjectRelease(port) }
            let status = IORegistryEntryCreateCFProperty(port, "port-status" as CFString, nil, 0)?.takeRetainedValue()
            var device: io_registry_entry_t = 0
            let hasDevice = IORegistryEntryGetChildEntry(port, kIOServicePlane, &device) == KERN_SUCCESS
            if hasDevice { IOObjectRelease(device) }
            all.append(UsbPort(status: status as? Int ?? 0, hasDevice: hasDevice))
        }
        return all
    }
}

#endif
