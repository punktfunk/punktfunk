// What the VR code asks of a Sense controller and of the bus it is found on. `SenseHid.swift` is
// both for real. No C ABI here: `tools/psvr2-recorder` compiles the two files without the core.

/// Which controller, as the C structs number them.
enum SenseHand: UInt8, Sendable, CaseIterable {
    case left = 0, right
}

#if os(macOS)
import Foundation

/// One Sense controller on this Mac's HID system. `open` comes from the bus's queue, every later
/// call from a queue this device has to itself.
protocol SenseDevice: AnyObject {
    var hand: SenseHand { get }
    /// Opens it, from other apps too when macOS allows, and hands on each input report, report id
    /// first, with its arrival on `CLOCK_UPTIME_RAW` and how long before that macOS had it, in
    /// nanoseconds. False when macOS refuses; ask again later. `onReport` runs on another queue, and
    /// for one report under way even after `close`.
    func open(onReport: @escaping (UnsafeRawBufferPointer, Int64, Int64) -> Void) -> Bool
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
    /// Drops a device that went without a removal: one that still comes is not passed on.
    func forget(_ device: SenseDevice)
    func stop()
}
#endif
