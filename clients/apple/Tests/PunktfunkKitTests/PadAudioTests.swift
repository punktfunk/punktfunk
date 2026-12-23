// A game's DualSense sound on the pad itself: which device it plays on, when that opens and closes,
// what reaches which channel, and who owns the coils. No DualSense is needed: the pad and its audio
// device are values here. That a real pad moves and sounds takes a real pad.

#if os(macOS)
import AVFoundation
import PunktfunkCore
import XCTest

@testable import PunktfunkKit

final class PadAudioTests: XCTestCase {
    private let speaker = UInt8(PUNKTFUNK_PAD_AUDIO_CAP_SPEAKER)
    private let haptics = UInt8(PUNKTFUNK_PAD_AUDIO_CAP_HAPTICS)

    // MARK: - Which device

    /// Sony's ids and four outputs, never a name. A pad's microphone is a device of its own with
    /// no output, and a headset of the same maker carries another product id.
    func testOnlyADualSensesFourOutputsCount() {
        let rows: [(model: String, outputs: Int, isPad: Bool)] = [
            ("DualSense Wireless Controller:054C:0CE6", 4, true),
            ("DualSense Edge Wireless Controller:054C:0DF2", 4, true),
            ("anything:054c:0ce6", 4, true),
            ("DualSense Wireless Controller:054C:0CE6", 2, false),
            ("DualSense Wireless Controller:054C:0CE6", 0, false),
            ("PS VR2 Audio:054C:0CDE", 4, false),
            ("Scarlett 4i4 USB:1235:8212", 4, false),
            ("DualSense Wireless Controller", 4, false),
            ("", 4, false),
        ]
        for row in rows {
            XCTAssertEqual(
                AudioDevices.isDualSense(modelUID: row.model, outputs: row.outputs), row.isPad, "\(row)")
        }
    }

    func testAPadPlaysOnItsOwnDevice() {
        typealias Route = PadAudio.Route
        let front = "AppleUSBAudioEngine:Sony:DualSense:8200000:1", back = "AppleUSBAudioEngine:Sony:DualSense:14100000:1"
        let serial = "AppleUSBAudioEngine:Sony:DualSense:AB12CD:1"
        let rows: [(
            what: String, attached: [UInt8: UInt32], outputs: [String], usbPads: Int, playing: Route?,
            want: Route?
        )] = [
            ("no pad", [:], [], 0, nil, nil),
            ("the audio device is not there yet", [0: 0x820_0000], [], 1, nil, nil),
            ("one pad, one device", [2: 0x820_0000], [front], 1, nil, Route(pad: 2, uid: front)),
            ("a serial in the UID, one pad", [0: 0x820_0000], [serial], 1, nil, Route(pad: 0, uid: serial)),
            ("two pads, each its own: the lowest", [1: 0x820_0000, 0: 0x1410_0000], [front, back], 2, nil,
             Route(pad: 0, uid: back)),
            ("the one that plays keeps playing", [1: 0x820_0000, 0: 0x1410_0000], [front, back], 2,
             Route(pad: 1, uid: front), Route(pad: 1, uid: front)),
            ("two pads nobody can tell apart", [0: 0x820_0000, 1: 0x1410_0000], [serial, serial + "x"], 2, nil,
             nil),
            ("the only device may be another side's pad's", [0: 0x820_0000], [serial], 2, nil, nil),
            ("the second pad's device came first", [0: 0x820_0000, 1: 0x1410_0000], [back], 2, nil,
             Route(pad: 1, uid: back)),
        ]
        for row in rows {
            XCTAssertEqual(
                PadAudio.route(
                    row.attached, among: row.outputs, usbPads: row.usbPads, playing: row.playing),
                row.want, row.what)
        }
    }

    // MARK: - Open and close

    func testItOpensAndClosesWithTheDevice() {
        let a = PadAudio.Route(pad: 0, uid: "a"), b = PadAudio.Route(pad: 0, uid: "b")
        let rows: [(
            what: String, playing: PadAudio.Route?, running: Bool, want: PadAudio.Route?,
            resting: PadAudio.Route?, change: PadAudio.Change
        )] = [
            ("no such pad", nil, false, nil, nil, .none),
            ("plugged in", nil, false, a, nil, .open),
            ("some other device came or went", a, true, a, nil, .none),
            ("its engine stopped", a, false, a, nil, .rest(a)),
            ("the stopped engine's own report", nil, false, a, a, .none),
            ("unplugged", a, true, nil, nil, .open),
            ("unplugged, engine already stopped", a, false, nil, nil, .open),
            ("in another port", a, true, b, nil, .open),
            ("another device while one rests", nil, false, b, a, .open),
        ]
        for row in rows {
            XCTAssertEqual(
                PadAudio.change(
                    playing: row.playing, running: row.running, want: row.want, resting: row.resting),
                row.change, row.what)
        }
    }

    /// A Mac whose pads are not DualSenses on USB: no engine, no thread and no HAL listener, even
    /// toward a host that would send.
    func testAMacWithoutADualSenseOpensNothing() throws {
        let host = try XCTUnwrap(DemoHost(titles: [:]))
        defer { host.stop() }
        let connection = try demoConnection(host)
        defer { connection.close() }
        let audio = PadAudio(connection: connection, hostSends: true)
        audio.update([:])
        XCTAssertTrue(audio.isIdle, "no controller")
        audio.update([0: RumbleRenderer()])
        XCTAssertTrue(audio.isIdle, "a controller that is no DualSense on USB")
        audio.stop()
        audio.update([0: RumbleRenderer()])
        XCTAssertTrue(audio.isIdle, "after stop")
    }

    /// `close()` waits for a pull in flight, at most its timeout, and the pull then ends the loop.
    func testCloseDuringAPullReturnsWithinItsTimeout() throws {
        let host = try XCTUnwrap(DemoHost(titles: [:]))
        defer { host.stop() }
        let connection = try demoConnection(host)
        let pulling = expectation(description: "the first pull began")
        let ended = expectation(description: "the loop ended by itself")
        let thread = Thread {
            pulling.fulfill()
            PadAudio.pull(
                until: StopFlag(), into: PadRing(), kinds: { 3 }, silenced: { false }, declare: { _ in },
                hapticsLive: { _ in },
                next: { kinds, play in
                    try connection.withNextPadPcm(pad: 0, kinds: kinds, timeoutMs: 100) { play($0.samples) }
                })
            ended.fulfill()
        }
        thread.start()
        wait(for: [pulling], timeout: 5)
        Thread.sleep(forTimeInterval: 0.05)
        let start = ContinuousClock.now
        connection.close()
        // The pull's 100 ms, and what the core takes to end a session.
        XCTAssertLessThan(ContinuousClock.now - start, .seconds(1))
        wait(for: [ended], timeout: 1)
    }

    private func demoConnection(_ host: DemoHost) throws -> PunktfunkConnection {
        try PunktfunkConnection(
            host: "127.0.0.1", port: host.port, width: 1280, height: 720, refreshHz: 60,
            pinSHA256: host.fingerprint, videoCodecs: PunktfunkConnection.codecH264)
    }

    // MARK: - The pull loop

    /// Runs the loop over scripted pulls. `silencedAt` are the pulls another window owns the pads
    /// for, `rumbleOffAt` those with controller rumble off.
    private func run(
        _ arriving: [Bool], silencedAt: Set<Int> = [], rumbleOffAt: Set<Int> = []
    ) -> (declared: [UInt8], live: [Bool], written: Int) {
        var declared: [UInt8] = [], live: [Bool] = []
        var turn = 0
        let ring = PadRing()
        PadAudio.pull(
            until: StopFlag(), into: ring,
            kinds: { PadAudio.kinds(rumbleOff: rumbleOffAt.contains(turn)) },
            silenced: { silencedAt.contains(turn) }, declare: { declared.append($0) },
            hapticsLive: { live.append($0) },
            next: { _, play in
                guard turn < arriving.count else { throw PunktfunkClientError.closed }
                defer { turn += 1 }
                [Float](repeating: 0.5, count: 240 * PadRing.channels).withUnsafeBufferPointer(play)
                return arriving[turn]
            })
        return (declared, live, ring.buffered / (240 * PadRing.channels))
    }

    /// The host hears both kinds before the first pull. Rumble gives the coils up while haptics
    /// arrive and gets them back after, once each.
    func testTheLoopDeclaresOnceAndHandsTheCoilsOver() {
        let r = run([false, true, true, false, true])
        XCTAssertEqual(r.declared, [speaker | haptics])
        XCTAssertEqual(r.live, [true, false, true])
        XCTAssertEqual(r.written, 5)
    }

    /// Controller rumble off in Settings is no vibration by any path: haptics are taken back
    /// from the host mid-stream, and the pad's speaker plays on.
    func testRumbleOffTakesHapticsBack() {
        XCTAssertEqual(run([false, false, false], rumbleOffAt: [1]).declared,
                       [speaker | haptics, speaker, speaker | haptics])
    }

    /// While another window owns the pads the stream is pulled and dropped, and rumble keeps the
    /// coils.
    func testASilencedSessionPlaysNothingAndClaimsNoCoils() {
        let r = run([true, true, true], silencedAt: [1, 2])
        XCTAssertEqual(r.declared, [speaker | haptics], "still declared: a restart is limited")
        XCTAssertEqual(r.live, [true, false])
        XCTAssertEqual(r.written, 1)
    }

    // MARK: - What reaches the device

    /// Speaker, speaker, left coil, right coil, untouched and in that order, through the engine's
    /// real graph.
    func testTheFourChannelsReachTheOutputInOrder() throws {
        let engine = AVAudioEngine()
        let layout = try XCTUnwrap(
            AVAudioChannelLayout(layoutTag: kAudioChannelLayoutTag_DiscreteInOrder | 4))
        try engine.enableManualRenderingMode(
            .offline, format: AVAudioFormat(standardFormatWithSampleRate: 48_000, channelLayout: layout),
            maximumFrameCount: 512)
        let ring = PadRing()
        let levels: [Float] = [0.1, 0.2, 0.3, 0.4]
        (0..<2_048).flatMap { _ in levels }.withUnsafeBufferPointer(ring.write)
        XCTAssertTrue(PadAudio.connect(ring, to: engine))
        try engine.start()
        defer { engine.stop() }
        let out = try XCTUnwrap(
            AVAudioPCMBuffer(pcmFormat: engine.manualRenderingFormat, frameCapacity: 512))
        XCTAssertEqual(try engine.renderOffline(512, to: out), .success)
        XCTAssertEqual(out.format.channelCount, 4)
        let data = try XCTUnwrap(out.floatChannelData)
        for (channel, level) in levels.enumerated() {
            XCTAssertEqual(data[channel][511], level, accuracy: 1e-6, "channel \(channel)")
        }
    }

    private func read(_ ring: PadRing, frames: Int) -> [Float] {
        var out = [Float](repeating: -1, count: frames * PadRing.channels)
        ring.read(into: &out, count: out.count)
        return out
    }

    private func write(_ ring: PadRing, frames: Int, from first: Int = 0) {
        (first..<first + frames).flatMap { f in (0..<PadRing.channels).map { Float(f * 10 + $0) } }
            .withUnsafeBufferPointer(ring.write)
    }

    /// Three periods deep before it plays, silence past its end, and the same depth for the next
    /// sound: a sound that ended says nothing about the link.
    func testTheBufferKeepsItsDepthFromSoundToSound() {
        let ring = PadRing()
        for sound in 0..<4 {
            write(ring, frames: 512)
            XCTAssertEqual(read(ring, frames: 256), [Float](repeating: 0, count: 1_024), "sound \(sound)")
            write(ring, frames: 256, from: 512)
            for block in 0..<3 {
                XCTAssertEqual(read(ring, frames: 256).first, Float(block * 2_560), "sound \(sound)")
            }
            XCTAssertEqual(read(ring, frames: 256), [Float](repeating: 0, count: 1_024), "sound \(sound)")
        }
    }

    /// A burst is cut to four periods from its old end, and always by whole frames: a frame cut
    /// in the middle would put speaker sound on the coils.
    func testABurstIsCutByWholeFrames() {
        let ring = PadRing()
        write(ring, frames: 5_000)
        XCTAssertEqual(read(ring, frames: 256).prefix(4), [39_760, 39_761, 39_762, 39_763])
        XCTAssertEqual(ring.buffered, 3 * 256 * PadRing.channels)
        // Past the buffer's own end too: the device took nothing for a while.
        for k in 0..<40 { write(ring, frames: 480, from: 5_000 + k * 480) }
        XCTAssertEqual(read(ring, frames: 256).first?.truncatingRemainder(dividingBy: 10), 0)
    }

    // MARK: - The coils

    private final class FakePad: ReportRumblePad {
        enum Write: Equatable {
            case rumble(UInt8, UInt8)
            case arm
        }
        var writes: [Write] = []
        let keepaliveSeconds: TimeInterval = 60
        let backendNote = "fake"
        func rumble(low: UInt8, high: UInt8) -> Bool {
            writes.append(.rumble(low, high))
            return true
        }
        func armCoils() { writes.append(.arm) }
        func close() {}
    }

    /// A rumble report mutes the coils, a stop included. So while haptics arrive nothing is
    /// written but the hand-over itself, and the level the host still asks for returns after.
    func testRumbleStaysOffThePadWhileHapticsPlay() {
        let pad = FakePad()
        let renderer = RumbleRenderer(reportPad: pad)
        func writes(_ step: () -> Void) -> [FakePad.Write] {
            step()
            _ = renderer.usbDualSenseLocation() // waits for the renderer's queue
            defer { pad.writes = [] }
            return pad.writes
        }
        XCTAssertEqual(writes { renderer.apply(low: 0x8000, high: 0) }, [.rumble(0x80, 0)])
        XCTAssertEqual(writes { renderer.setHapticsLive(true) }, [.arm])
        XCTAssertEqual(writes { renderer.apply(low: 0, high: 0) }, [], "a stop")
        XCTAssertEqual(writes { renderer.apply(low: 0x4000, high: 0x2000) }, [], "a level")
        XCTAssertEqual(writes { renderer.setHapticsLive(false) }, [.rumble(0x40, 0x20)])

        XCTAssertEqual(writes { renderer.apply(low: 0, high: 0) }, [.rumble(0, 0)])
        XCTAssertEqual(writes { renderer.setHapticsLive(true) }, [.arm])
        XCTAssertEqual(writes { renderer.setHapticsLive(false) }, [], "at rest nothing mutes them")
        renderer.stop()
    }
}
#endif
