// A game's DualSense sound on the DualSense in hand. On USB the pad is an audio device with four
// output channels: its speaker on 0/1, its two voice coils on 2/3. Core decodes and mixes what the
// host sends (`PunktfunkConnection.withNextPadPcm`); this file finds the device, plays on it and
// tells the host which pad plays.
//
// Mac only: no other Apple platform gives an app the pad's audio device, and over Bluetooth the
// pad has none.

#if os(macOS)
import AVFoundation
import CoreAudio
import Foundation
import PunktfunkCore
import PunktfunkShared
import os

private let log = ClientLog(category: "audio")

/// Follows the forwarded DualSenses and plays on one of them. Until a DualSense is attached by USB
/// there is no engine, no thread and no HAL listener.
///
/// The host hears of a pad only once its device plays, and hears 0 when it stops, so rumble covers
/// every moment in between.
///
/// `@unchecked Sendable`: all state below `queue` is read and written only inside its closures.
final class PadAudio: @unchecked Sendable {
    /// The wire pad that plays, and its audio device's UID.
    struct Route: Equatable {
        let pad: UInt8
        let uid: String
    }

    private let connection: PunktfunkConnection
    /// A host that can't send pad sound leaves every DualSense on rumble, and nothing opens.
    private let hostSends: Bool
    /// Another window's session owns the pads: sound is pulled and dropped. The host keeps its
    /// stream, since it limits how often one may start again.
    private let silenced = OSAllocatedUnfairLock(initialState: false)
    private let queue = DispatchQueue(label: "io.unom.punktfunk.pad-audio", qos: .userInitiated)
    private var pads: [UInt8: RumbleRenderer] = [:]
    private var player: PadPlayer?
    private var watcher: AudioDeviceWatcher?
    private var stopped = false
    /// A device that did not start, or stopped by itself, is left alone until its retry: after 1 s,
    /// doubling to 8 s until the pads change. An engine reports its own stop, so reopening at once
    /// could go round forever.
    private var resting: Route?
    private var retryDelay: TimeInterval = 1

    init(connection: PunktfunkConnection, hostSends: Bool) {
        self.connection = connection
        self.hostSends = hostSends
    }

    deinit { player?.abandon() }

    /// The renderers of the forwarded pads, by wire pad.
    func update(_ pads: [UInt8: RumbleRenderer]) {
        queue.async {
            self.pads = pads
            self.resting = nil
            self.retryDelay = 1
            self.refresh()
        }
    }

    func setSilenced(_ on: Bool) {
        silenced.withLock { $0 = on }
    }

    /// Stop playing for good. Waits for the pull in flight, so call it off the main actor and
    /// before `connection.close()`.
    func stop() {
        queue.sync {
            stopped = true
            pads = [:]
            watch(false)
            play(nil)
        }
    }

    /// Nothing is open or listening.
    var isIdle: Bool { queue.sync { player == nil && watcher == nil } }

    // MARK: - On `queue`

    /// Bring what plays in line with the pads and devices there are. Idempotent, so every event
    /// that may have changed either one ends up here.
    private func refresh() {
        guard !stopped else { return }
        let attached = hostSends ? pads.compactMapValues { $0.usbDualSenseLocation() } : [:]
        watch(!attached.isEmpty)
        let want = attached.isEmpty ? nil : Self.route(
            attached, among: AudioDevices.dualSenseOutputs(),
            usbPads: DualSenseHID.usbLocationIDs().count, playing: player?.route)
        switch Self.change(
            playing: player?.route, running: player?.isRunning ?? false, want: want, resting: resting)
        {
        case .none: break
        case .open: play(want)
        case .rest(let route):
            play(nil)
            rest(route)
        }
    }

    /// Close what plays, open `want`, and take the word back for a pad that no longer plays.
    private func play(_ want: Route?) {
        let left = player?.route.pad
        if let player {
            player.close()
            SessionAudio.retire([player.engine], on: queue)
        }
        player = nil
        if let want, let renderer = pads[want.pad] {
            let engine = AVAudioEngine()
            player = PadPlayer(
                want, on: engine, connection: connection, renderer: renderer, silenced: silenced)
            if player == nil {
                SessionAudio.retire([engine], on: queue)
                rest(want)
            }
        }
        if let left, left != player?.route.pad { connection.setPadAudioCaps(pad: left, caps: 0) }
    }

    private func rest(_ route: Route) {
        resting = route
        queue.asyncAfter(deadline: .now() + retryDelay) { [weak self] in
            self?.resting = nil
            self?.refresh()
        }
        retryDelay = min(retryDelay * 2, 8)
    }

    /// Hear of audio devices that come and go, and of an engine that stopped over one, while a
    /// DualSense is there to need it: its audio device appears after the pad does.
    private func watch(_ on: Bool) {
        guard on != (watcher != nil) else { return }
        watcher?.stop()
        watcher = on
            ? AudioDeviceWatcher(isOurs: { _ in true }) { [weak self] _, _ in
                guard let self else { return }
                self.queue.async { self.refresh() }
            } : nil
        watcher?.start()
    }

    // MARK: - Decisions

    /// Which pad plays, and on what: `attached` is each wire pad's USB location, `outputs` the
    /// audio devices that are DualSenses. One pad plays: the one that already does, else the
    /// lowest. With `usbPads` DualSenses on the Mac, forwarded or not, a pad's device is the one
    /// whose UID names its location. A pad with a serial number has that there instead, so then
    /// only a single pad with a single device is certain.
    static func route(
        _ attached: [UInt8: UInt32], among outputs: [String], usbPads: Int, playing: Route?
    ) -> Route? {
        let routes = attached.sorted { $0.key < $1.key }.compactMap { pad, location -> Route? in
            let named = outputs.first { uid in
                uid.split(separator: ":").contains { UInt32($0, radix: 16) == location }
            }
            let only = outputs.count == 1 && usbPads == 1 ? outputs.first : nil
            return (named ?? only).map { Route(pad: pad, uid: $0) }
        }
        return routes.first { $0 == playing } ?? routes.first
    }

    enum Change: Equatable {
        case none
        /// Close what plays and open the wanted route, if there is one.
        case open
        /// Close it, and leave it alone until its retry.
        case rest(Route)
    }

    /// What to do about the wanted route: the pad or its device may be another one than what
    /// plays, or the engine may have stopped.
    static func change(playing: Route?, running: Bool, want: Route?, resting: Route?) -> Change {
        if let want, want == resting { return .none }
        if let playing, playing == want { return running ? .none : .rest(playing) }
        return playing == want ? .none : .open
    }

    /// The sound asked of the host. Controller rumble switched off in Settings is no vibration at
    /// all, so haptics go with it.
    static func kinds(rumbleOff: Bool) -> UInt8 {
        UInt8(PUNKTFUNK_PAD_AUDIO_CAP_SPEAKER)
            | (rumbleOff ? 0 : UInt8(PUNKTFUNK_PAD_AUDIO_CAP_HAPTICS))
    }

    // MARK: - Playing

    /// The pull loop of one open device, until `stop` or the session's end. The host learns the
    /// kinds from here, before the first pull and on every change. `hapticsLive` hears each change
    /// of who owns the coils; a silenced session never claims them.
    static func pull(
        until stop: StopFlag, into ring: PadRing, kinds: () -> UInt8, silenced: () -> Bool,
        declare: (UInt8) -> Void, hapticsLive: (Bool) -> Void,
        next: (_ kinds: UInt8, _ play: (UnsafeBufferPointer<Float>) -> Void) throws -> Bool
    ) {
        var declared: UInt8?
        var live = false
        var alive = true
        while alive, !stop.isStopped {
            // No run loop on this thread, so nothing else drains the pool.
            alive = autoreleasepool {
                let wanted = kinds()
                if wanted != declared {
                    declared = wanted
                    declare(wanted)
                }
                let quiet = silenced()
                guard let arriving = try? next(wanted, { if !quiet { ring.write($0) } }) else {
                    return false
                }
                if (arriving && !quiet) != live {
                    live.toggle()
                    hapticsLive(live)
                }
                return true
            }
        }
    }

    /// Start `engine` on the DualSense whose audio device is `uid`, playing `ring`. False, with the
    /// reason logged, when the device does not start.
    static func start(
        _ engine: AVAudioEngine, on uid: String, playing ring: some PadSamples
    ) -> Bool {
        guard let device = AudioDevices.deviceID(forUID: uid),
            let unit = engine.outputNode.audioUnit, SessionAudio.setDevice(device, on: unit),
            connect(ring, to: engine)
        else {
            log.warning("pad audio: the DualSense's audio device can't be selected")
            return false
        }
        engine.prepare()
        do {
            try engine.start()
        } catch {
            log.warning("pad audio: the DualSense's audio device did not start: \(error)")
            return false
        }
        return true
    }

    /// Play `ring` on the engine's output, channel for channel. The main mixer is left out: it does
    /// not pass four channels without a speaker layout through.
    static func connect(_ ring: some PadSamples, to engine: AVAudioEngine) -> Bool {
        let tag = kAudioChannelLayoutTag_DiscreteInOrder | UInt32(PadRing.channels)
        guard let layout = AVAudioChannelLayout(layoutTag: tag) else { return false }
        let format = AVAudioFormat(standardFormatWithSampleRate: 48_000, channelLayout: layout)
        let scratch = ScratchBuffer() // block-owned; freed with the closure
        let source = AVAudioSourceNode(format: format) { _, _, frameCount, abl -> OSStatus in
            let frames = Int(frameCount)
            guard frames <= 8192 else { return kAudioUnitErr_TooManyFramesToProcess }
            ring.read(into: scratch.ptr, count: frames * PadRing.channels)
            for (channel, buffer) in UnsafeMutableAudioBufferListPointer(abl).enumerated() {
                guard channel < PadRing.channels,
                    let out = buffer.mData?.assumingMemoryBound(to: Float.self)
                else { continue }
                for f in 0..<frames { out[f] = scratch.ptr[f * PadRing.channels + channel] }
            }
            return noErr
        }
        engine.attach(source)
        engine.connect(source, to: engine.outputNode, format: format)
        return true
    }
}

/// One open device: its engine, and the thread that feeds it.
private final class PadPlayer {
    let route: PadAudio.Route
    let engine: AVAudioEngine
    private let renderer: RumbleRenderer
    private let stopFlag = StopFlag()
    private let done = DispatchSemaphore(value: 0)

    /// The engine stops itself when its device changes or leaves.
    var isRunning: Bool { engine.isRunning }

    /// Nil when the device does not start.
    init?(
        _ route: PadAudio.Route, on engine: AVAudioEngine, connection: PunktfunkConnection,
        renderer: RumbleRenderer, silenced: OSAllocatedUnfairLock<Bool>
    ) {
        self.route = route
        self.engine = engine
        self.renderer = renderer
        let ring = PadRing()
        guard PadAudio.start(engine, on: route.uid, playing: ring) else { return nil }
        log.info("pad audio: playing on the DualSense of pad \(route.pad)")
        renderer.setPadAudio(true)
        let pad = route.pad
        let thread = Thread { [stopFlag, done] in
            PadAudio.pull(
                until: stopFlag, into: ring,
                kinds: { PadAudio.kinds(rumbleOff: GamepadFeedback.rumbleOff) },
                silenced: { silenced.withLock { $0 } },
                declare: { connection.setPadAudioCaps(pad: pad, caps: $0) },
                hapticsLive: { renderer.setHapticsLive($0) },
                next: { kinds, play in
                    try connection.withNextPadPcm(pad: pad, kinds: kinds, timeoutMs: 100) {
                        play($0.samples)
                    }
                })
            done.signal()
        }
        thread.name = "punktfunk-pad-audio"
        thread.qualityOfService = .userInteractive
        thread.start()
    }

    /// Stop the thread, within one pull, then the engine, then give the coils back to rumble.
    func close() {
        stopFlag.stop()
        done.wait()
        engine.stop()
        renderer.setPadAudio(false)
    }

    /// The owner went without `stop()`: end the thread, which would hold the connection for good.
    func abandon() { stopFlag.stop() }
}

/// What a DualSense's audio device plays, in whole frames of `PadRing.channels`.
protocol PadSamples: AnyObject {
    /// Fill `out` with the next `want` samples. Runs in the device's IO callback.
    func read(into out: UnsafeMutablePointer<Float>, count want: Int)
}

/// The buffer between the pull thread and the device's IO callback, in whole four-channel frames.
///
/// Its depth is fixed at three of the device's periods, between 5 and 50 ms, as on the desktop.
/// The host stops sending between two sounds, so running dry is how every sound ends here;
/// `AudioRing` would read each end as a late link and grow.
final class PadRing: PadSamples, @unchecked Sendable {
    static let channels = 4
    private static let shallowest = 240 * channels // 5 ms
    private static let deepest = 2_400 * channels // 50 ms
    /// Twice the largest read: the most a read leaves waiting, itself included.
    private var samples = [Float](repeating: 0, count: 2 * 8_192 * channels)
    private var head = 0
    private var count = 0
    private var primed = false
    private let lock = OSAllocatedUnfairLock()

    /// Samples waiting.
    var buffered: Int {
        lock.lock()
        defer { lock.unlock() }
        return count
    }

    /// Queue `new`. When the device takes nothing, the oldest goes.
    func write(_ new: UnsafeBufferPointer<Float>) {
        lock.lock()
        defer { lock.unlock() }
        guard new.count <= samples.count else { return }
        drop(count + new.count - samples.count)
        for (i, s) in new.enumerated() { samples[(head + count + i) % samples.count] = s }
        count += new.count
    }

    /// Fill `out` with `want` samples: silence until the buffer is deep enough, and past its end.
    func read(into out: UnsafeMutablePointer<Float>, count want: Int) {
        lock.lock()
        defer { lock.unlock() }
        let target = min(max(3 * want, Self.shallowest), Self.deepest)
        drop(count - max(target, want) - want)
        if count >= target { primed = true }
        let n = primed ? min(count, want) : 0
        for i in 0..<n { out[i] = samples[(head + i) % samples.count] }
        drop(n)
        (out + n).update(repeating: 0, count: want - n)
        if count == 0 { primed = false }
    }

    private func drop(_ n: Int) {
        guard n > 0 else { return }
        head = (head + n) % samples.count
        count -= n
    }
}
#endif
