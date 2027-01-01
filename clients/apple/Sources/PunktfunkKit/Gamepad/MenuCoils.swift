// The console's cues on the voice coils and the speaker of a DualSense, on a Mac. The waves are the
// ones every client plays (`coils` and `speaker` in `pf_client_core::haptics`), on the pad's USB
// audio device as in a stream (`PadAudio`). Over Bluetooth the pad has no audio device, and its cues
// stay on the motors, without sound.

#if os(macOS)
import AVFoundation
import PunktfunkCore
import os

private let log = ClientLog(category: "audio")

/// The audio device of the DualSense the menu's motors are on.
///
/// The first cue opens the device and stays on the motors: a device takes longer to start than a
/// cue may be late. It then stays open, silent between cues, until `rest` or `close`. One that
/// does not start, or stops by itself, leaves every cue to the motors for `retry`.
///
/// `play`, `hush`, `rest` and `close` belong to one thread. `@unchecked Sendable`: `engine` is
/// read and written only on `queue`, `state` under its lock.
final class MenuCoils: @unchecked Sendable {
    private enum Phase { case closed, opening, open }
    private struct State {
        var phase = Phase.closed
        /// The pad is set up for the device: its motors at rest, its sound on its speaker.
        var armed = false
        /// Counts the closings, so that an opening that one of them overtook changes nothing.
        var turn = 0
        var retryAt = ContinuousClock.now
    }

    /// The rate `PadAudio.connect` plays at.
    private static let rate = 48_000
    /// As long as the desktop client leaves a pad's audio device alone after a failure.
    private static let retry = Duration.seconds(30)

    private let motors: RumbleRenderer
    private let find: (RumbleRenderer) -> String?
    private let start: (AVAudioEngine, String, CueWave) -> Bool
    private let wave = CueWave()
    private let queue = DispatchQueue(label: "io.unom.punktfunk.menu-coils", qos: .userInitiated)
    private let state = OSAllocatedUnfairLock(initialState: State())
    private var engine: AVAudioEngine?

    /// `motors` holds the pad's reports. `find` names its audio device and `start` starts an engine
    /// on that; tests put their own here.
    init(
        motors: RumbleRenderer,
        find: @escaping (RumbleRenderer) -> String? = MenuCoils.device,
        start: @escaping (AVAudioEngine, String, CueWave) -> Bool = {
            PadAudio.start($0, on: $1, playing: $2)
        }
    ) {
        self.motors = motors
        self.find = find
        self.start = start
    }

    deinit {
        guard let engine else { return }
        engine.stop()
        SessionAudio.retire([engine], on: queue)
    }

    /// Play `samples`, four channels as `samples(_:)` lays them out, in place of a cue still
    /// playing. False leaves the cue to the motors.
    func play(_ samples: @autoclosure () -> [Float]) -> Bool {
        let (phase, opens) = state.withLock { state -> (Phase, Int?) in
            guard state.phase == .closed, .now >= state.retryAt else { return (state.phase, nil) }
            state.phase = .opening
            return (.opening, state.turn)
        }
        if let opens { queue.async { self.open(opens) } }
        guard phase == .open else { return false }
        guard isRunning else {
            log.warning("menu haptics: the DualSense's audio device stopped; cues play on the motors")
            rest()
            state.withLock { $0.retryAt = .now + Self.retry }
            return false
        }
        let arms = state.withLock { state in
            defer { state.armed = true }
            return !state.armed
        }
        if arms {
            // A rumble report mutes the coils. The renderer writes none from here to `rest`.
            motors.setHapticsLive(true)
            motors.enableSpeaker()
        }
        wave.play(samples())
        return true
    }

    /// The device is open and has not stopped by itself. Waits for one still opening.
    var isRunning: Bool { queue.sync { engine?.isRunning == true } }

    /// End the cue still playing.
    func hush() { wave.play([]) }

    /// Give the pad back to the motors and close the device, without waiting for it.
    func rest() {
        hush()
        state.withLock {
            $0.phase = .closed
            $0.armed = false
            $0.turn += 1
        }
        motors.setHapticsLive(false)
        queue.async {
            guard let engine = self.engine else { return }
            self.engine = nil
            engine.stop()
            SessionAudio.retire([engine], on: self.queue)
        }
    }

    /// `rest`, returning once the device is closed: a stream's `PadAudio` opens it next.
    func close() {
        rest()
        queue.sync {}
    }

    /// Runs on `queue`. A pad on Bluetooth has no device, and a pad just plugged in none yet: the
    /// next cue looks again.
    private func open(_ turn: Int) {
        let began = ContinuousClock.now
        let uid = find(motors)
        guard state.withLock({ $0.turn == turn }) else { return }
        guard let uid else { return state.withLock { $0.phase = .closed } }
        let engine = AVAudioEngine()
        let started = start(engine, uid, wave)
        let kept = state.withLock { state in
            guard state.turn == turn else { return false }
            state.phase = started ? .open : .closed
            if !started { state.retryAt = .now + Self.retry }
            return started
        }
        if kept {
            self.engine = engine
            log.info("menu haptics: on the DualSense's voice coils after \(ContinuousClock.now - began)")
        } else {
            engine.stop()
            SessionAudio.retire([engine], on: queue)
        }
    }

    /// The UID of the audio device of the DualSense `motors` drives, by the rule a stream uses.
    static func device(of motors: RumbleRenderer) -> String? {
        guard let location = motors.usbDualSenseLocation() else { return nil }
        return PadAudio.route(
            [0: location], among: AudioDevices.dualSenseOutputs(),
            usbPads: DualSenseHID.usbLocationIDs().count, playing: nil)?.uid
    }

    /// The cue `key` names, for the device's four channels: the speaker pair, then the left and the
    /// right coil.
    static func samples(_ key: String) -> [Float] {
        var heard = [Float](repeating: 0, count: 2 * rate) // one second, which no cue lasts
        var felt = heard
        let frames = max(
            Int(punktfunk_feel_speaker(key, UInt32(rate), &heard, UInt(heard.count))),
            Int(punktfunk_feel_coils(key, UInt32(rate), &felt, UInt(felt.count)))) / 2
        return (0..<min(frames, rate)).flatMap {
            [heard[2 * $0], heard[2 * $0 + 1], felt[2 * $0], felt[2 * $0 + 1]]
        }
    }
}

/// The cue the device plays: the newest one from its start, and silence past its end, which is what
/// brings the coils to rest.
final class CueWave: PadSamples, @unchecked Sendable {
    private var samples: [Float] = []
    private var at = 0
    private let lock = OSAllocatedUnfairLock()

    func play(_ new: [Float]) {
        lock.lock()
        defer { lock.unlock() }
        samples = new
        at = 0
    }

    func read(into out: UnsafeMutablePointer<Float>, count want: Int) {
        lock.lock()
        defer { lock.unlock() }
        let n = min(samples.count - at, want)
        for i in 0..<n { out[i] = samples[at + i] }
        (out + n).update(repeating: 0, count: want - n)
        at += n
    }
}
#endif
