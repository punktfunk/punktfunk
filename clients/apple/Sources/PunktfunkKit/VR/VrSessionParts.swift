// The parts a VR stream ties together, each behind the small surface `VrStreamSession` uses:
// the headset on USB, the presenter, the connection with its decoders and audio, and the redial
// budget. `VrStreamSessionTests` replaces each one with a fake.

#if os(macOS)
import AppKit
import os
import PunktfunkCore

/// The headset on USB with its reports flowing into the head tracker.
protocol VrHeadsetPort: AnyObject, Sendable {
    /// Opens the headset and returns its optics, once its lens calibration and a motion report
    /// are in. `onGone` runs at most once, when the headset stops reporting. `cameras`, if given,
    /// gets the light reports and the camera calibration too, and hears when one of them fails alone.
    func open(cameras: SenseCameras?, onGone: @escaping @Sendable () -> Void) throws -> Psvr2Optics
    /// Sends one camera mode request. Blocks up to a second; throws when the headset does not take it.
    func setCameras(_ mode: Psvr2CameraMode) throws
    /// Sets the panel's brightness level, 0 to 31. Blocks up to a second; throws when the headset
    /// does not take it.
    func setBrightness(_ level: Int) throws
    /// Starts the gaze reads and asks the headset for reports, or ends the reads and asks it to
    /// stop. Blocks up to a second; throws when the headset does not take the request. False when
    /// none went out, because the USB session is over.
    func setGaze(_ on: Bool) throws -> Bool
    /// The newest gaze report since `setGaze(true)`; nil before one came and after `setGaze(false)`.
    var gaze: VrGazeReading? { get }
    /// The gaze reads failed, so there is no gaze before the next `open`.
    var gazeLost: Bool { get }
    /// Safe when not open.
    func close()
    /// The IPD dial's newest reading, mm; 0 before the first motion report.
    var ipdMM: UInt8 { get }
    /// Whether somebody wears it, as `VrWorn` reads the motion reports; false before the first.
    var worn: Bool { get }
}

/// Whether somebody wears the headset. Its sensor reads "off" for a moment when the wearer shifts
/// it, so it counts as off only once no report has said "worn" for `offNs`.
struct VrWorn {
    static let offNs: Int64 = 1_000_000_000
    private var lastWornNs: Int64?

    mutating func note(_ worn: Bool, at ns: Int64) { if worn { lastWornNs = ns } }
    func isWorn(at ns: Int64) -> Bool { lastWornNs.map { ns - $0 < Self.offNs } ?? false }
}

/// The VR presenter, as the session drives it.
protocol VrPresenting: AnyObject {
    @MainActor func start(refreshHz: Int, setLight: VrPresenter.SetLight?,
                          onRefresh: ((Psvr2Pose?, Int64, VrRenderPose?) -> Void)?,
                          onEnd: ((VrPresenterError) -> Void)?) throws
    /// Whether its frames hold the display's own codes. Asked after the start.
    var drawsPanelCodes: Bool { get }
    @MainActor func stop()
    @MainActor func say(_ words: VrWords?)
    func submit(_ image: ReadyImage, renderPose: VrRenderPose?, trackingGeneration: UInt64?, shape: SIMD2<Float>)
    func submitRoomScreen(_ image: ReadyImage)
    func setRoomScreen(_ state: VrRoomScreenState)
    func stats() -> VrPresentStats
    /// A view that shows what the wearer sees. Asked after the start; nil when there can be none.
    @MainActor func makeMirror() -> NSView?
}

extension VrPresenter: VrPresenting {
    @MainActor func makeMirror() -> NSView? {
        let process = ProcessInfo.processInfo
        guard VrMirrorRule.allowed(asked: process.environment["PUNKTFUNK_VR_MIRROR"],
                                   osMajor: process.operatingSystemVersion.majorVersion) else { return nil }
        return VrMirrorView(presenter: self)
    }
}

/// A connection that came up, with its decoders and audio once started.
protocol VrStreamLink: AnyObject, Sendable {
    /// The size of an eye in the stream, as the host answered; nil when it answered without VR.
    var eyeSize: (width: UInt32, height: UInt32)? { get }
    var codec: VideoCodec { get }
    /// The rate the host answered with, in millihertz. A host with a cap for this device answers with
    /// less than the ask.
    var refreshMilliHz: UInt32 { get }
    /// Host clock minus this Mac's `CLOCK_REALTIME`, live: a re-sync moves it. Takes the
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
    /// room screen (`VrRoomScreenFeed.screen`). Nil before a layout came; a host that offers no further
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

private let partsLog = ClientLog(category: "vr")

/// The PS VR2 on USB: `Psvr2Device` feeding a `Psvr2Tracker`. It sends the GET of the lens
/// calibration the presenter's lens mesh needs, and the brightness levels, camera modes and gaze
/// requests it is told. The head pose needs no request.
final class Psvr2Headset: VrHeadsetPort, @unchecked Sendable {
    let tracker: Psvr2Tracker
    private let device = Psvr2Device { _ in }
    private struct Newest {
        var ipdMM: UInt8 = 0
        var worn = VrWorn()
        /// Between `setGaze(true)` and `setGaze(false)`. No other gaze report is parsed.
        var takesGaze = false
        /// The newest one parsed.
        var gaze: VrGazeReading?
        var gazeLost = false
    }
    private let newest = OSAllocatedUnfairLock(initialState: Newest())
    /// A motion report this long after the open is overdue: the device sends 500 a second.
    static let firstMotionS = 1.0

    init?() {
        guard let tracker = Psvr2Tracker() else { return nil }
        self.tracker = tracker
    }

    var ipdMM: UInt8 { newest.withLock { $0.ipdMM } }
    var worn: Bool { newest.withLock { $0.worn.isWorn(at: Int64(Psvr2Device.now())) } }
    var gaze: VrGazeReading? { newest.withLock { $0.gaze } }
    var gazeLost: Bool { newest.withLock { $0.gazeLost } }

    func open(cameras: SenseCameras?, onGone: @escaping @Sendable () -> Void) throws -> Psvr2Optics {
        let first = DispatchSemaphore(value: 0)
        let tracker = tracker, newest = newest
        var heard = false // the device's queue only
        let gone = { (error: Psvr2Error) in
            partsLog.warning("read vr headset: \(error)")
            onGone()
        }
        newest.withLock { $0.gazeLost = false }
        try device.open(
            Psvr2Device.Stream.session + (cameras == nil ? [] : Psvr2Device.Stream.hands),
            onReport: { [weak self] stream, bytes, arrival in
                let ns = Int64(arrival)
                switch stream {
                case .motion:
                    guard let status = try? tracker.feedMotion(bytes, arrivalNs: ns) else { return }
                    newest.withLock {
                        $0.ipdMM = status.ipdMM
                        $0.worn.note(status.worn, at: ns)
                    }
                    if !heard {
                        heard = true
                        first.signal()
                    }
                case .pose:
                    try? tracker.feedPose(bytes, arrivalNs: ns)
                case .lights, .calibration, .pictures:
                    if let cameras { Self.pass(stream, bytes, at: ns, to: cameras) }
                case .gaze:
                    self?.take(gaze: bytes, at: ns)
                }
            },
            onLost: { [weak self, weak device] stream, error in
                if self?.goesOn(without: stream, error, cameras) == true { return }
                device?.close()
                gone(error)
            },
            onEnd: gone)
        do {
            let payload = try device.send(.lensCalibration)
            guard let distortion = Psvr2Reports.parseDistortion(payload) else {
                throw Psvr2Error.io("read psvr2 lens calibration: \(payload.count)-byte payload")
            }
            guard first.wait(timeout: .now() + Self.firstMotionS) == .success else {
                throw Psvr2Error.io("read psvr2 motion stream: no report in \(Self.firstMotionS) s")
            }
            return Psvr2Optics(distortion: distortion, ipdMM: ipdMM)
        } catch {
            device.close()
            throw error
        }
    }

    /// One report of a stream for the hands. A picture goes no further than the USB queue.
    static func pass(_ stream: Psvr2Device.Stream, _ bytes: UnsafeRawBufferPointer, at ns: Int64,
                     to cameras: SenseCameras) {
        switch stream {
        case .lights: cameras.lights(bytes, at: ns)
        case .calibration: cameras.calibration(bytes, at: ns)
        case .pictures, .motion, .pose, .gaze: break
        }
    }

    /// False when the session needs the stream that failed. Without the light reports or the
    /// calibration the placing ends, without the gaze reports the gaze; the pictures are missed by
    /// nobody.
    func goesOn(without stream: Psvr2Device.Stream, _ error: Psvr2Error, _ cameras: SenseCameras?) -> Bool {
        switch stream {
        case .lights, .calibration: cameras?.lost(error)
        case .pictures: partsLog.warning("vr camera pictures ended, the hands go on: \(error)")
        case .gaze:
            newest.withLock { ($0.gazeLost, $0.gaze) = (true, nil) }
            partsLog.warning("vr gaze ended, the stream goes on: \(error)")
        case .motion, .pose: return false
        }
        return true
    }

    func setBrightness(_ level: Int) throws {
        try device.send(.brightness(packet: [UInt8](Psvr2Reports.brightnessRequest(level: level))))
    }

    /// Reports are taken before the request goes out, so the first one is not missed.
    @discardableResult
    func setGaze(_ on: Bool) throws -> Bool {
        newest.withLock { ($0.takesGaze, $0.gaze) = (on, nil) }
        guard on else { return try device.gazeOff() }
        try device.send(.gazeOn)
        return true
    }

    /// One gaze report. It is parsed only while gaze is on.
    func take(gaze bytes: UnsafeRawBufferPointer, at ns: Int64) {
        guard newest.withLock({ $0.takesGaze }), let gaze = Psvr2Reports.parseGaze(bytes) else { return }
        newest.withLock { if $0.takesGaze { $0.gaze = VrGazeReading(gaze: gaze, ns: ns) } }
    }

    /// The USB session can end on a read error with the headset still there and its cameras on.
    /// Their "off" then goes through another `Psvr2Device`, whose open blocks while the headset does
    /// not answer: `SenseCameras` stops waiting for it. Such an "off" can't reach the cameras of a
    /// later session. It goes only while it holds the motion interface, which every session claims
    /// first.
    func setCameras(_ mode: Psvr2CameraMode) throws {
        let request = Psvr2Request.cameraMode(packet: [UInt8](Psvr2Reports.cameraModeRequest(mode)))
        do { try device.send(request) } catch Psvr2Error.notOpen where mode == .off {
            let again = Psvr2Device { _ in }
            try again.open([.motion], onReport: { _, _, _ in }, onEnd: { _ in })
            defer { again.close() }
            try again.send(request)
        }
    }

    func close() { device.close() }
}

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
        audio.start(speakerUID: "", micUID: "", micChannel: 0, micEnabled: false, echoCancel: false)
        self.pipeline = pipeline
        self.audio = audio
        return true
    }

    var roomScreen: (layout: UInt32, named: Bool)? {
        let (layout, screens) = connection.screenLayout()
        return layout == 0 ? nil : (layout, screens.contains { $0.index == VrRoomScreenFeed.screen })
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
                pipeline.start(connection: connection, onFrame: nil, onSessionEnd: onEnd, screen: VrRoomScreenFeed.screen)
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
        layout.filter { $0.index != VrRoomScreenFeed.screen }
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
