// The PS VR2 Sense controllers on IOKit's HID system, over Bluetooth or a cable. A left and a
// right controller differ by product id. Nothing here knows a report's contents.

#if os(macOS)
import Foundation
import IOKit
import IOKit.hid

private let hidLog = ClientLog(category: "vr")

/// Watches for the two product ids. It opens nothing itself.
final class SenseHidBus: SenseBus {
    private static let vendorSony = 0x054C
    static let hands: [Int: SenseHand] = [0x0E45: .left, 0x0E46: .right]

    private var manager: IOHIDManager?
    /// Each controller with the manager's object for it, which the removal passes again.
    private var devices: [(matched: IOHIDDevice, device: SenseHidDevice)] = []
    private var found: (SenseDevice) -> Void = { _ in }
    private var left: (SenseDevice) -> Void = { _ in }

    func start(on queue: DispatchQueue, found: @escaping (SenseDevice) -> Void,
               left: @escaping (SenseDevice) -> Void) {
        (self.found, self.left) = (found, left)
        let mgr = IOHIDManagerCreate(kCFAllocatorDefault, IOOptionBits(kIOHIDOptionsTypeNone))
        let matches = Self.hands.keys.map { [kIOHIDVendorIDKey: Self.vendorSony, kIOHIDProductIDKey: $0] }
        IOHIDManagerSetDeviceMatchingMultiple(mgr, matches as CFArray)
        let ctx = Unmanaged.passUnretained(self).toOpaque()
        IOHIDManagerRegisterDeviceMatchingCallback(
            mgr,
            { ctx, _, _, device in
                guard let ctx else { return }
                Unmanaged<SenseHidBus>.fromOpaque(ctx).takeUnretainedValue().add(device)
            }, ctx)
        IOHIDManagerRegisterDeviceRemovalCallback(
            mgr,
            { ctx, _, _, device in
                guard let ctx else { return }
                Unmanaged<SenseHidBus>.fromOpaque(ctx).takeUnretainedValue().remove(device)
            }, ctx)
        IOHIDManagerSetDispatchQueue(mgr, queue)
        // Activate calls the matching callback for each controller already connected before it
        // returns, once only, and `add` drops a device while `manager` is nil.
        manager = mgr
        IOHIDManagerActivate(mgr)
    }

    func stop() {
        (found, left) = ({ _ in }, { _ in })
        devices = []
        guard let mgr = manager else { return }
        manager = nil
        // The callbacks carry an unretained self and the cancel is asynchronous: both live until
        // IOKit says it is done.
        let held = Unmanaged.passRetained(self)
        IOHIDManagerSetCancelHandler(mgr) { held.release() }
        IOHIDManagerCancel(mgr)
    }

    private func add(_ matched: IOHIDDevice) {
        guard manager != nil, !devices.contains(where: { $0.matched === matched }),
              let product = IOHIDDeviceGetProperty(matched, kIOHIDProductIDKey as CFString) as? Int,
              let hand = Self.hands[product],
              // GameController publishes devices of its own that mirror a controller's.
              IOHIDDeviceGetProperty(matched, "GCSyntheticDevice" as CFString) as? Bool != true
        else { return }
        // The manager activates its own device object, and a report callback goes on before that.
        // One made from the same service is this bus's alone (see `Sc2UsbLink.adopt`).
        guard let own = IOHIDDeviceCreate(kCFAllocatorDefault, IOHIDDeviceGetService(matched)) else {
            hidLog.error("sense controller has no hid device hand=\(hand)")
            return
        }
        let device = SenseHidDevice(own, hand: hand)
        devices.append((matched, device))
        found(device)
    }

    func forget(_ device: SenseDevice) {
        devices.removeAll { $0.device === device }
    }

    /// The removal passes the object the match passed, so the device is found by that alone. The
    /// log says whether its registry id can still be read through the device's own handle.
    private func remove(_ matched: IOHIDDevice) {
        let index = devices.firstIndex { $0.matched === matched }
        var id: UInt64 = 0
        let read = IORegistryEntryGetRegistryEntryID(IOHIDDeviceGetService(matched), &id)
        let hand = index.map { "\(devices[$0].device.hand)" } ?? "none"
        let idRead = read == KERN_SUCCESS ? "ok" : "failed result=\(SenseHidDevice.hex(read))"
        hidLog.info("sense controller removed hand=\(hand) id_read=\(idRead)")
        guard let index else { return }
        left(devices.remove(at: index).device)
    }
}

/// One controller. `open` may follow a refused one, and nothing follows `close`.
final class SenseHidDevice: SenseDevice {
    private static let longestReport = 128
    /// The length of a tick of `mach_absolute_time`, in which IOKit stamps each report.
    private static let tick = {
        var info = mach_timebase_info_data_t()
        mach_timebase_info(&info)
        return info
    }()

    let hand: SenseHand
    /// Opened for this app alone: no other gets its reports.
    private(set) var exclusive = false
    private let device: IOHIDDevice
    private let reports = DispatchQueue(label: "io.unom.punktfunk.vr-sense-in", qos: .userInteractive)
    private var onReport: (UnsafeRawBufferPointer, Int64, Int64) -> Void = { _, _, _ in }
    /// IOKit writes each report here until the cancel handler has run.
    private var buffer: UnsafeMutablePointer<UInt8>?
    private var sendFailed = false
    /// The last refusal, which the log names once.
    private var refusal = ""

    init(_ device: IOHIDDevice, hand: SenseHand) {
        self.device = device
        self.hand = hand
    }

    /// "Bluetooth", "USB", or what else IOKit says.
    var transport: String {
        IOHIDDeviceGetProperty(device, kIOHIDTransportKey as CFString) as? String ?? "unknown"
    }

    /// Exclusive first: macOS acts on the PS button of a controller it can read, and opens its
    /// games app over the stream. The log names the mode, with IOKit's reason for each refusal:
    /// 0xe00002e2 is the App Sandbox's or Input Monitoring's, 0xe00002c5 another app that has it
    /// alone.
    func open(onReport: @escaping (UnsafeRawBufferPointer, Int64, Int64) -> Void) -> Bool {
        let alone = IOHIDDeviceOpen(device, IOOptionBits(kIOHIDOptionsTypeSeizeDevice))
        exclusive = alone == kIOReturnSuccess
        let who = "hand=\(hand) transport=\(transport)"
        if exclusive {
            hidLog.info("sense controller opened exclusive \(who)")
        } else {
            let shared = IOHIDDeviceOpen(device, IOOptionBits(kIOHIDOptionsTypeNone))
            let codes = "exclusive=\(Self.hex(alone)) shared=\(Self.hex(shared))"
            guard shared == kIOReturnSuccess else {
                guard refusal != codes else { return false }
                refusal = codes
                let monitoring = IOHIDCheckAccess(kIOHIDRequestTypeListenEvent) == kIOHIDAccessTypeGranted
                hidLog.warning("sense controller refused \(who) \(codes) input_monitoring=\(monitoring)")
                return false
            }
            hidLog.info("sense controller opened shared \(who) \(codes)")
        }
        self.onReport = onReport
        let buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: Self.longestReport)
        self.buffer = buffer
        IOHIDDeviceRegisterInputReportWithTimeStampCallback(
            device, buffer, Self.longestReport,
            { ctx, result, _, _, _, report, length, stamp in
                guard let ctx, result == kIOReturnSuccess else { return }
                let arrival = Int64(Psvr2Device.now()), tick = SenseHidDevice.tick
                // A stamp of 0 is none, and reads as 0 ms late.
                let stampNs = stamp == 0 ? arrival
                    : Int64(truncatingIfNeeded: stamp) &* Int64(tick.numer) / Int64(tick.denom)
                Unmanaged<SenseHidDevice>.fromOpaque(ctx).takeUnretainedValue()
                    .onReport(UnsafeRawBufferPointer(start: report, count: length), arrival, arrival &- stampNs)
            }, Unmanaged.passUnretained(self).toOpaque())
        IOHIDDeviceSetDispatchQueue(device, reports)
        IOHIDDeviceActivate(device)
        return true
    }

    func send(_ report: [UInt8]) -> Bool {
        guard let id = report.first else { return false }
        let rc = IOHIDDeviceSetReport(device, kIOHIDReportTypeOutput, CFIndex(id), report, report.count)
        if rc != kIOReturnSuccess, !sendFailed {
            hidLog.warning("sense controller did not take a report hand=\(hand) result=\(Self.hex(rc))")
        }
        sendFailed = rc != kIOReturnSuccess
        return !sendFailed
    }

    func feature(_ id: UInt8) -> [UInt8]? {
        var bytes = [UInt8](repeating: 0, count: 64)
        bytes[0] = id
        var length: CFIndex = bytes.count
        let rc = IOHIDDeviceGetReport(
            device, kIOHIDReportTypeFeature, CFIndex(id), &bytes, &length)
        return rc == kIOReturnSuccess && length == bytes.count ? bytes : nil
    }

    /// The close and the buffer's release wait for the cancel handler: until it runs a report can
    /// still be under way. The handler holds the device, which its callback reaches unretained.
    func close() {
        guard let buffer else { return }
        self.buffer = nil
        IOHIDDeviceSetCancelHandler(device) { [self] in
            IOHIDDeviceClose(
                device, IOOptionBits(exclusive ? kIOHIDOptionsTypeSeizeDevice : kIOHIDOptionsTypeNone))
            buffer.deallocate()
        }
        IOHIDDeviceCancel(device)
    }

    fileprivate static func hex(_ rc: IOReturn) -> String { String(format: "0x%08x", UInt32(bitPattern: rc)) }
}
#endif
