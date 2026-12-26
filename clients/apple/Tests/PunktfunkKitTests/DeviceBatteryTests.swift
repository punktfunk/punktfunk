// What a Mac's power sources say about its own battery.

import IOKit.ps
import XCTest

@testable import PunktfunkKit

@MainActor final class DeviceBatteryTests: XCTestCase {
    private func source(_ change: [String: Any] = [:]) -> [String: Any] {
        [
            kIOPSTypeKey: kIOPSInternalBatteryType, kIOPSIsPresentKey: true,
            kIOPSCurrentCapacityKey: 46, kIOPSMaxCapacityKey: 200,
            kIOPSPowerSourceStateKey: kIOPSBatteryPowerValue,
        ].merging(change) { $1 }
    }

    func testOnlyTheMacsOwnBatteryCounts() {
        XCTAssertEqual(DeviceBattery.charge(of: source()), .init(percent: 23, onPower: false))
        // A full battery on the charger no longer charges, and still is on power.
        let plugged = source([kIOPSPowerSourceStateKey: kIOPSACPowerValue, kIOPSIsChargingKey: false])
        XCTAssertEqual(DeviceBattery.charge(of: plugged), .init(percent: 23, onPower: true))
        XCTAssertNil(DeviceBattery.charge(of: source([kIOPSTypeKey: kIOPSUPSType])))
        XCTAssertNil(DeviceBattery.charge(of: source([kIOPSIsPresentKey: false])))
        XCTAssertNil(DeviceBattery.charge(of: [:]))
    }
}
