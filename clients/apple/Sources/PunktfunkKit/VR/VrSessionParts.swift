// The Mac's parts of a VR stream, each behind the small surface `VrStreamSession` uses: the
// headset on USB and the presenter. `VrStreamSessionTests` replaces each one with a fake.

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
#endif
