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

    private var watch: HidWatch?
    /// By IOKit registry entry id.
    private var devices: [UInt64: SenseHidDevice] = [:]
    private var found: (SenseDevice) -> Void = { _ in }
    private var left: (SenseDevice) -> Void = { _ in }

    func start(on queue: DispatchQueue, found: @escaping (SenseDevice) -> Void,
               left: @escaping (SenseDevice) -> Void) {
        (self.found, self.left) = (found, left)
        watch = HidWatch(
            for: Self.hands.keys.map { [kIOHIDVendorIDKey: Self.vendorSony, kIOHIDProductIDKey: $0] },
            on: queue, found: { [weak self] in self?.add($0) }, left: { [weak self] in self?.remove($0) })
    }

    func stop() {
        (found, left) = ({ _ in }, { _ in })
        devices = [:]
        watch?.cancel()
        watch = nil
    }

    private func add(_ matched: IOHIDDevice) {
        guard watch != nil, let id = HidDevice.registryID(matched), devices[id] == nil,
              let product = IOHIDDeviceGetProperty(matched, kIOHIDProductIDKey as CFString) as? Int,
              let hand = Self.hands[product],
              // GameController publishes devices of its own that mirror a controller's.
              IOHIDDeviceGetProperty(matched, "GCSyntheticDevice" as CFString) as? Bool != true
        else { return }
        guard let own = HidDevice(matched) else {
            hidLog.error("sense controller has no hid device hand=\(hand)")
            return
        }
        let device = SenseHidDevice(own, hand: hand)
        devices[id] = device
        found(device)
    }

    private func remove(_ matched: IOHIDDevice) {
        guard let id = HidDevice.registryID(matched), let device = devices.removeValue(forKey: id)
        else { return }
        left(device)
    }
}

/// One controller, with `HidDevice`'s rules for `open` and `close`.
final class SenseHidDevice: SenseDevice {
    let hand: SenseHand
    /// Opened for this app alone: no other gets its reports.
    private(set) var exclusive = false
    private let hid: HidDevice
    private let reports = DispatchQueue(label: "io.unom.punktfunk.vr-sense-in", qos: .userInteractive)
    private var sendFailed = false
    /// The last refusal, which the log names once.
    private var refusal = ""

    init(_ hid: HidDevice, hand: SenseHand) {
        self.hid = hid
        self.hand = hand
    }

    /// "Bluetooth", "USB", or what else IOKit says.
    var transport: String {
        IOHIDDeviceGetProperty(hid.device, kIOHIDTransportKey as CFString) as? String ?? "unknown"
    }

    /// Exclusive first: macOS acts on the PS button of a controller it can read, and opens its
    /// games app over the stream. The log names the mode, with IOKit's reason for each refusal:
    /// 0xe00002e2 is the App Sandbox's or Input Monitoring's, 0xe00002c5 another app that has it
    /// alone.
    func open(onReport: @escaping (UnsafeRawBufferPointer, Int64) -> Void) -> Bool {
        let alone = hid.open(exclusive: true)
        exclusive = alone == kIOReturnSuccess
        let who = "hand=\(hand) transport=\(transport)"
        if exclusive {
            hidLog.info("sense controller opened exclusive \(who)")
        } else {
            let shared = hid.open()
            let codes = "exclusive=\(HidDevice.hex(alone)) shared=\(HidDevice.hex(shared))"
            guard shared == kIOReturnSuccess else {
                guard refusal != codes else { return false }
                refusal = codes
                let monitoring = IOHIDCheckAccess(kIOHIDRequestTypeListenEvent) == kIOHIDAccessTypeGranted
                hidLog.warning("sense controller refused \(who) \(codes) input_monitoring=\(monitoring)")
                return false
            }
            hidLog.info("sense controller opened shared \(who) \(codes)")
        }
        hid.start(on: reports, longest: 128) { result, _, report, length in
            guard result == kIOReturnSuccess else { return }
            onReport(UnsafeRawBufferPointer(start: report, count: length), Int64(Psvr2Device.now()))
        }
        return true
    }

    func send(_ report: [UInt8]) -> Bool {
        let rc = hid.send(kIOHIDReportTypeOutput, id: report[0], report)
        if rc != kIOReturnSuccess, !sendFailed {
            hidLog.warning("sense controller did not take a report hand=\(hand) result=\(HidDevice.hex(rc))")
        }
        sendFailed = rc != kIOReturnSuccess
        return !sendFailed
    }

    func feature(_ id: UInt8) -> [UInt8]? { hid.feature(id).flatMap { $0.count == 64 ? $0 : nil } }

    func close() { hid.close() }
}
#endif
