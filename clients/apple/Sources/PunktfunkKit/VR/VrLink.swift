// The connection a VR stream runs on and the redial budget, each as the small surface the stream
// session uses, and the connection with its decoders and audio behind the first.

#if os(macOS) || os(visionOS)
import Foundation
import os
import PunktfunkCore

private let partsLog = ClientLog(category: "vr")

/// A connection that came up, with its decoders and audio once started.
protocol VrStreamLink: AnyObject, Sendable {
    /// The size of an eye in the stream, as the host answered; nil when it answered without VR.
    var eyeSize: (width: UInt32, height: UInt32)? { get }
    var codec: VideoCodec { get }
    /// The rate the host answered with, in millihertz. A host with a cap for this device answers with
    /// less than the ask.
    var refreshMilliHz: UInt32 { get }
    /// Host clock minus this device's `CLOCK_REALTIME`, live: a re-sync moves it. Takes the
    /// connection's lock.
    var clockOffsetNs: Int64 { get }
    /// Starts decode and audio; false when the decoder found no Metal device. `onFrame` runs on
    /// a decoder's callback thread with each decoded frame and its render pose. `onEnd` runs at
    /// most once, on the pump thread, when the session ends by itself, as `VrConnectionLink.end`
    /// reads it. `.connectionLost` is the link dying; only that end is dialed again.
    @MainActor func start(onFrame: @escaping @Sendable (ReadyImage, VrRenderPose?) -> Void,
                          onEnd: @escaping @Sendable (VrStreamEnd) -> Void) -> Bool
    /// False outside VR and after close.
    func send(_ state: PunktfunkVrState) -> Bool
    /// Waits up to 100 ms for the next change of what one hand's controller shall play; nil when
    /// none came. Throws once the session ended. One caller.
    func nextOutput() throws -> PunktfunkVrOutput?
    /// The host's newest screen layout: a number that moves with each one, and whether it names the
    /// room screen (`VrRoomScreen.screen`). Nil before a layout came; a host that offers no further
    /// screens with VR sends none.
    var roomScreen: (layout: UInt32, named: Bool)? { get }
    /// Decodes the room screen's stream until `stopRoomScreen` or `close`; false when the decoder found no
    /// Metal device. `onPicture` runs on a decoder's callback thread, `onEnd` at most once, on the
    /// stream's pump thread, when the stream ends by itself. Both calls block for the main thread.
    func startRoomScreen(onPicture: @escaping @Sendable (ReadyImage) -> Void,
                         onEnd: @escaping @Sendable () -> Void) -> Bool
    func stopRoomScreen()
    /// Asks the host to end the room screen's stream. Its next layout names the eyes alone. The host may
    /// start the stream again only once a later ask names the room screen.
    func askForEyesOnly()
    /// Stops decode and audio, then closes the connection; `quit` first tells the host the user
    /// quit, so it holds no session for a redial. Blocks for the joins, part of them on the main
    /// thread, so never call it there.
    func close(quit: Bool)
}

/// The wait before each redial of a lost link.
protocol VrRedialPolicy: AnyObject {
    /// Nil once spent: the connection is lost.
    func next() -> Duration?
    func streamed()
}

extension RedialBudget: VrRedialPolicy {}

/// A `PunktfunkConnection` that asked for VR, decoded by a `Stage2Pipeline` that hands its frames
/// on, with the session's audio, and the room screen by a second one while it runs. The starts and
/// `close` take one lock, so a close that wins the race leaves them nothing to start.
final class VrConnectionLink: VrStreamLink, @unchecked Sendable {
    let connection: PunktfunkConnection
    private let lock = NSLock()
    private var closed = false
    private var pipeline: Stage2Pipeline?
    private var roomScreenPipeline: Stage2Pipeline?
    private var audio: SessionAudio?
    /// From a frame's hand-over to the decoder until its image was there. Logged at the close.
    private let decodeMs = OSAllocatedUnfairLock(uncheckedState: VrTally.Histogram())

    init(_ connection: PunktfunkConnection) { self.connection = connection }

    var eyeSize: (width: UInt32, height: UInt32)? { connection.vrEyeSize }
    var codec: VideoCodec { connection.videoCodec }
    var refreshMilliHz: UInt32 { connection.refreshMilliHz }
    var clockOffsetNs: Int64 { connection.clockOffsetNs }

    func send(_ state: PunktfunkVrState) -> Bool { connection.sendVrState(state) }
    func nextOutput() throws -> PunktfunkVrOutput? { try connection.nextVrOutput(timeoutMs: 100) }

    @MainActor
    func start(onFrame: @escaping @Sendable (ReadyImage, VrRenderPose?) -> Void,
               onEnd: @escaping @Sendable (VrStreamEnd) -> Void) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard !closed else { return true }
        let connection = connection, decodeMs = decodeMs
        // The render pose waits in the core until long after its frame decodes.
        guard let pipeline = Stage2Pipeline(endToEndMeter: nil, onReady: { frame in
            if frame.receivedNs > 0 {
                decodeMs.withLockUnchecked { $0.add(Double(frame.decodedNs - frame.receivedNs) / 1e6) }
            }
            onFrame(frame.image, connection.renderPose(frameIndex: frame.frameIndex))
        }) else {
            partsLog.error("start vr decode: no Metal device")
            return false
        }
        // Read before the close, as the app's own session end does.
        pipeline.start(connection: connection, onFrame: nil, onSessionEnd: {
            onEnd(Self.end(
                reason: connection.sessionEndReason, rejection: connection.endRejection,
                said: connection.endRejectionMessage))
        })
        let audio = SessionAudio(connection: connection)
        // Host only: the host plays, and this device stays silent, as in a window session.
        if connection.settings.audioOutputChoice == .host { connection.setAudioMuted(true) }
        // Headset audio routing goes here: the headset output's UID in place of the default.
        // The game made this sound for the head as it turns. visionOS would turn it by the head once more.
        audio.start(speakerUID: "", micUID: "", micChannel: 0, micEnabled: false, echoCancel: false, spatialAudio: false)
        self.pipeline = pipeline
        self.audio = audio
        return true
    }

    var roomScreen: (layout: UInt32, named: Bool)? {
        let (layout, screens) = connection.screenLayout()
        return layout == 0 ? nil : (layout, screens.contains { $0.index == VrRoomScreen.screen })
    }

    func startRoomScreen(onPicture: @escaping @Sendable (ReadyImage) -> Void,
                         onEnd: @escaping @Sendable () -> Void) -> Bool {
        DispatchQueue.main.sync {
            MainActor.assumeIsolated {
                lock.lock()
                defer { lock.unlock() }
                guard !closed, roomScreenPipeline == nil else { return true }
                guard let pipeline = Stage2Pipeline(endToEndMeter: nil, onReady: { onPicture($0.image) }) else {
                    partsLog.error("start vr room screen decode: no Metal device")
                    return false
                }
                pipeline.start(connection: connection, onFrame: nil, onSessionEnd: onEnd, screen: VrRoomScreen.screen)
                roomScreenPipeline = pipeline
                return true
            }
        }
    }

    func stopRoomScreen() {
        lock.lock()
        let pipeline = roomScreenPipeline
        roomScreenPipeline = nil
        lock.unlock()
        if let pipeline { DispatchQueue.main.sync { MainActor.assumeIsolated { pipeline.stop() } } }
    }

    func askForEyesOnly() { connection.requestScreens(Self.eyesOnly(connection.screenLayout().screens)) }

    /// The host's own records without the room screen's.
    static func eyesOnly(_ layout: [PunktfunkScreen]) -> [PunktfunkScreen] {
        layout.filter { $0.index != VrRoomScreen.screen }
    }

    /// How a stream ended by itself, in the classes `SessionEndRoute` reads a session's end in,
    /// so each says what a session's end says. A close a session says nothing about (a game's
    /// exit, this client's own close) reads as the host ending the stream.
    static func end(
        reason: PunktfunkConnection.SessionEndReason, rejection: HostRejection?, said: String?
    ) -> VrStreamEnd {
        switch PunktfunkConnection.endClass(reason: reason, rejection: rejection) {
        case .lost: .connectionLost
        case .accessExpired, .rejected: rejection.map { .refused($0, said: said) } ?? .hostError
        case .hostError: .hostError
        case .unknown: .unknown
        case .hostEnded, .gameExited, .local: .hostEnded
        }
    }

    /// The parts stop first, so a quit reaches the host before the close, as the app's own
    /// disconnect does.
    func close(quit: Bool) {
        lock.lock()
        closed = true
        let pipeline = pipeline, audio = audio
        self.pipeline = nil
        self.audio = nil
        lock.unlock()
        stopRoomScreen()
        if let pipeline { DispatchQueue.main.sync { MainActor.assumeIsolated { pipeline.stop() } } }
        audio?.stop()
        partsLog.info("vr decode ms=\(decodeMs.withLockUnchecked { $0.spread }.logged)")
        if quit { connection.disconnectQuit() }
        connection.close()
    }
}
#endif
