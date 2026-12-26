// The charge of the device this app runs on, for the statistics overlay: a phone's, a tablet's or
// a headset's own battery, or a MacBook's. An Apple TV and a desktop Mac have none.

import Foundation
#if os(macOS)
import IOKit.ps
#elseif os(iOS) || os(visionOS)
import UIKit
#endif

@MainActor public enum DeviceBattery {
    /// `onPower`: external power feeds the device, also when it is full.
    public struct Charge: Sendable, Equatable {
        public let percent: Int
        public let onPower: Bool
    }

    /// A charge that lasts an hour falls by less than one percent in it.
    private static let readEvery: TimeInterval = 30
    private static var last: (at: TimeInterval, charge: Charge?)?

    /// The charge, at most `readEvery` old, so a caller may ask every second. nil = no battery, or
    /// a level the system does not know.
    public static func charge() -> Charge? {
        let now = ProcessInfo.processInfo.systemUptime
        if let last, now - last.at < readEvery { return last.charge }
        let charge = read()
        last = (now, charge)
        return charge
    }

    private static func read() -> Charge? {
        #if os(macOS)
        guard let info = IOPSCopyPowerSourcesInfo()?.takeRetainedValue(),
              let sources = IOPSCopyPowerSourcesList(info)?.takeRetainedValue() as? [CFTypeRef]
        else { return nil }
        return sources.lazy.compactMap {
            IOPSGetPowerSourceDescription(info, $0)?.takeUnretainedValue() as? [String: Any]
        }.compactMap(charge(of:)).first
        #elseif os(iOS) || os(visionOS)
        let device = UIDevice.current
        device.isBatteryMonitoringEnabled = true
        guard device.batteryLevel >= 0 else { return nil } // -1 is a level the system does not know
        return Charge(
            percent: Int((device.batteryLevel * 100).rounded()),
            onPower: device.batteryState != .unplugged)
        #else
        return nil
        #endif
    }

    #if os(macOS)
    /// The charge in one of IOKit's power sources, nil for a UPS or an empty battery bay.
    static func charge(of source: [String: Any]) -> Charge? {
        guard source[kIOPSTypeKey] as? String == kIOPSInternalBatteryType,
              source[kIOPSIsPresentKey] as? Bool != false,
              let level = source[kIOPSCurrentCapacityKey] as? Int,
              let full = source[kIOPSMaxCapacityKey] as? Int, full > 0
        else { return nil }
        return Charge(
            percent: Int((Double(level) * 100 / Double(full)).rounded()),
            onPower: source[kIOPSPowerSourceStateKey] as? String != kIOPSBatteryPowerValue)
    }
    #endif
}
