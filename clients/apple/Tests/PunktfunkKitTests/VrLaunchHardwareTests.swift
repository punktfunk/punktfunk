// The Mac app's Start in VR on real hardware:
// `PUNKTFUNK_VR_HOST=host[:port] PUNKTFUNK_VR_SECONDS=60 swift test --filter VrLaunchHardwareTests`
// waits until the app's headset watch sees a PS VR2, prints whether a host on the network
// advertises VR, then runs the stream through `VrStreamDriver` with the app's dial and window, and
// prints the states, the overlay lines and the end's message. With only part of the headset up the
// stream waits for the rest within the same seconds. `PUNKTFUNK_VR_HZ` picks 90 or 120, as in the
// app. The guard of
// `VrPresenterHardwareTests` applies: only while the Punktfunk app is closed or idle.

#if os(macOS)
import os
import XCTest
@testable import PunktfunkKit

@MainActor
final class VrLaunchHardwareTests: XCTestCase {
    func testHardwareStartsInVrLikeTheApp() throws {
        let env = ProcessInfo.processInfo.environment
        guard let target = env["PUNKTFUNK_VR_HOST"], !target.isEmpty else {
            throw XCTSkip("set PUNKTFUNK_VR_HOST to start a VR stream the way the app does")
        }
        let seconds = env["PUNKTFUNK_VR_SECONDS"].flatMap(Double.init) ?? 60
        let parts = target.split(separator: ":", maxSplits: 1)
        let host = StoredHost(
            name: String(parts[0]), address: String(parts[0]),
            port: parts.count > 1 ? UInt16(parts[1]) ?? 9777 : 9777)
        guard (VrPresenterHardwareTests.appShare() ?? 0) < VrPresenterHardwareTests.idleShare else {
            throw XCTSkip("the Punktfunk app is busy, and a stream may be live: no picture on the headset")
        }

        // Defaults of its own: a headset remembered from an earlier run would hide a blind watch.
        let suite = "vr-launch-hardware-tests"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defaults.removePersistentDomain(forName: suite)
        defer { defaults.removePersistentDomain(forName: suite) }
        let driver = VrStreamDriver(access: VrUsbAccess.current, watches: true, defaults: defaults)
        spin(5) { driver.canStart }
        print("vr: USB access \(VrUsbAccess.current), headset seen \(driver.canStart), display \(VrDisplay.place())")
        XCTAssertTrue(driver.canStart, "the watch saw a headset")

        let discovery = HostDiscovery()
        discovery.start()
        spin(3) { false }
        print("vr: adverts \(discovery.hosts.map { "\($0.name) vr=\($0.offersVr)" })")
        discovery.stop()

        let busy = OSAllocatedUnfairLock<Double?>(initialState: nil)
        let done = OSAllocatedUnfairLock(initialState: false)
        Thread {
            while !done.withLock({ $0 }) {
                if let share = VrPresenterHardwareTests.appShare(), share >= VrPresenterHardwareTests.idleShare {
                    busy.withLock { $0 = share }
                }
                Thread.sleep(forTimeInterval: VrPresenterHardwareTests.recheckS - VrPresenterHardwareTests.sampleS)
            }
        }.start()
        defer { done.withLock { $0 = true } }

        var streamed = false
        XCTAssertTrue(driver.start(hostID: host.id, hostName: host.displayName, tier: .normal, coreLines: { _ in [] }) {
            VrStreamSession(dial: { headset, w, h, rate in
                try VrDial.connect(
                    host: host, settings: EffectiveSettings(), headset: headset,
                    width: w, height: h, refreshMilliHz: rate, identity: nil, pq: nil)
            }, onState: $0)
        })
        let end = Date() + seconds
        var printed = Date()
        while Date() < end, busy.withLock({ $0 }) == nil, driver.live != nil {
            if driver.status.state == .streaming { streamed = true }
            if Date() > printed + 5 {
                printed = Date()
                print("vr: \(driver.status.state) \(driver.status.lines.map(\.text).joined(separator: " · "))")
            }
            spin(0.25) { false }
        }
        driver.stop()
        spin(10) { driver.live == nil }
        if let share = busy.withLock({ $0 }) {
            print(String(format: "vr: CUT SHORT: the Punktfunk app turned busy, %.1f %% of one core", share * 100))
        }
        print("vr: ended, message \(driver.status.endMessage ?? "none")")
        XCTAssertTrue(streamed, "the stream came up")
    }

    /// Spins the main run loop, which the session's main-thread steps need, until `condition`
    /// holds or `seconds` pass.
    private func spin(_ seconds: TimeInterval, until condition: () -> Bool) {
        let end = Date() + seconds
        while !condition(), Date() < end { RunLoop.main.run(until: Date() + 0.02) }
    }
}
#endif
