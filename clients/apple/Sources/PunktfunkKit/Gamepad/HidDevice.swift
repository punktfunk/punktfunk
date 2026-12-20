// Raw HID devices on this Mac: `HidWatch` finds them and `HidDevice` opens one. `Sc2UsbLink`
// (Steam Controllers) and `SenseHidBus` (PS VR2 Sense controllers) are built on both. Which
// products to match, what a report means and what follows a refused open stay with those two.

#if os(macOS)
import Foundation
import IOKit
import IOKit.hid

/// Names each HID device that matches and each one that leaves. It opens nothing. The devices
/// already connected are named before `init` returns, on the thread that calls it, and the others
/// on `queue`: make the watch on `queue` to get every call there. Both callbacks get the IOKit
/// manager's own device object, which serves to read properties and to make a `HidDevice`.
/// A watch dropped without `cancel` traps in IOKit.
final class HidWatch {
    private let manager = IOHIDManagerCreate(kCFAllocatorDefault, IOOptionBits(kIOHIDOptionsTypeNone))
    private let found: (IOHIDDevice) -> Void
    private let left: (IOHIDDevice) -> Void

    init(for matches: [[String: Int]], on queue: DispatchQueue,
         found: @escaping (IOHIDDevice) -> Void, left: @escaping (IOHIDDevice) -> Void) {
        (self.found, self.left) = (found, left)
        IOHIDManagerSetDeviceMatchingMultiple(manager, matches as CFArray)
        let ctx = Unmanaged.passUnretained(self).toOpaque()
        IOHIDManagerRegisterDeviceMatchingCallback(
            manager,
            { ctx, _, _, device in
                guard let ctx else { return }
                Unmanaged<HidWatch>.fromOpaque(ctx).takeUnretainedValue().found(device)
            }, ctx)
        IOHIDManagerRegisterDeviceRemovalCallback(
            manager,
            { ctx, _, _, device in
                guard let ctx else { return }
                Unmanaged<HidWatch>.fromOpaque(ctx).takeUnretainedValue().left(device)
            }, ctx)
        IOHIDManagerSetDispatchQueue(manager, queue)
        IOHIDManagerActivate(manager)
    }

    /// Ends the watch; call it once. A manager on a dispatch queue ends by cancel alone: closing
    /// it or taking it off a run loop crashes. The cancel is asynchronous and the callbacks reach
    /// this object unretained, so it holds itself until IOKit says that none follows.
    func cancel() {
        let held = Unmanaged.passRetained(self)
        IOHIDManagerSetCancelHandler(manager) { held.release() }
        IOHIDManagerCancel(manager)
    }
}

/// One HID device. A refused `open` may be followed by another, and nothing follows `close`.
/// A started device dropped without `close` hands its next report to a freed object.
final class HidDevice {
    /// Made from the matched device's service, so it is this object's alone. The manager activates
    /// its own one, and registering a report callback on an active device traps.
    let device: IOHIDDevice
    private var options = IOOptionBits(kIOHIDOptionsTypeNone)
    private var onReport: (IOReturn, UInt32, UnsafeMutablePointer<UInt8>, CFIndex) -> Void = { _, _, _, _ in }
    /// IOKit writes each report here until the cancel handler has run. The storage of a Swift array
    /// can move.
    private var buffer: UnsafeMutablePointer<UInt8>?

    /// Nil when IOKit makes no device from the service of `matched`.
    init?(_ matched: IOHIDDevice) {
        guard let own = IOHIDDeviceCreate(kCFAllocatorDefault, IOHIDDeviceGetService(matched))
        else { return nil }
        device = own
    }

    /// The IOKit registry entry id, which tells devices with the same product id apart. It comes
    /// from the service, the one thing the manager's object and a `HidDevice` have in common.
    static func registryID(_ device: IOHIDDevice) -> UInt64? {
        let service = IOHIDDeviceGetService(device)
        guard service != MACH_PORT_NULL else { return nil }
        var id: UInt64 = 0
        guard IORegistryEntryGetRegistryEntryID(service, &id) == KERN_SUCCESS else { return nil }
        return id
    }

    static func hex(_ rc: IOReturn) -> String { String(format: "0x%08x", UInt32(bitPattern: rc)) }

    /// Exclusive: no other app gets its reports.
    func open(exclusive: Bool = false) -> IOReturn {
        options = IOOptionBits(exclusive ? kIOHIDOptionsTypeSeizeDevice : kIOHIDOptionsTypeNone)
        return IOHIDDeviceOpen(device, options)
    }

    /// Hands on each input report of the open device, on `queue`: IOKit's result, the report id,
    /// the bytes and their count. The bytes are valid during the call alone. `longest` is the
    /// longest report it can take. One report under way can still come after `close`.
    func start(
        on queue: DispatchQueue, longest: Int,
        onReport: @escaping (IOReturn, UInt32, UnsafeMutablePointer<UInt8>, CFIndex) -> Void
    ) {
        self.onReport = onReport
        let buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: longest)
        buffer.initialize(repeating: 0, count: longest)
        self.buffer = buffer
        IOHIDDeviceRegisterInputReportCallback(
            device, buffer, longest,
            { ctx, result, _, _, id, report, length in
                guard let ctx else { return }
                Unmanaged<HidDevice>.fromOpaque(ctx).takeUnretainedValue()
                    .onReport(result, id, report, length)
            }, Unmanaged.passUnretained(self).toOpaque())
        IOHIDDeviceSetDispatchQueue(device, queue)
        IOHIDDeviceActivate(device)
    }

    /// Sends one output or feature report as it is. `id` is 0 for a device without report ids.
    func send(_ type: IOHIDReportType, id: UInt8, _ report: [UInt8]) -> IOReturn {
        IOHIDDeviceSetReport(device, type, CFIndex(id), report, report.count)
    }

    /// Reads one feature report of up to 64 bytes, as IOKit returns it. Blocks for the device.
    func feature(_ id: UInt8) -> [UInt8]? {
        var bytes = [UInt8](repeating: 0, count: 64)
        bytes[0] = id
        var length: CFIndex = bytes.count
        let rc = IOHIDDeviceGetReport(
            device, kIOHIDReportTypeFeature, CFIndex(id), &bytes, &length)
        return rc == kIOReturnSuccess ? Array(bytes.prefix(length)) : nil
    }

    /// Closes a started device; on any other it does nothing, since cancelling a device that was
    /// never activated traps. The cancel is asynchronous and a report can be under way, so the
    /// close and the buffer's release wait for the cancel handler. The handler holds this object,
    /// which the report callback reaches unretained.
    func close() {
        guard let buffer else { return }
        self.buffer = nil
        IOHIDDeviceSetCancelHandler(device) { [self] in
            IOHIDDeviceClose(device, options)
            buffer.deallocate()
        }
        IOHIDDeviceCancel(device)
    }
}
#endif
