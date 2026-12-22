// A VR stream from a real host to a plugged-in PS VR2:
// `PUNKTFUNK_VR_HOST=host[:port] PUNKTFUNK_VR_SECONDS=600 swift test --filter VrStreamHardwareTests`
// streams for that long and prints the session's counts. `PUNKTFUNK_VR_HZ` picks 90 or 120, as
// in the app: without it, 120 where the display offers it. The same guard as `VrPresenterHardwareTests`: only while the Punktfunk app is closed or idle.

#if os(macOS)
import os
import XCTest
@testable import PunktfunkKit

final class VrStreamHardwareTests: XCTestCase {
    func testHardwareStreamsToTheHeadset() throws {
        let env = ProcessInfo.processInfo.environment
        guard let target = env["PUNKTFUNK_VR_HOST"], !target.isEmpty else {
            throw XCTSkip("set PUNKTFUNK_VR_HOST to stream from a VR host to a plugged-in PS VR2")
        }
        let seconds = env["PUNKTFUNK_VR_SECONDS"].flatMap(Double.init) ?? 60
        let parts = target.split(separator: ":", maxSplits: 1)
        let host = String(parts[0]), port = parts.count > 1 ? UInt16(parts[1]) ?? 9777 : 9777
        guard (VrPresenterHardwareTests.appShare() ?? 0) < VrPresenterHardwareTests.idleShare else {
            throw XCTSkip("the Punktfunk app is busy, and a stream may be live: no picture on the headset")
        }

        let codecs = PunktfunkConnection.codecHEVC
            | (MetalWaveletDecoder.supported ? PunktfunkConnection.codecPyroWave : 0)
        let states = OSAllocatedUnfairLock<[VrStreamState]>(initialState: [])
        let session = try XCTUnwrap(VrStreamSession(
            dial: { headset, w, h, rate in
                print("vr: asks for \(RefreshRate.statsLabel(milliHz: rate)) hz")
                return try PunktfunkConnection(
                    host: host, port: port, width: w, height: h,
                    refreshHz: UInt32(RefreshRate.whole(milliHz: Int(rate))), refreshMilliHz: rate,
                    videoCodecs: codecs, vrHeadset: headset)
            },
            onState: { s in states.withLock { $0.append(s) } }))
        session.start()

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
        func ended() -> Bool { states.withLock { $0.contains { if case .ended = $0 { true } else { false } } } }
        let end = Date() + seconds
        while Date() < end, busy.withLock({ $0 }) == nil, !ended() {
            RunLoop.main.run(until: min(end, Date() + 0.25))
        }
        let s = session.stats()
        session.stop()
        done.withLock { $0 = true }
        let stop = Date() + 10
        while !ended(), Date() < stop { RunLoop.main.run(until: Date() + 0.05) }

        if let share = busy.withLock({ $0 }) {
            print(String(format: "vr: CUT SHORT: the Punktfunk app turned busy, %.1f %% of one core", share * 100))
        }
        print("vr: states \(states.withLock { $0 })")
        print("vr: eye \(s.eyeWidth)x\(s.eyeHeight), codec \(s.codec.map { "\($0)" } ?? "-")")
        print("vr: frames \(s.framesReceived), without render pose \(s.framesWithoutRenderPose), held for a generation change \(s.framesHeldForGeneration); poses sent \(s.posesSent)")
        let p = s.present
        print("vr: \(p.refreshes) refreshes, \(p.missedRefreshes) missed, turned \(p.turned), held \(p.held), room only \(p.roomOnly)")
        XCTAssertTrue(states.withLock { $0.contains(.streaming) }, "the stream came up")
        XCTAssertEqual(states.withLock { $0.last }, .ended(.stopped))
    }
}
#endif
