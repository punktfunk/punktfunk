// One VR stream on the Mac: the PS VR2 on USB feeding the head tracker, the VR presenter on the
// headset's display, and a connection that asked for VR on the normal decode path. The waiting
// room shows from the first refresh and through every stall. A plain answer never reaches it.

#if os(macOS)
import AppKit
import os
import PunktfunkCore
import simd

/// Where a VR stream is.
public enum VrStreamState: Sendable, Equatable {
    /// `VrStreamDriver` waits for the headset before it makes a session, the host not dialed;
    /// with what the player has to see to. A session never reports it.
    case waiting(VrHeadsetMissing?)
    case openingHeadset
    /// The waiting room shows while the connect is under way.
    case connecting
    case streaming
    /// The link was lost; the waiting room shows while the redial budget lasts.
    case reconnecting
    /// The stream has ended, its link and controllers are given back. The waiting room still says
    /// why to the person who wears the headset.
    case ending(VrStreamEnd)
    case ended(VrStreamEnd)
}

/// Why a VR stream ended.
public enum VrStreamEnd: Sendable, Equatable {
    /// The caller stopped it, or released it without a stop.
    case stopped
    /// The headset did not open on USB: absent, held by another process, or silent.
    case headsetUnavailable
    /// The headset left USB or stopped reporting.
    case headsetLeft
    /// The presenter did not take the headset's display, or the decoder found no Metal device.
    case displayUnavailable
    /// The headset's display went away.
    case displayGone
    /// The host answered without VR.
    case hostAnsweredPlain
    /// The first connect did not come up.
    case connectFailed
    /// The host turned a connect or a redial away, or closed the stream, for this reason, in
    /// its own sentence when it sent one.
    case refused(HostRejection, said: String?)
    /// The link was lost and the redial budget is spent.
    case connectionLost
    /// The host ended the session.
    case hostEnded
    /// The host closed reporting a failure of its own.
    case hostError
    /// The close carried no verdict.
    case unknown

    /// Whether the headset says why: the player did not ask for this end, and the headset and its
    /// display are still there.
    var isShownInHeadset: Bool {
        switch self {
        case .stopped, .headsetUnavailable, .headsetLeft, .displayUnavailable, .displayGone: false
        case .hostAnsweredPlain, .connectFailed, .refused, .connectionLost, .hostEnded, .hostError, .unknown: true
        }
    }
}

/// What a VR stream has counted since it started, for a HUD.
public struct VrStreamStats: Equatable {
    public var state: VrStreamState = .openingHeadset
    /// The size of an eye in the stream, as the host answered; zero before a VR answer.
    public var eyeWidth: UInt32 = 0
    public var eyeHeight: UInt32 = 0
    public var codec: VideoCodec?
    public var framesReceived = 0
    public var framesWithoutRenderPose = 0
    /// Frames with a render pose but no tracking generation: held, not turned.
    public var framesHeldForGeneration = 0
    public var posesSent = 0
    /// The spread of postures over the stream, once it has ended: the eyes' height at each refresh,
    /// in metres, above the floor the core assumed. It tells nothing of the player's own height,
    /// and counts a headset that nobody wears too.
    public var eyeHeightM = VrSpread()
    /// The presenters so far: one, and another at each change of the panel's rate.
    public var presenters = 0
    /// The presenter's own numbers. They start anew when the panel changes its rate for a link, which
    /// takes a new presenter.
    public var present = VrPresentStats()
}

private let sessionLog = ClientLog(category: "vr")

/// A VR stream: `start` opens the headset, shows the waiting room and connects; `stop` ends it.
///
/// The headset's own brightness level is sent once it is open, again whenever HDR pictures give way
/// to SDR ones, and at the end, after the last picture. Only a headset that took it, on a display the
/// presenter draws in its own codes, is offered as one that shows HDR.
///
/// Threads: `start`'s steps, each landed dial, each stream end and the teardown run on one
/// serial queue. The headset's `onGone` arrives on the USB queue, the presenter's `onEnd` on the
/// main thread, the link's `onEnd` on its pump thread and frames on a decoder's callback thread.
/// Each end, from any of them or `stop`, claims the one end under `shared`'s lock and queues the
/// teardown; nothing waits on a callback, so `stop` and a callback ending the stream at once
/// cannot deadlock. An end gives the controllers back at once, or once their lights are off when
/// the cameras placed the hands. The teardown stops the poses, closes the connection, may hold the
/// end for a person to read (`Parts.hold`), stops the presenter on the main thread, closes the USB
/// session and waits for the controllers' last reports, as `waitForControllers` does. Every end the
/// client decides tells the host the user quit. One released without `stop` ends as stopped.
///
/// `onRefresh` runs on the presenter's real-time thread: it stores the pose under a lock held for
/// a few stores and signals the pose queue, which sends it, so no send ever waits on that thread.
/// The pose queue sends a complete state at every refresh, with a head pose or not, and another
/// one the moment a controller reports: the last refresh's head and moment, with both hands as
/// they are now. What comes while a send is under way leaves in one send after it. A queue of its
/// own waits for what the controllers shall play and passes it on.
public final class VrStreamSession: @unchecked Sendable {
    /// Opens a connection at `width` × `height` and the panel's own rate that asks for `headset`.
    /// Called off the main thread for the first connect and for each redial.
    public typealias Dial = @Sendable (
        _ headset: VrHeadset, _ width: UInt32, _ height: UInt32, _ refreshMilliHz: UInt32
    ) throws -> PunktfunkConnection

    /// A frame predicted this close to a tracking generation change is held, not turned. A new
    /// generation's first pose reaches a refresh up to 28 ms after the tracker restarts (one
    /// refresh at 90 Hz plus one pose report at 60 a second), and a render pose rests on poses
    /// sent a network round trip, up to about 200 ms, around its predicted time. A held frame
    /// costs at most `VrFrameRule.heldS`; a turn by a pose in other axes is a visible jump.
    static let generationGuardNs: Int64 = 250_000_000

    /// How long an end waits for the controllers: their last reports free the triggers, and a
    /// write to a controller that just died has no time limit.
    static let releaseWaitS = 0.3
    /// How much longer when the cameras place the hands: the controllers' lights go off, then the
    /// cameras. With it an end stays inside `VrStreamDriver.quitWaitS`.
    static let handsWaitS = SenseControllers.handsEndS + SenseCameras.offS

    /// How long an end is held in the headset: time to find the card and read three sentences.
    static let holdS = 20.0

    /// The panel rates the stream may run at, in whole hertz: the one the presenter starts at, then
    /// the lower ones the display offers. A session starts below 120 only where the display has no
    /// such mode, or where `PUNKTFUNK_VR_HZ` says so, and then never goes above.
    private let panelRates: [Int]
    /// What the presenter runs with, once one was started. The main thread's.
    private var panel: (optics: Psvr2Optics, hz: Int)?
    private let releaseWaitS: Double
    private let holdS: Double
    /// Holds the controllers' release while it is under way.
    private let released = DispatchGroup()
    private let headset: VrHeadsetPort
    private let controllers: VrControllersPort?
    private let makePresenter: (Psvr2Optics) -> VrPresenting?
    private let levels: VrLevels
    private let gaze: VrGaze
    private let dial: (VrHeadset) throws -> VrStreamLink
    private let redial: VrRedialPolicy
    private let onState: @MainActor (VrStreamState) -> Void
    private let control = DispatchQueue(label: "io.unom.punktfunk.vr-session")
    private let poseQueue = DispatchQueue(label: "io.unom.punktfunk.vr-pose", qos: .userInteractive)
    private let poseSignal: DispatchSourceUserDataAdd
    private let outputQueue = DispatchQueue(label: "io.unom.punktfunk.vr-output", qos: .userInteractive)
    private let shared: OSAllocatedUnfairLock<Shared>
    /// Calls `submit` from one thread at a time, as the presenter asks, and keeps a submit off a
    /// presenter the teardown is stopping. Taken before `shared`.
    private let submitLock = NSLock()
    /// Shows a flat game, as the live link's screen layout says. The screen stays while the link is lost
    /// and goes when the next one lands or the stream ends. The control queue's.
    private let roomScreen: VrRoomScreenFeed
    private var started = false // the control queue's
    private var ask: VrHeadset? // set before the first dial, read by every dial

    private struct Shared {
        var ended = false
        /// The end that is held, and when its wait for the controllers is over.
        var held: (reason: VrStreamEnd, releaseEnd: DispatchTime)?
        /// Nothing is held from now on: the player stopped the stream, or the headset or its
        /// display is gone.
        var holdsNothing = false
        /// The cameras were to place the hands, so the end takes `handsWaitS` longer.
        var hands = false
        var stats = VrStreamStats()
        var presenter: VrPresenting?
        /// Frame shown to light leaving the panel, as the presenter predicts poses for it.
        var photonLatencyUs: UInt32 = 0
        /// What the card says, for a presenter that starts later.
        var words: VrWords?
        var link: VrStreamLink?
        /// The newest refresh: the head's pose, if it has one, and the moment it is for; on the
        /// host's clock too, once a state on this link has carried it.
        var refresh: (pose: Psvr2Pose?, ns: Int64, hostNs: Int64?)?
        /// What came since the last send.
        var refreshed = false, reported = false
        var generations = VrGenerationLog()
        /// The live link's clock offset, read when it lands and again before each send.
        var offsetNs: Int64 = 0
        var lead = VrLead()
        let leadLog = VrLeadLog()
        var shapes: VrFrameShapes
        /// In decimetres: the bins then lie 5 mm apart and reach 10 m.
        let eyeHeightDm = VrTally.Histogram()

        /// A picture drawn for the first time by the refresh that lights at `ns`. Its light delay
        /// goes by the offset the stamps go by, so an error in the offset counts as delay.
        mutating func firstDrawn(_ render: VrRenderPose, at ns: Int64, head: Psvr2Pose?) {
            let delayNs = ns &- VrClock.uptimeNs(hostNs: render.predictedNs, offsetNs: offsetNs)
            guard lead.shown(delayNs: delayNs) else { return }
            leadLog.add(delayNs: delayNs, leadNs: lead.ns, render: render, head: head)
        }
    }

    /// Asks for the rate `VrDisplay.rate` picks from the headset's display as it is now, so make it
    /// with the display online. Nil when the core cannot make a head tracker.
    public convenience init?(
        dial: @escaping Dial,
        onState: @escaping @MainActor (VrStreamState) -> Void
    ) {
        guard let headset = Psvr2Headset(),
              let controllers = SenseControllers(tracker: headset.tracker)
        else { return nil }
        let (w, h) = (UInt32(VrDisplay.panelWidth), UInt32(VrDisplay.panelHeight))
        let hz = VrDisplay.refreshHz()
        self.init(
            refreshHz: hz, lowerHz: VrDisplay.rates(below: hz), headset: headset, controllers: controllers,
            makePresenter: { VrPresenter(tracker: headset.tracker, optics: $0) },
            dial: { VrConnectionLink(try dial($0, w, h, $0.refreshMilliHz[0])) },
            redial: RedialBudget(), onState: onState)
    }

    init(
        refreshHz: Int, lowerHz: [Int] = [], headset: VrHeadsetPort, controllers: VrControllersPort? = nil,
        makePresenter: @escaping (Psvr2Optics) -> VrPresenting?,
        dial: @escaping (VrHeadset) throws -> VrStreamLink, redial: VrRedialPolicy,
        releaseWaitS: Double = VrStreamSession.releaseWaitS, holdS: Double = VrStreamSession.holdS,
        hdr: VrHdr = .psvr2, gazeDefaults: UserDefaults = .standard,
        strongestShape: SIMD2<Float> = VrFrameShapes.strongest(
            asked: ProcessInfo.processInfo.environment["PUNKTFUNK_VR_SHAPE"]),
        onState: @escaping @MainActor (VrStreamState) -> Void
    ) {
        shared = OSAllocatedUnfairLock(uncheckedState: Shared(shapes: VrFrameShapes(strongest: strongestShape)))
        panelRates = [refreshHz] + lowerHz
        self.releaseWaitS = releaseWaitS
        self.holdS = holdS
        self.headset = headset
        self.controllers = controllers
        self.makePresenter = makePresenter
        levels = VrLevels(hdr, headset: headset)
        gaze = VrGaze(headset: headset, defaults: gazeDefaults)
        self.dial = dial
        self.redial = redial
        self.onState = onState
        roomScreen = VrRoomScreenFeed(control: control) { [shared] in shared.withLockUnchecked { $0.presenter } }
        poseSignal = DispatchSource.makeUserDataAddSource(queue: poseQueue)
        poseSignal.setEventHandler { [weak self] in self?.sendState() }
        poseSignal.activate()
    }

    /// Ends as `stop` does, from whichever thread drops the last reference.
    deinit {
        let first = shared.withLockUnchecked { s -> Bool in
            defer { (s.ended, s.holdsNothing) = (true, true) }
            return !s.ended
        }
        let parts = parts
        control.async { first ? parts.teardown(.stopped) : parts.endHold() }
    }

    /// Opens the headset, starts the waiting room, then connects. Any thread; once.
    public func start() {
        control.async { [self] in
            guard !started else { return }
            started = true
            guard publish(.openingHeadset) else { return }
            let optics: Psvr2Optics
            let cameras = controllers?.startHands(setCameras: { [headset] in try headset.setCameras($0) })
            do {
                optics = try openHeadset(cameras)
            } catch {
                sessionLog.warning("open vr headset: \(error)")
                end(.headsetUnavailable)
                return
            }
            if !isEnded { cameras?.begin() }
            let takesLevels = levels.begin()
            DispatchQueue.main.async {
                MainActor.assumeIsolated { self.begin(optics, takesLevels: takesLevels) }
            }
        }
    }

    /// The control queue. A headset that does not open with the streams for the hands is opened
    /// without them, unless it is not there.
    private func openHeadset(_ cameras: SenseCameras?) throws -> Psvr2Optics {
        let gone = { @Sendable [weak self] in self?.end(.headsetLeft) ?? () }
        guard let cameras else { return try headset.open(cameras: nil, onGone: gone) }
        shared.withLockUnchecked { $0.hands = true }
        do { return try headset.open(cameras: cameras, onGone: gone) } catch {
            guard !isEnded, ![.notFound, .unplugged].contains(error as? Psvr2Error) else { throw error }
            cameras.lost(error)
            return try headset.open(cameras: nil, onGone: gone)
        }
    }

    /// Ends the stream, and an end that is held in the headset. Any thread.
    public func stop() { end(.stopped) }

    /// After a `stop`, returns once the controllers had their last reports and the cameras are off,
    /// or after `releaseWaitS`, with `handsWaitS` more when the cameras placed the hands. Any thread,
    /// the main thread too.
    public func waitForControllers() {
        _ = released.wait(timeout: .now() + releaseWaitS + (parts.placesHands ? Self.handsWaitS : 0))
    }

    /// After the end, `present` holds the presenter's last numbers.
    public func stats() -> VrStreamStats {
        let (stats, presenter) = shared.withLockUnchecked { ($0.stats, $0.presenter) }
        var out = stats
        if let presenter { out.present = presenter.stats() }
        return out
    }

    /// Whether somebody wears the headset; false before it is open.
    public var worn: Bool { headset.worn }

    /// Shows `words` on a card in the headset, nil for none; as soon as there is a presenter if there
    /// is none yet.
    @MainActor
    public func say(_ words: VrWords?) {
        let presenter = shared.withLockUnchecked { s -> VrPresenting? in
            s.words = words
            return s.presenter
        }
        presenter?.say(words)
    }

    /// The mirror of what the headset shows (CONTEXT.md, *Mirror*); nil before its presenter has started.
    @MainActor
    public func makeMirror() -> NSView? {
        shared.withLockUnchecked { $0.presenter }?.makeMirror()
    }

    /// Shows the waiting room and connects.
    @MainActor
    private func begin(_ optics: Psvr2Optics, takesLevels: Bool) {
        guard let presenter = startPresenter(optics, takesLevels: takesLevels, at: panelRates[0]),
              publish(.connecting) else { return }
        ask = optics.headset(
            refreshMilliHz: panelRates.map { VrDisplay.milliHz[$0] ?? 0 },
            peakOverSdrWhite: takesLevels && presenter.drawsPanelCodes ? levels.hdr.peakOverSdrWhite : 1)
        ask?.strongestShape = shared.withLockUnchecked { $0.shapes.strongest }
        dialHost(first: true)
    }

    /// Makes a presenter and starts it in the panel's mode of `hz`. Nil once the stream has ended,
    /// which a presenter that does not start brings about.
    @MainActor
    private func startPresenter(_ optics: Psvr2Optics, takesLevels: Bool, at hz: Int) -> VrPresenting? {
        guard !isEnded else { return nil }
        guard let presenter = makePresenter(optics) else {
            sessionLog.warning("start vr presenter: no Metal device")
            end(.displayUnavailable)
            return nil
        }
        panel = (optics, hz)
        let words = shared.withLockUnchecked { s -> VrWords? in
            s.presenter = presenter
            s.stats.presenters += 1
            // The presenter refuses a rate without a mode.
            s.photonLatencyUs = VrDisplay.milliHz[hz].map {
                UInt32((VrPresenter.photonDelayRefreshes / Double($0) * 1e9).rounded())
            } ?? 0
            return s.words
        }
        presenter.say(words)
        let shared = shared, signal = poseSignal, levels = levels
        do {
            try presenter.start(
                refreshHz: hz,
                setLight: takesLevels ? { levels.set($0, then: $1) } : nil,
                onRefresh: { pose, ns, drawn in
                    shared.withLockUnchecked { s in
                        if let pose {
                            s.generations.note(pose.trackingGeneration, at: ns)
                            s.eyeHeightDm.add(Double(pose.position.y) * 10)
                        }
                        (s.refresh, s.refreshed) = ((pose, ns, nil), true)
                        if let drawn { s.firstDrawn(drawn, at: ns, head: pose) }
                    }
                    signal.add(data: 1)
                },
                onEnd: { [weak self] _ in self?.end(.displayGone) })
        } catch {
            sessionLog.warning("start vr presenter: \(error)")
            end(.displayUnavailable)
            return nil
        }
        return presenter
    }

    /// Before a link decodes: has the panel show each of its pictures for whole refreshes. Another
    /// panel rate takes a new presenter, as one that was stopped shows nothing again. The main thread
    /// waits for the display's change, and the headset is black meanwhile. False once the stream has
    /// ended.
    @MainActor
    private func fitPanel(to milliHz: UInt32) -> Bool {
        guard let (optics, now) = panel else { return false }
        let hz = Self.panelRate(showing: milliHz, among: panelRates, now: now)
        guard hz != now else { return true }
        sessionLog.info("vr panel from \(now) to \(hz) Hz for a stream at \(milliHz) mHz")
        parts.takePresenter()?.stop()
        // A new presenter starts in SDR light, and the last link's pictures may have left HDR light.
        return startPresenter(optics, takesLevels: levels.begin(), at: hz) != nil && !isEnded
    }

    /// The panel rate that shows a stream of `milliHz` evenly: `now` if it does, else one of `rates`.
    /// A host grants a panel rate or one over 2 to 4, rounded down. Any other rate leaves the panel as
    /// it is.
    static func panelRate(showing milliHz: UInt32, among rates: [Int], now: Int) -> Int {
        ([now] + rates).first { hz in
            (1...4).contains { (VrDisplay.milliHz[hz] ?? 0) / $0 == milliHz }
        } ?? now
    }

    /// Dials off the control queue, which stays free for an end meanwhile. A dial that lands
    /// after the session is gone is closed as a quit.
    private func dialHost(first: Bool) {
        guard let ask else { return }
        let dial = dial, control = control
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let result = Result { try dial(ask) }
            control.async {
                guard let self else {
                    if case .success(let link) = result { link.close(quit: true) }
                    return
                }
                self.landed(result, first: first)
            }
        }
    }

    /// The control queue. A dial that lands after the end is closed at once.
    private func landed(_ result: Result<VrStreamLink, Error>, first: Bool) {
        let link: VrStreamLink
        switch result {
        case .failure(let error):
            guard !isEnded else { return }
            sessionLog.warning("connect for vr: \(error)")
            if !first, Self.redials(after: error) { redialAfterLoss() } else { end(Self.end(after: error)) }
            return
        case .success(let landed):
            link = landed
        }
        guard !isEnded else {
            link.close(quit: true)
            return
        }
        guard let eye = link.eyeSize else {
            link.close(quit: true)
            end(.hostAnsweredPlain)
            return
        }
        redial.streamed()
        roomScreen.hide()
        let codec = link.codec, offset = link.clockOffsetNs
        shared.withLockUnchecked { s in
            s.link = link
            s.offsetNs = offset
            s.lead = VrLead()
            s.refresh?.hostNs = nil // by the last link's clock offset
            (s.stats.eyeWidth, s.stats.eyeHeight) = eye
            s.stats.codec = codec
        }
        // Only now, so a connect the host turns away takes no controller from another app.
        let shared = shared, signal = poseSignal
        controllers?.open(onReport: {
            shared.withLockUnchecked { $0.reported = true }
            signal.add(data: 1)
        })
        passOutputs(of: link)
        DispatchQueue.main.async { [self, weak link] in
            MainActor.assumeIsolated {
                // An end since then closes the link from the teardown.
                guard let link, !isEnded, fitPanel(to: link.refreshMilliHz) else { return }
                // Not sooner: the room screen is shown on the presenter that stays.
                followLayout(of: link)
                let decoding = link.start(
                    onFrame: { [weak self, weak link] image, renderPose in
                        guard let self, let link else { return }
                        self.frame(image, renderPose, from: link)
                    },
                    onEnd: { [weak self, weak link] how in
                        guard let self, let link else { return }
                        self.control.async { self.streamEnded(link, how) }
                    })
                guard decoding else {
                    end(.displayUnavailable)
                    return
                }
                publish(.streaming)
            }
        }
    }

    /// The app's own rule for a redial that failed (`DialRecovery`, as `SessionModel` reads it
    /// for a lost session): only a host that could not be reached is dialed again.
    static func redials(after error: Error) -> Bool {
        DialRecovery.decide(
            error, wakeDelay: nil, hostName: "", pinned: true, requestAccess: false,
            callerRecovers: true) == .handBack
    }

    static func end(after error: Error) -> VrStreamEnd {
        if case PunktfunkClientError.rejected(let why, let said) = error { return .refused(why, said: said) }
        return .connectFailed
    }

    /// A decoder's callback thread: the frame goes to the presenter with its render pose, the
    /// tracking generation in force at its predicted time and the shape to draw it with.
    private func frame(_ image: ReadyImage, _ renderPose: VrRenderPose?, from link: VrStreamLink) {
        submitLock.withLock {
            let (presenter, generation, shape) = shared.withLockUnchecked { s -> (VrPresenting?, UInt64?, SIMD2<Float>) in
                guard !s.ended, s.link === link else { return (nil, nil, VrShape.flat) }
                gaze.frame(renderPose) // while the link is known to be the live one
                s.stats.framesReceived += 1
                let shape = s.shapes.next(renderPose?.shape)
                guard let renderPose else {
                    s.stats.framesWithoutRenderPose += 1
                    return (s.presenter, nil, shape)
                }
                let predicted = VrClock.uptimeNs(hostNs: renderPose.predictedNs, offsetNs: s.offsetNs)
                let generation = s.generations.generation(at: predicted, guardNs: Self.generationGuardNs)
                if generation == nil { s.stats.framesHeldForGeneration += 1 }
                return (s.presenter, generation, shape)
            }
            presenter?.submit(image, renderPose: renderPose, trackingGeneration: generation, shape: shape)
        }
    }

    /// The pose queue: sends everything once for each refresh, and once for the reports that came
    /// since the last send. Such a state repeats the refresh's head. Once the refresh's moment has
    /// passed it holds the controllers alone: a hand's pose can't be for a moment before its
    /// report. The clock offset is read here, live, and kept for the frames: the send waits on the
    /// connection anyway. The refresh's first state sets its moment on the host's clock for all of
    /// them, because each conversion reads two clocks and comes out some microseconds apart. The
    /// state is stamped the lead before that moment; the button edges keep their own stamps.
    private func sendState() {
        typealias Refresh = (pose: Psvr2Pose?, ns: Int64, hostNs: Int64?)
        let now = Int64(Psvr2Device.now())
        guard let (link, refresh, fresh, lead, photonLatencyUs) = shared.withLockUnchecked({
            s -> (VrStreamLink, Refresh?, Bool, Int64, UInt32)? in
            let (fresh, due) = (s.refreshed, s.refreshed || s.reported)
            (s.refreshed, s.reported) = (false, false)
            guard !s.ended, let link = s.link, due else { return nil }
            return (link, s.refresh.flatMap { fresh || $0.ns > now ? $0 : nil }, fresh, s.lead.ns, s.photonLatencyUs)
        }) else { return }
        let offset = link.clockOffsetNs
        let ns = refresh?.ns ?? now
        let hostNs = refresh?.hostNs ?? VrClock.hostNs(uptimeNs: ns, offsetNs: offset)
        shared.withLockUnchecked { s in
            guard s.link === link else { return }
            s.offsetNs = offset
            if s.refresh?.ns == ns { s.refresh?.hostNs = hostNs }
        }
        var state = refresh.map {
            Self.state($0.pose, hostNs: hostNs &- lead, photonLatencyUs: photonLatencyUs, ipdMM: headset.ipdMM).c
        } ?? .empty
        controllers?.add(to: &state, at: ns, toHostNs: hostNs &- ns)
        gaze.add(to: &state, toHostNs: hostNs &- ns)
        if link.send(state), fresh, refresh?.pose != nil {
            shared.withLockUnchecked { $0.stats.posesSent += 1 }
        }
    }

    /// The head as the wire carries it, stamped `hostNs`, with no controllers and no eyes.
    static func state(_ p: Psvr2Pose?, hostNs: Int64, photonLatencyUs: UInt32, ipdMM: UInt8) -> VrState {
        VrState(
            poseNs: UInt64(clamping: hostNs), photonLatencyUs: photonLatencyUs,
            lensDistanceM: Float(ipdMM) / 1000,
            head: p.map {
                VrBody(
                    position: $0.position, orientation: $0.orientation,
                    linearVelocity: $0.linearVelocity ?? .zero, angularVelocity: $0.angularVelocity ?? .zero)
            })
    }

    /// Passes on what the host wants the controllers to play, each change as it comes, until the
    /// link ends. Then both fall silent: the next link's host numbers its pulses from the start.
    ///
    /// Controller rumble off plays every output with its vibration at zero, so a motor stops, and the
    /// trigger effect stays, as on a gamepad. A pulse lasts up to 10 s without another output, so the
    /// switch is read after each wait of `nextOutput` too.
    private func passOutputs(of link: VrStreamLink) {
        guard let controllers else { return }
        let shared = shared
        outputQueue.async {
            /// Each hand's newest output, until it was played without its vibration.
            var newest: [UInt8: PunktfunkVrOutput] = [:]
            do {
                while shared.withLockUnchecked({ !$0.ended && $0.link === link }) {
                    let output = try link.nextOutput()
                    if let output { newest[output.hand] = output }
                    if GamepadFeedback.rumbleOff {
                        for var still in newest.values {
                            still.amplitude = 0
                            controllers.play(still)
                        }
                        newest = [:]
                    } else if let output {
                        controllers.play(output)
                    }
                }
            } catch {} // the session ended
            for hand in SenseHand.allCases { controllers.play(.silence(hand)) }
        }
    }

    /// Looks at the player's gaze and the host's screen layout every `VrRoomScreenFeed.lookS`, until
    /// the link is gone. The gaze first: a room screen's start blocks.
    private func followLayout(of link: VrStreamLink) {
        control.asyncAfter(deadline: .now() + VrRoomScreenFeed.lookS) { [weak self, weak link] in
            guard let self, let link, shared.withLockUnchecked({ !$0.ended && $0.link === link }) else { return }
            gaze.look()
            roomScreen.look(at: link)
            followLayout(of: link)
        }
    }

    /// The control queue: the link ended by itself. A lost link is dialed again.
    private func streamEnded(_ link: VrStreamLink, _ how: VrStreamEnd) {
        guard parts.detachLink(if: link) != nil else { return }
        roomScreen.linkLost()
        link.close(quit: false)
        if how == .connectionLost { redialAfterLoss() } else { end(how) }
    }

    /// The app's own rule for a lost link: dial again after each wait the redial budget gives,
    /// and call the connection lost once it is spent. The presenter keeps the waiting room up.
    private func redialAfterLoss() {
        guard let wait = redial.next() else {
            end(.connectionLost)
            return
        }
        guard publish(.reconnecting) else { return }
        sessionLog.info("vr link lost, dialing again after \(wait)")
        let (s, atto) = wait.components
        let ns = Int(s) * 1_000_000_000 + Int(atto / 1_000_000_000)
        control.asyncAfter(deadline: .now() + .nanoseconds(ns)) { [weak self] in
            guard let self, !self.isEnded else { return }
            self.dialHost(first: false)
        }
    }

    private var isEnded: Bool { shared.withLockUnchecked { $0.ended } }

    /// Claims the end for `reason`, the first time only, and queues the teardown. A later end keeps
    /// that reason; a stop, or a loss of the headset, only ends its hold.
    private func end(_ reason: VrStreamEnd) {
        let first = shared.withLockUnchecked { s -> Bool in
            defer { s.ended = true }
            if !reason.isShownInHeadset { s.holdsNothing = true }
            return !s.ended
        }
        guard first else {
            if !reason.isShownInHeadset { control.async { self.parts.endHold() } }
            return
        }
        sessionLog.info("vr stream ended reason=\(reason)")
        // Not from the teardown alone: the control queue may be waiting for the main thread, which
        // may be in `waitForControllers`.
        controllers?.close(in: released)
        control.async { self.parts.teardown(reason) }
    }

    private var parts: Parts {
        Parts(shared: shared, control: control, poseSignal: poseSignal, poseQueue: poseQueue,
              submitLock: submitLock, roomScreen: roomScreen, headset: headset, levels: levels, gaze: gaze,
              controllers: controllers, released: released, releaseWaitS: releaseWaitS, holdS: holdS, onState: onState)
    }

    /// What the teardown needs, without the session, so a session released unstopped ends too.
    private struct Parts {
        /// Between two looks at whether a held end is over.
        static let holdStepS = 0.25

        let shared: OSAllocatedUnfairLock<Shared>
        let control: DispatchQueue
        let poseSignal: DispatchSourceUserDataAdd
        let poseQueue: DispatchQueue
        let submitLock: NSLock
        let roomScreen: VrRoomScreenFeed
        let headset: VrHeadsetPort
        let levels: VrLevels
        let gaze: VrGaze
        let controllers: VrControllersPort?
        let released: DispatchGroup
        let releaseWaitS: Double
        let holdS: Double
        let onState: @MainActor (VrStreamState) -> Void

        var placesHands: Bool { shared.withLockUnchecked { $0.hands } }

        /// Takes the link out of `shared`, so no state goes to it, and waits out a send under way.
        /// The gaze goes off. Nil when `link` is given and is not the live one.
        func detachLink(if link: VrStreamLink? = nil) -> VrStreamLink? {
            let detached = shared.withLockUnchecked { s -> VrStreamLink? in
                guard let live = s.link, link == nil || live === link else { return nil }
                s.link = nil
                return live
            }
            poseQueue.sync {}
            if detached != nil { gaze.linkLost() }
            return detached
        }

        /// The control queue, once. `ended` already stops new sends. Gives back the link and the
        /// controllers, then the headset: at once, or after the hold when somebody wears it to read
        /// `reason`.
        func teardown(_ reason: VrStreamEnd) {
            poseSignal.cancel()
            let link = detachLink()
            // The end's words then stand in the waiting room, not on a game that is gone.
            roomScreen.hide()
            // Again: a link that landed as the stream ended opens them after the end's close. Before
            // the link's close, which waits for its threads, so a motor stops at once.
            controllers?.close(in: released)
            let placesHands = placesHands
            let releaseEnd = DispatchTime.now() + releaseWaitS + (placesHands ? VrStreamSession.handsWaitS : 0)
            link?.close(quit: true)
            gaze.end() // before the hold, so no gaze is read while the player reads the end
            let worn = headset.worn
            let holds = shared.withLockUnchecked { s -> Bool in
                guard worn, !s.holdsNothing else { return false }
                s.held = (reason, releaseEnd)
                return true
            }
            guard holds else { return closeHeadset(reason, releaseEnd: releaseEnd) }
            sessionLog.info("vr end shown in the headset")
            report(.ending(reason))
            hold(until: .now() + holdS)
        }

        /// The control queue: keeps the waiting room, which says why the stream ended, until the time
        /// is over or the headset is off. `endHold` ends it sooner.
        private func hold(until end: DispatchTime) {
            guard DispatchTime.now() < end, headset.worn else { return endHold() }
            control.asyncAfter(deadline: .now() + Self.holdStepS) {
                if shared.withLockUnchecked({ $0.held != nil }) { hold(until: end) }
            }
        }

        /// The control queue: gives the headset back if an end is held in it.
        func endHold() {
            let held = shared.withLockUnchecked { s in
                defer { s.held = nil }
                return s.held
            }
            if let held { closeHeadset(held.reason, releaseEnd: held.releaseEnd) }
        }

        /// The presenter, to be stopped: once no submit is under way, and none reaches it any more. It
        /// leaves `shared`, which its `onRefresh` holds, so nothing keeps it after the stop.
        func takePresenter() -> VrPresenting? {
            submitLock.withLock {
                shared.withLockUnchecked { s in
                    defer { s.presenter = nil }
                    return s.presenter
                }
            }
        }

        /// The control queue, once.
        private func closeHeadset(_ reason: VrStreamEnd, releaseEnd: DispatchTime) {
            // On the main thread, after a `startPresenter` already queued there has run.
            let shared = shared
            DispatchQueue.main.sync {
                MainActor.assumeIsolated {
                    guard let presenter = takePresenter() else { return }
                    presenter.stop()
                    let last = presenter.stats()
                    let eyes = shared.withLockUnchecked { s in
                        s.stats.present = last
                        s.stats.eyeHeightM = s.eyeHeightDm.spread.scaled(by: 0.1)
                        return s.stats.eyeHeightM
                    }
                    // Each as count, least/median/most.
                    sessionLog.info("""
                        vr present refreshes=\(last.refreshes) missed=\(last.missedRefreshes) \
                        prediction_ms=\(last.predictionMs.logged) present_lag_ms=\(last.presentLagMs.logged) \
                        pose_age_ms=\(last.poseAgeMs.logged) cpu_ms=\(last.cpuMs.logged) gpu_ms=\(last.gpuMs.logged) \
                        eye_height_m=\(eyes.logged)
                        """)
                    sessionLog.info("vr lead \(shared.withLockUnchecked { $0.leadLog.line })")
                    sessionLog.info("vr shape \(shared.withLockUnchecked { "frames=\($0.stats.framesReceived) \($0.shapes.line)" })")
                }
            }
            levels.restore()
            // The cameras are switched off through the USB session.
            if placesHands { _ = released.wait(timeout: releaseEnd) }
            headset.close()
            // The app may exit once it hears of the end.
            if released.wait(timeout: releaseEnd) == .timedOut {
                sessionLog.warning("vr controllers or cameras not given back in time")
            }
            report(.ended(reason))
        }

        private func report(_ state: VrStreamState) {
            shared.withLockUnchecked { $0.stats.state = state }
            let onState = onState
            DispatchQueue.main.async { MainActor.assumeIsolated { onState(state) } }
        }
    }

    /// Records and reports `state`; false once the stream has ended.
    @discardableResult
    private func publish(_ state: VrStreamState) -> Bool {
        let live = shared.withLockUnchecked { s -> Bool in
            guard !s.ended else { return false }
            s.stats.state = state
            return true
        }
        if live { DispatchQueue.main.async { MainActor.assumeIsolated { self.onState(state) } } }
        return live
    }
}

extension VrDisplay {
    /// The panel's rates below `hz` that the headset's display offers now, the highest first.
    static func rates(below hz: Int) -> [Int] {
        let options = [kCGDisplayShowDuplicateLowResolutionModes: true] as CFDictionary
        let modes = find().flatMap { CGDisplayCopyAllDisplayModes($0, options) as? [CGDisplayMode] } ?? []
        return rates(below: hz, in: modes.map {
            ModeFacts(pixelWidth: $0.pixelWidth, pixelHeight: $0.pixelHeight, width: $0.width,
                      hz: $0.refreshRate, current: false)
        })
    }

    static func rates(below hz: Int, in modes: [ModeFacts]) -> [Int] {
        milliHz.keys.filter { $0 < hz && pick(modes, hz: $0) != nil }.sorted(by: >)
    }
}

/// The tracking generations the refreshes saw, as (moment, generation) at each change: the newest
/// eight. Moments are `CLOCK_UPTIME_RAW` ns, the instants the presenter predicted poses for.
struct VrGenerationLog {
    static let capacity = 8
    private var changes = [(ns: Int64, generation: UInt64)](repeating: (0, 0), count: capacity)
    private var count = 0

    /// Nothing for the generation noted last.
    mutating func note(_ generation: UInt64, at ns: Int64) {
        guard count == 0 || changes[(count - 1) % Self.capacity].generation != generation else { return }
        changes[count % Self.capacity] = (ns, generation)
        count += 1
    }

    /// The generation in force at `ns`: nil before the oldest change kept, and within `guardNs`
    /// of any change kept.
    func generation(at ns: Int64, guardNs: Int64) -> UInt64? {
        let kept = min(count, Self.capacity)
        var found: UInt64?
        for i in 0..<kept {
            let c = changes[(count - kept + i) % Self.capacity]
            let d = ns.subtractingReportingOverflow(c.ns)
            if !d.overflow, d.partialValue.magnitude < guardNs.magnitude { return nil }
            if c.ns <= ns { found = c.generation }
        }
        return found
    }
}

/// The shape each frame of one VR stream is drawn with (`CONTEXT.md`), and what the stream's last log
/// line says of them. A redial goes on with the shape of the frame before it.
struct VrFrameShapes {
    /// What each connect of the stream names.
    let strongest: SIMD2<Float>
    private var last = VrShape.flat
    /// Frames drawn with a shape, and frames drawn flat because the one they named is over the strongest.
    /// A trailer's numbers that are no shape come from the library as flat, and count in neither.
    private var shaped = 0, refused = 0

    init(strongest: SIMD2<Float>) { self.strongest = strongest }

    /// The strongest shape a stream names by itself. At 0.8 the middle gets about 1.5 times the flat
    /// picture's pixels per degree; 1 looks no sharper in the headset and leaves the rim fewer pixels.
    static let preferred = SIMD2<Float>(repeating: 0.8)

    /// `asked` is `PUNKTFUNK_VR_SHAPE`, a diagnostic switch: one number from 0 to 1 for both axes, 0 for
    /// flat. Unset names `preferred`. Anything else names no shape, and the log says so: a flat picture
    /// must not be judged as a shaped one.
    static func strongest(asked: String?) -> SIMD2<Float> {
        guard let asked else { return preferred }
        if let k = Float(asked), (0...1).contains(k) { return SIMD2(repeating: k) }
        sessionLog.warning("no strongest shape from 0 to 1, every picture flat PUNKTFUNK_VR_SHAPE=\(asked)")
        return VrShape.flat
    }

    /// The shape to draw the next frame with. `named` is the one in its trailer. Without a trailer the
    /// frame is taken to have the shape of the frame before.
    mutating func next(_ named: SIMD2<Float>?) -> SIMD2<Float> {
        if let named {
            // Also false for a number that is not finite.
            let reads = (0...strongest.x).contains(named.x) && (0...strongest.y).contains(named.y)
            if !reads { refused += 1 }
            last = reads ? named : VrShape.flat
        }
        if last != VrShape.flat { shaped += 1 }
        return last
    }

    /// Each shape as x,y.
    var line: String {
        func said(_ k: SIMD2<Float>) -> String { String(format: "%.3f,%.3f", k.x, k.y) }
        return "strongest=\(said(strongest)) shaped=\(shaped) refused=\(refused) last=\(said(last))"
    }
}

/// The pose lead of one link (`CONTEXT.md`), following the light delay of each picture's first
/// drawing. It stays 0 for the first `warmup` pictures, then moves one step toward `share` of each
/// delay, so it settles on the median and one odd picture moves it one step. The delay drifts
/// through a whole refresh as the host's and the headset's refreshes beat, then jumps back; the
/// step keeps the player from seeing either.
struct VrLead {
    /// A fast hand that SteamVR carries over the whole delay overshoots, so the lead covers only
    /// part of the delay.
    static let share = 0.7
    static let warmup = 30
    /// At most once a refresh: 0.2 mm for a hand at 2 m/s.
    static let stepNs: Int64 = 100_000
    static let maxNs: Int64 = 60_000_000
    /// A delay outside this is a wrong number.
    static let trueNs: ClosedRange<Int64> = 0...250_000_000

    private(set) var ns: Int64 = 0
    private var pictures = 0

    /// One picture's light delay; false when it can't be true and was left out.
    @discardableResult
    mutating func shown(delayNs: Int64) -> Bool {
        guard Self.trueNs.contains(delayNs) else { return false }
        pictures += 1
        guard pictures > Self.warmup else { return true }
        let aim = min(Int64(Double(delayNs) * Self.share), Self.maxNs)
        ns += min(max(aim - ns, -Self.stepNs), Self.stepNs)
        return true
    }
}

/// The light delay, the lead and the head's error at each picture's first drawing, for one line at
/// the stream's end. The error is the render pose against the head at the light, as drawn and as
/// it would be with no lead: the render pose carried back by the lead along the head's velocities.
/// A median over 100 reads as 100; least and most are exact. Written on the presenter's thread
/// under the session's lock; it never allocates.
final class VrLeadLog: @unchecked Sendable {
    private let delayMs = VrTally.Histogram(), leadMs = VrTally.Histogram()
    private let deg = VrTally.Histogram(), degNoLead = VrTally.Histogram()
    private let cm = VrTally.Histogram(), cmNoLead = VrTally.Histogram()

    func add(delayNs: Int64, leadNs: Int64, render: VrRenderPose, head: Psvr2Pose?) {
        delayMs.add(Double(delayNs) / 1e6)
        leadMs.add(Double(leadNs) / 1e6)
        guard let head else { return }
        let now = Self.error(render.orientation, render.position, head)
        let unled = Self.unled(render, by: leadNs, head)
        let noLead = Self.error(unled.orientation, unled.position, head)
        deg.add(now.deg)
        cm.add(now.cm)
        degNoLead.add(noLead.deg)
        cmNoLead.add(noLead.cm)
    }

    /// Each as count, least/median/most.
    var line: String {
        """
        delay_ms=\(delayMs.spread.logged) lead_ms=\(leadMs.spread.logged) \
        head_deg=\(deg.spread.logged) head_deg_no_lead=\(degNoLead.spread.logged) \
        head_cm=\(cm.spread.logged) head_cm_no_lead=\(cmNoLead.spread.logged)
        """
    }

    static func error(_ q: simd_quatf, _ p: SIMD3<Float>, _ head: Psvr2Pose) -> (deg: Double, cm: Double) {
        let dot = min(abs(simd_dot(q.vector, head.orientation.vector)), 1)
        return (Double(2 * acos(dot)) * 180 / .pi, Double(simd_distance(p, head.position)) * 100)
    }

    /// `render` carried back by `leadNs` along the head's velocities, about the tracking axes.
    static func unled(_ render: VrRenderPose, by leadNs: Int64, _ head: Psvr2Pose)
        -> (orientation: simd_quatf, position: SIMD3<Float>) {
        let t = Float(leadNs) / 1e9
        let w = head.angularVelocity ?? .zero, v = head.linearVelocity ?? .zero
        let back = simd_length(w) > 0 ? simd_quatf(angle: -simd_length(w) * t, axis: simd_normalize(w))
            : simd_quatf(ix: 0, iy: 0, iz: 0, r: 1)
        return (back * render.orientation, render.position - v * t)
    }
}

/// This Mac's `CLOCK_UPTIME_RAW`, which the tracker and the presenter count in, against the host's
/// session clock, which pose sample times and render poses count in: this Mac's `CLOCK_REALTIME`
/// plus the connection's clock offset. Wrapping: a host's value never traps.
enum VrClock {
    static func hostNs(uptimeNs: Int64, offsetNs: Int64, realNow: Int64 = realtimeNowNs(),
                       upNow: Int64 = Int64(Psvr2Device.now())) -> Int64 {
        uptimeNs &- upNow &+ realNow &+ offsetNs
    }

    static func uptimeNs(hostNs: UInt64, offsetNs: Int64, realNow: Int64 = realtimeNowNs(),
                         upNow: Int64 = Int64(Psvr2Device.now())) -> Int64 {
        Int64(bitPattern: hostNs) &- offsetNs &- realNow &+ upNow
    }
}
#endif
