// The Sound switch of a pad session (`HostSound`) with a stand-in output: who gets one, and what
// runs in which order. No audio device opens here.

import Foundation
import PunktfunkCore
import XCTest

@testable import PunktfunkKit

@MainActor
final class HostSoundTests: XCTestCase {
    /// The steps, from the main thread and the switch's own queue.
    private final class Log: @unchecked Sendable {
        private let lock = NSLock()
        private var lines: [String] = []
        func append(_ line: String) { lock.lock(); lines.append(line); lock.unlock() }
        var all: [String] { lock.lock(); defer { lock.unlock() }; return lines }
    }

    /// A switch whose runs log under their number, against a host that takes the ask or whose
    /// session is gone.
    private func make(_ log: Log, reachesHost: Bool = true) throws -> HostSound {
        var runs = 0
        return try XCTUnwrap(HostSound(
            takesAsks: true,
            dropQueued: { log.append("drop") },
            ask: { log.append("ask \($0)"); return reachesHost },
            makePlayer: {
                runs += 1
                let run = runs
                return HostSound.Player(
                    start: { log.append("start \(run)") }, stop: { log.append("stop \(run)") })
            }))
    }

    /// Everything asked of `sound` so far has run, on its queue and then on the main thread.
    private func finish(_ sound: HostSound) {
        sound.settle()
        let main = expectation(description: "the main thread's part ran")
        DispatchQueue.main.async { main.fulfill() }
        wait(for: [main], timeout: 5)
        sound.settle()
    }

    func testOnlyAHostThatTakesTheAskHasASwitch() throws {
        let log = Log()
        XCTAssertNil(HostSound(
            takesAsks: false, dropQueued: {}, ask: { _ in true },
            makePlayer: { HostSound.Player(start: {}, stop: {}) }))
        let sound = try make(log)
        finish(sound)
        XCTAssertFalse(sound.isOn)
        XCTAssertEqual(log.all, [], "off at the start, and nothing asked")
    }

    /// A stream gets no switch: its sound plays without an ask, and the host takes none.
    func testAStreamHasNoSwitch() throws {
        let demo = try XCTUnwrap(punktfunk_demo_host_start(PunktfunkConnection.codecHEVC))
        defer { punktfunk_demo_host_stop(demo) }
        var pin = [UInt8](repeating: 0, count: 32)
        _ = punktfunk_demo_host_fingerprint(demo, &pin)
        let stream = try PunktfunkConnection(
            host: "127.0.0.1", port: punktfunk_demo_host_port(demo), width: 1280, height: 720,
            refreshHz: 60, pinSHA256: Data(pin))
        defer { stream.close() }
        XCTAssertFalse(stream.takesAudioAsks)
        XCTAssertFalse(stream.requestAudio(true))
        XCTAssertNil(HostSound(connection: stream, speakerUID: "", spatialAudio: false))
    }

    /// On clears old sound, asks, then plays. Off releases the output before it tells the host,
    /// and before the next On asks again.
    func testEachChangeRunsInOrder() throws {
        let log = Log()
        let sound = try make(log)
        sound.set(true)
        XCTAssertTrue(sound.isOn)
        sound.set(true)
        finish(sound)
        sound.set(false)
        XCTAssertFalse(sound.isOn)
        sound.set(true)
        finish(sound)
        XCTAssertEqual(log.all, [
            "drop", "ask true", "start 1", "stop 1", "ask false", "drop", "ask true", "start 2",
        ])
    }

    /// An Off that comes before the output started leaves it unstarted.
    func testAnOffBeforeTheStartPlaysNothing() throws {
        let log = Log()
        let sound = try make(log)
        sound.set(true)
        sound.set(false)
        finish(sound)
        XCTAssertFalse(sound.isOn)
        XCTAssertEqual(log.all, ["drop", "ask true", "stop 1", "ask false"])
    }

    /// The switch never claims a sound the host was not asked for.
    func testAnAskThatCannotGoOutTurnsItOff() throws {
        let log = Log()
        let sound = try make(log, reachesHost: false)
        sound.set(true)
        finish(sound)
        XCTAssertFalse(sound.isOn)
        XCTAssertFalse(log.all.contains("start 1"))
    }

    /// The end of the session, as `SessionModel` files the switch: the output is released and the
    /// host told before the connection closes.
    func testTheSessionsEndStopsIt() throws {
        let log = Log()
        let sound = try make(log)
        let resources = SessionResources()
        resources.add(sound, stop: { sound.set(false) }, join: { sound.settle() })
        sound.set(true)
        finish(sound)
        let closed = expectation(description: "closed")
        resources.stop {
            log.append("connection.close")
            closed.fulfill()
        }
        XCTAssertFalse(sound.isOn)
        wait(for: [closed], timeout: 5)
        XCTAssertEqual(log.all, [
            "drop", "ask true", "start 1", "stop 1", "ask false", "connection.close",
        ])
    }
}
