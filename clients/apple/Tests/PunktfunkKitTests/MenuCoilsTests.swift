// The console's cues on a DualSense's voice coils: what each channel gets, when the device opens and
// closes, and who owns the coils. No DualSense is needed: the pad's reports and its device are
// values here, and the engine renders offline. That a real pad moves takes a real pad.

#if os(macOS)
import AVFoundation
import XCTest

@testable import PunktfunkKit

final class MenuCoilsTests: XCTestCase {
    private final class FakePad: ReportRumblePad {
        enum Write: Equatable {
            case rumble(UInt8, UInt8)
            case arm
            case speaker
        }
        var writes: [Write] = []
        let keepaliveSeconds: TimeInterval = 60
        let backendNote = "fake"
        func rumble(low: UInt8, high: UInt8) -> Bool {
            writes.append(.rumble(low, high))
            return true
        }
        func armCoils() { writes.append(.arm) }
        func enableSpeaker() { writes.append(.speaker) }
        func close() {}
    }

    /// A pad and its device. `uid` is nil while the pad has none; `starts` is whether it opens.
    private final class Rig: @unchecked Sendable {
        let pad = FakePad()
        let motors: RumbleRenderer
        var uid: String? = "pad"
        var starts = true
        var opened: [AVAudioEngine] = []
        private(set) lazy var coils = MenuCoils(motors: motors, find: { [unowned self] _ in uid }) {
            [unowned self] engine, _, wave in
            opened.append(engine)
            return starts && offline(engine, playing: wave)
        }

        init() { motors = RumbleRenderer(reportPad: pad) }

        /// Plays a cue as `MenuHaptics` does. Whether the coils took it.
        func cue(_ key: String = "confirm 0 0 1") -> Bool {
            motors.play([])
            coils.hush()
            let played = coils.play(MenuCoils.samples(key))
            if !played { motors.play([MotorStep(at: 0, length: 60, low: 1, high: 0)]) }
            return played
        }

        /// What reached the pad since the last call.
        func written() -> [FakePad.Write] {
            _ = motors.usbDualSenseLocation() // waits for the renderer's queue
            defer { pad.writes = [] }
            return pad.writes
        }
    }

    private static func quad(_ samples: [Float], _ channel: Int) -> [Float] {
        stride(from: channel, to: samples.count, by: 4).map { samples[$0] }
    }

    /// Start `engine` with no device under it.
    private static func offline(_ engine: AVAudioEngine, playing wave: CueWave) -> Bool {
        guard let layout = AVAudioChannelLayout(layoutTag: kAudioChannelLayoutTag_DiscreteInOrder | 4)
        else { return false }
        let format = AVAudioFormat(standardFormatWithSampleRate: 48_000, channelLayout: layout)
        do {
            try engine.enableManualRenderingMode(.offline, format: format, maximumFrameCount: 512)
            guard PadAudio.connect(wave, to: engine) else { return false }
            try engine.start()
            return true
        } catch {
            return false
        }
    }

    /// Waits until the coils take a cue: an opening runs on a queue of its own.
    private func waitForCoils(_ rig: Rig) {
        let end = ContinuousClock.now + .seconds(5)
        while !rig.cue(), .now < end { Thread.sleep(forTimeInterval: 0.01) }
    }

    /// The speaker plays the cue too, and a panned cue is a fifth as strong in the far hand.
    func testACueIsOnTheSpeakerAndTheCoils() {
        let left = MenuCoils.samples("confirm 0 -1 1")
        XCTAssertGreaterThan(left.count, 4 * 480, "a press lasts longer than 10 ms")
        func peak(_ channel: Int) -> Float { Self.quad(left, channel).map(abs).max() ?? 0 }
        XCTAssertGreaterThan(peak(0), 0)
        XCTAssertGreaterThan(peak(1), 0)
        XCTAssertGreaterThan(peak(2), 0.2)
        XCTAssertEqual(peak(3), peak(2) * 0.2, accuracy: 1e-3)
        XCTAssertTrue(MenuCoils.samples("wobble 0 0 1").isEmpty)
    }

    private func read(_ wave: CueWave, _ count: Int) -> [Float] {
        var out = [Float](repeating: -1, count: count)
        wave.read(into: &out, count: count)
        return out
    }

    /// A cue plays at once and whole, however short it is, then silence. A newer one replaces it.
    func testTheNewestCuePlaysToItsEndThenSilence() {
        let wave = CueWave()
        XCTAssertEqual(read(wave, 4), [0, 0, 0, 0])
        wave.play([1, 2, 3, 4, 5, 6, 7, 8])
        XCTAssertEqual(read(wave, 4), [1, 2, 3, 4])
        wave.play([9, 10, 11, 12])
        XCTAssertEqual(read(wave, 8), [9, 10, 11, 12, 0, 0, 0, 0])
        XCTAssertEqual(read(wave, 4), [0, 0, 0, 0])
        wave.play([1, 2, 3, 4])
        wave.play([])
        XCTAssertEqual(read(wave, 4), [0, 0, 0, 0])
    }

    /// The motors play the first cue. The next one stops them, takes the coils over and reaches the
    /// device's third and fourth channel; from then on no rumble report mutes the coils.
    func testTheFirstCueIsTheMotorsAndTheNextTheCoils() throws {
        let rig = Rig()
        XCTAssertFalse(rig.cue(), "the device is not open yet")
        XCTAssertEqual(rig.written(), [.rumble(255, 0)])
        waitForCoils(rig)
        XCTAssertEqual(rig.written().suffix(3), [.rumble(0, 0), .arm, .speaker])
        XCTAssertTrue(rig.cue("back 0 0 1"))
        XCTAssertEqual(rig.written(), [])

        XCTAssertEqual(rig.opened.count, 1)
        let engine = rig.opened[0]
        let out = try XCTUnwrap(
            AVAudioPCMBuffer(pcmFormat: engine.manualRenderingFormat, frameCapacity: 512))
        XCTAssertEqual(try engine.renderOffline(512, to: out), .success)
        let data = try XCTUnwrap(out.floatChannelData)
        let want = MenuCoils.samples("back 0 0 1")
        for channel in 0..<4 {
            let got = Array(UnsafeBufferPointer(start: data[channel], count: 512))
            XCTAssertEqual(got, Array(Self.quad(want, channel).prefix(512)), "channel \(channel)")
        }
        rig.coils.close()
        rig.motors.stop()
    }

    /// `close` returns with the device closed, also while it was still opening, and gives the pad
    /// back to the motors. The next cue starts over on them.
    func testCloseLeavesNothingOpen() {
        let rig = Rig()
        waitForCoils(rig)
        rig.coils.close()
        XCTAssertEqual(rig.opened.map(\.isRunning), [false])
        _ = rig.written()
        XCTAssertFalse(rig.cue(), "a pause starts over")
        rig.coils.close()
        XCTAssertFalse(rig.opened.contains(where: \.isRunning))
        XCTAssertEqual(rig.written(), [.rumble(255, 0)], "the coils were given back")
        rig.motors.stop()
    }

    /// A pad on Bluetooth has no device and one just plugged in none yet: every cue is the motors',
    /// and each looks again.
    func testAPadWithNoDeviceStaysOnTheMotors() {
        let rig = Rig()
        rig.uid = nil
        for _ in 0..<3 {
            XCTAssertFalse(rig.cue())
            XCTAssertFalse(rig.coils.isRunning)
        }
        XCTAssertEqual(rig.opened.count, 0)
        rig.uid = "pad"
        waitForCoils(rig)
        rig.coils.close()
        rig.motors.stop()
    }

    /// A device that refuses to start is tried once, not on every cue, and a rest does not change
    /// that. One that stops by itself is left alone the same way.
    func testADeviceThatFailsIsLeftAlone() {
        let refusing = Rig()
        refusing.starts = false
        for _ in 0..<3 {
            XCTAssertFalse(refusing.cue())
            XCTAssertFalse(refusing.coils.isRunning)
        }
        refusing.coils.rest()
        XCTAssertFalse(refusing.cue())
        refusing.coils.close()
        XCTAssertEqual(refusing.opened.count, 1)
        XCTAssertFalse(refusing.written().contains(.arm))
        refusing.motors.stop()

        let stopping = Rig()
        waitForCoils(stopping)
        stopping.opened[0].stop()
        _ = stopping.written()
        for _ in 0..<3 {
            XCTAssertFalse(stopping.cue())
            XCTAssertFalse(stopping.coils.isRunning)
        }
        XCTAssertEqual(stopping.opened.count, 1)
        XCTAssertEqual(stopping.written().first, .rumble(255, 0), "the motors have the pad again")
        stopping.coils.close()
        stopping.motors.stop()
    }
}
#endif
