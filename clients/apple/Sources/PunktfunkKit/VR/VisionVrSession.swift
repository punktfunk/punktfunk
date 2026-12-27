// One VR stream on a Vision Pro, from the waiting room to its end: the dial once the headset is
// described, the frames into the presenter, the VR state out at each refresh, the card's words, the
// redials and the end. `VisionVrSpace.swift` adds ARKit, the controllers and the immersive space's layer.
//
// `VrStreamSession` is the Mac's. The two share their rules, the link and the words, and no state.

#if os(macOS) || os(visionOS)
import Foundation
import os
import PunktfunkCore
import simd

private let sessionLog = ClientLog(category: "vr")

/// A VR stream: `start` shows the waiting room and connects once the presenter has described the headset;
/// `stop` ends it. It holds itself from `start` to its end.
///
/// Threads. The control queue owns the state, the card's words, the redials and the room screen: each
/// landed dial, each link's end, the look every `lookS`, the one at the host's screen layout and the teardown
/// run there. The main thread runs the presenter's `start`, `say` and `stop`, the link's `start`, the gamepads
/// and the caller's `onEnd`. The presenter's render thread calls `onRefresh`, which stores the pose under `shared`'s
/// lock and signals the pose queue. That queue alone sends states and adds the controllers to them, so no
/// send waits on the render thread. Frames come on a decoder's callback thread, the room screen's pictures on
/// another's. The controllers report on queues of their own, which only signal the pose queue. The output
/// queue waits for what they shall play.
///
/// An end comes from any of them or from `stop`. The first one claims it under `shared`'s lock, and from
/// then on no state, frame or output passes. Nothing waits on a callback.
public final class VisionVrSession: @unchecked Sendable {
    /// Opens a connection at `width` × `height` and the headset's rate that asks for `headset`. Called off
    /// the main thread for the first connect and for each redial.
    public typealias Dial = @Sendable (
        _ headset: VrHeadset, _ width: UInt32, _ height: UInt32, _ refreshMilliHz: UInt32
    ) throws -> PunktfunkConnection

    /// One eye of the stream. The PS VR2's panel size: hosts encode two of them side by side at 90 Hz and
    /// more. What a Vision Pro decodes in a refresh is not measured, so its size may change with that.
    static let eye: (width: UInt32, height: UInt32) = (2000, 2040)

    /// A frame predicted this close to a tracking generation's start is held, not turned: a render pose rests
    /// on poses sent a network round trip, up to about 200 ms, around its predicted time. A held frame costs
    /// at most `VrFrameRule.heldS`; a turn by a pose from another origin is a visible jump.
    static let generationGuardNs: Int64 = 250_000_000

    /// Between two looks at whether pictures arrive and at what the host says.
    static let lookS = 1.0
    /// How many looks a notice of the host covers the game for: time to find it and to read four lines.
    static let noticeLooks = 15
    /// How many looks a stream that nobody sees lasts: time to answer an alert of the system or to put the
    /// headset back on. The app's sound can keep it running behind others, and the host can't tell.
    static let unseenLooks = 60

    enum State: Equatable {
        case connecting, streaming, reconnecting
        case ended(VrStreamEnd)
    }

    /// Whether pictures arrive on the newest link.
    enum Pictures {
        /// The stream has had none yet.
        case awaited
        case arriving
        /// None came since the last look, or none since the last link.
        case stopped
    }

    private struct Shared {
        var ended = false
        var link: VrStreamLink?
        /// The newest refresh: the head's pose, if it has one, and the moment it is for; on the host's clock
        /// too, once a state on this link has carried it.
        var refresh: (pose: VrHeadPose?, ns: Int64, hostNs: Int64?)?
        /// What came since the last send.
        var refreshed = false, reported = false
        var generations = VrGenerationLog()
        /// The live link's clock offset, read when it lands and again before each send.
        var offsetNs: Int64 = 0
        var lead = VrLead()
        var shapes = VrFrameShapes(strongest: VrFrameShapes.preferred)
        var lensDistanceM: Float = 0
        /// Refreshes with a head pose: the system shows none without.
        var seen = 0
        /// Frames so far, and those with a render pose but no tracking generation: held, not turned.
        var frames = 0, held = 0
    }

    private let host: String
    private let presenter: VrSpacePresenting
    private let controllers: VisionVrControllers?
    private let pads: VisionVrPads?
    private let dial: (VrHeadset, UInt32, UInt32, UInt32) throws -> VrStreamLink
    private let redial: VrRedialPolicy
    private let notice: (VrStreamLink) -> String?
    private let lookS: Double
    private let onEnd: @MainActor (VrStreamEnd) async -> Void
    private let control = DispatchQueue(label: "io.unom.punktfunk.vr-session")
    private let poseQueue = DispatchQueue(label: "io.unom.punktfunk.vr-pose", qos: .userInteractive)
    private let poseSignal: DispatchSourceUserDataAdd
    private let outputQueue = DispatchQueue(label: "io.unom.punktfunk.vr-output", qos: .userInteractive)
    private let shared = OSAllocatedUnfairLock(uncheckedState: Shared())
    /// Calls `submit` from one thread at a time, as the presenter asks. Taken before `shared`.
    private let submitLock = NSLock()

    // The control queue's.
    /// Shows a flat game of the host. It stays while the link is lost, and goes when the next one lands or the
    /// stream ends.
    private let roomScreen: VrRoomScreenFeed
    private var started = false
    private var headset: VrHeadset?
    private var state = State.connecting
    private var pictures = Pictures.awaited
    /// What had come at the last look.
    private var counted = (seen: 0, frames: 0)
    /// The looks in a row, up to the last one, in which nobody saw anything: the system pauses the space
    /// behind an alert of its own, for one.
    private var unseen = 0
    private var words: VrWords?
    private var said: (notice: String?, looksLeft: Int) = (nil, 0)

    /// `onEnd` runs once, on the main thread, with the link and the controllers given back. The presenter
    /// draws the waiting room and the end's words until it returns.
    init(host: String, presenter: VrSpacePresenting, controllers: VisionVrControllers?, pads: VisionVrPads?,
         dial: @escaping (_ headset: VrHeadset, _ width: UInt32, _ height: UInt32, _ refreshMilliHz: UInt32) throws -> VrStreamLink,
         redial: VrRedialPolicy, lookS: Double = VisionVrSession.lookS,
         notice: @escaping (VrStreamLink) -> String? = { ($0 as? VrConnectionLink)?.connection.launchNotice },
         onEnd: @escaping @MainActor (VrStreamEnd) async -> Void) {
        (self.host, self.presenter, self.controllers, self.pads, self.dial) = (host, presenter, controllers, pads, dial)
        (self.redial, self.lookS, self.notice, self.onEnd) = (redial, lookS, notice, onEnd)
        roomScreen = VrRoomScreenFeed(control: control) { presenter }
        poseSignal = DispatchSource.makeUserDataAddSource(queue: poseQueue)
        poseSignal.setEventHandler { [weak self] in self?.sendState() }
        poseSignal.activate()
    }

    // MARK: From the caller, on any thread

    /// Shows the waiting room and connects. Once.
    public func start() {
        control.async { [self] in
            guard !started, !isEnded else { return }
            started = true
            updateCard()
            lookLater()
            DispatchQueue.main.async { MainActor.assumeIsolated { self.present() } }
        }
    }

    public func stop() { end(.stopped) }

    /// The wearer recentred.
    public func recentred() { if !isEnded { presenter.recentred() } }

    /// Whether the app is active. While it is not, the system's own windows have the controllers, so the host's
    /// game gets every button let go: at once, as no refresh may come to carry it. One call at a time.
    public func setActive(_ isActive: Bool) {
        guard !isEnded else { return }
        if let pads { DispatchQueue.main.async { MainActor.assumeIsolated { pads.setActive(isActive) } } }
        if isActive {
            controllers?.resume()
            return
        }
        controllers?.pause()
        shared.withLockUnchecked { $0.reported = true }
        poseSignal.add(data: 1)
    }

    /// The system stopped tracking the controllers.
    func trackControllersAgain() { if !isEnded { controllers?.trackAgain() } }

    /// The wearer allowed the controllers' tracking.
    func controllerTrackingAllowed() { if !isEnded { controllers?.trackingAllowed() } }

    /// The space can't show anything, or stopped being able to.
    public func spaceFailed() { end(shared.withLockUnchecked { $0.seen } > 0 ? .spaceClosed : .spaceUnavailable) }

    // MARK: Start and dial

    @MainActor
    private func present() {
        guard !isEnded else { return }
        let shared = shared, signal = poseSignal
        presenter.start(
            onHeadset: { headset in self.control.async { self.described(headset) } },
            onRefresh: { pose, ns, drawn in
                shared.withLockUnchecked { s in
                    if let pose {
                        s.generations.note(pose.trackingGeneration, at: ns)
                        s.seen += 1
                    }
                    (s.refresh, s.refreshed) = ((pose, ns, nil), true)
                    // By the offset the stamps go by, so an error in the offset counts as delay.
                    if let drawn {
                        s.lead.shown(delayNs: ns &- VrClock.uptimeNs(hostNs: drawn.predictedNs, offsetNs: s.offsetNs))
                    }
                }
                signal.add(data: 1)
            },
            onEnd: { self.end(.spaceClosed) })
    }

    /// The control queue.
    private func described(_ headset: VrHeadset) {
        guard !isEnded else { return }
        self.headset = headset
        shared.withLockUnchecked { s in
            s.shapes = VrFrameShapes(strongest: headset.strongestShape)
            s.lensDistanceM = headset.rightEyeOffset.x - headset.leftEyeOffset.x
        }
        dialHost(first: true)
    }

    /// Dials off the control queue, which stays free for an end meanwhile.
    private func dialHost(first: Bool) {
        guard let headset else { return }
        DispatchQueue.global(qos: .userInitiated).async { [self] in
            let result = Result { try dial(headset, Self.eye.width * 2, Self.eye.height, headset.refreshMilliHz[0]) }
            control.async { self.landed(result, first: first) }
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
        case .success(let landed): link = landed
        }
        guard !isEnded else { return link.close(quit: true) }
        guard link.eyeSize != nil else {
            link.close(quit: true)
            return end(.hostAnsweredPlain)
        }
        if let asked = headset?.refreshMilliHz[0], link.refreshMilliHz != asked {
            // visionOS lets no app switch the display's rate, so nothing else follows from it.
            sessionLog.info("vr host streams at \(link.refreshMilliHz) mHz, asked for \(asked)")
        }
        redial.streamed()
        roomScreen.hide()
        let offset = link.clockOffsetNs
        shared.withLockUnchecked { s in
            (s.link, s.offsetNs, s.lead) = (link, offset, VrLead())
            s.refresh?.hostNs = nil // by the last link's clock offset
        }
        // Only now, so a connect the host turns away takes no controller.
        let shared = shared, signal = poseSignal
        controllers?.open(onReport: {
            shared.withLockUnchecked { $0.reported = true }
            signal.add(data: 1)
        })
        passOutputs(of: link)
        followLayout(of: link)
        DispatchQueue.main.async { [self, weak link] in
            MainActor.assumeIsolated {
                // The teardown of an end since then closes the link.
                guard let link, !isEnded else { return }
                let decodes = link.start(
                    onFrame: { [self, weak link] image, pose in if let link { frame(image, pose, from: link) } },
                    onEnd: { [self, weak link] how in
                        control.async { if let link { self.streamEnded(link, how) } }
                    })
                guard decodes else { return end(.spaceUnavailable) }
                pads?.start(on: link) { [weak self] in self?.stop() }
                control.async { if self.isLive(link) { self.enter(.streaming) } }
            }
        }
    }

    /// The app's own rule for a redial that failed: only a host that could not be reached is dialed again.
    static func redials(after error: Error) -> Bool {
        DialRecovery.decide(
            error, wakeDelay: nil, hostName: "", pinned: true, requestAccess: false, callerRecovers: true) == .handBack
    }

    static func end(after error: Error) -> VrStreamEnd {
        if case PunktfunkClientError.rejected(let why, let said) = error { return .refused(why, said: said) }
        return .connectFailed
    }

    // MARK: The stream

    /// A decoder's callback thread: the frame goes to the presenter with its render pose, the tracking
    /// generation in force at its predicted time and the shape to draw it with.
    private func frame(_ image: ReadyImage, _ renderPose: VrRenderPose?, from link: VrStreamLink) {
        submitLock.withLock {
            let how = shared.withLockUnchecked { s -> (generation: UInt64?, shape: SIMD2<Float>)? in
                guard !s.ended, s.link === link else { return nil }
                s.frames += 1
                let shape = s.shapes.next(renderPose?.shape)
                guard let renderPose else { return (nil, shape) }
                let predicted = VrClock.uptimeNs(hostNs: renderPose.predictedNs, offsetNs: s.offsetNs)
                let generation = s.generations.generation(at: predicted, guardNs: Self.generationGuardNs)
                if generation == nil { s.held += 1 }
                return (generation, shape)
            }
            guard let how else { return }
            presenter.submit(image, renderPose: renderPose, trackingGeneration: how.generation, shape: how.shape)
        }
    }

    /// The pose queue: sends everything once for each refresh, and once for the reports that came since the
    /// last send. Such a state repeats the refresh's head. Once the refresh's moment has passed it holds the
    /// controllers alone: a hand's pose can't be for a moment before its report. The refresh's first state
    /// sets its moment on the host's clock for all of them, because each conversion reads two clocks and
    /// comes out some microseconds apart. The state is stamped the lead before that moment.
    private func sendState() {
        typealias Refresh = (pose: VrHeadPose?, ns: Int64, hostNs: Int64?)
        let now = VrClock.uptimeNowNs()
        guard let (link, refresh, lead, lensDistanceM) = shared.withLockUnchecked({
            s -> (VrStreamLink, Refresh?, Int64, Float)? in
            let (fresh, due) = (s.refreshed, s.refreshed || s.reported)
            (s.refreshed, s.reported) = (false, false)
            guard !s.ended, let link = s.link, due else { return nil }
            return (link, s.refresh.flatMap { fresh || $0.ns > now ? $0 : nil }, s.lead.ns, s.lensDistanceM)
        }) else { return }
        // Read here, live, and kept for the frames: the send waits on the connection anyway.
        let offset = link.clockOffsetNs
        let ns = refresh?.ns ?? now
        let hostNs = refresh?.hostNs ?? VrClock.hostNs(uptimeNs: ns, offsetNs: offset)
        shared.withLockUnchecked { s in
            guard s.link === link else { return }
            s.offsetNs = offset
            if s.refresh?.ns == ns { s.refresh?.hostNs = hostNs }
        }
        // No photon latency: the system does not tell when a picture lights.
        var state = refresh.map {
            VrState(poseNs: UInt64(clamping: hostNs &- lead), lensDistanceM: lensDistanceM, head: $0.pose?.body).c
        } ?? .empty
        controllers?.add(to: &state, at: ns, toHostNs: hostNs &- ns)
        _ = link.send(state)
    }

    /// Passes on what the host wants the controllers to play, each change as it comes, until the link ends.
    /// Then both fall silent: the next link's host numbers its pulses from the start.
    ///
    /// Controller rumble off plays every output with its vibration at zero, so a motor stops. A pulse lasts up
    /// to 10 s without another output, so the switch is read after each wait of `nextOutput` too.
    private func passOutputs(of link: VrStreamLink) {
        guard let controllers else { return }
        outputQueue.async { [self] in
            /// Each hand's newest output, until it was played without its vibration.
            var newest: [UInt8: PunktfunkVrOutput] = [:]
            do {
                while isLive(link) {
                    let output = try link.nextOutput()
                    guard isLive(link) else { break }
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
            } catch {} // the link is closed
            // At the stream's end the controllers' own close does this.
            if !isEnded { SenseHand.allCases.forEach { controllers.play(.silence($0)) } }
        }
    }

    /// Looks at the host's screen layout every `VrRoomScreenFeed.lookS`, until the link is gone.
    private func followLayout(of link: VrStreamLink) {
        control.asyncAfter(deadline: .now() + VrRoomScreenFeed.lookS) { [weak self, weak link] in
            guard let self, let link, isLive(link) else { return }
            roomScreen.look(at: link)
            followLayout(of: link)
        }
    }

    // MARK: The end of a link and of the stream

    /// The control queue: the link ended by itself. A lost link is dialed again.
    private func streamEnded(_ link: VrStreamLink, _ how: VrStreamEnd) {
        guard detachLink(if: link) != nil else { return }
        roomScreen.linkLost()
        stopPads()
        link.close(quit: false)
        if how == .connectionLost { redialAfterLoss() } else { end(how) }
    }

    /// The app's own rule for a lost link: dial again after each wait the redial budget gives, and call the
    /// connection lost once it is spent. The waiting room stays.
    private func redialAfterLoss() {
        guard let wait = redial.next() else { return end(.connectionLost) }
        enter(.reconnecting)
        sessionLog.info("vr link lost, dialing again after \(wait)")
        let (s, atto) = wait.components
        control.asyncAfter(deadline: .now() + .nanoseconds(Int(s) * 1_000_000_000 + Int(atto / 1_000_000_000))) {
            if !self.isEnded { self.dialHost(first: false) }
        }
    }

    /// The control queue. The host hears what the gamepads let go over the link, so before that closes.
    private func stopPads() {
        guard let pads else { return }
        DispatchQueue.main.sync { MainActor.assumeIsolated { pads.stop() } }
    }

    private var isEnded: Bool { shared.withLockUnchecked { $0.ended } }
    private func isLive(_ link: VrStreamLink) -> Bool { shared.withLockUnchecked { !$0.ended && $0.link === link } }

    /// Takes the link out of `shared`, so no state goes to it, and waits out a send under way. Nil when
    /// `link` is given and is not the live one.
    private func detachLink(if link: VrStreamLink? = nil) -> VrStreamLink? {
        let detached = shared.withLockUnchecked { s -> VrStreamLink? in
            guard let live = s.link, link == nil || live === link else { return nil }
            s.link = nil
            return live
        }
        poseQueue.sync {}
        return detached
    }

    /// Claims the end for `reason`, the first time only, and queues the teardown.
    private func end(_ reason: VrStreamEnd) {
        let first = shared.withLockUnchecked { s -> Bool in
            defer { s.ended = true }
            return !s.ended
        }
        guard first else { return }
        sessionLog.info("vr stream ended reason=\(reason)")
        control.async { self.teardown(reason) }
    }

    /// The control queue, once. `ended` already stops new sends, frames and outputs.
    private func teardown(_ reason: VrStreamEnd) {
        poseSignal.cancel()
        let link = detachLink()
        // The end's words then stand in the waiting room, not on a game that is gone.
        roomScreen.hide()
        enter(.ended(reason))
        // Before the link's close, which waits for its threads, so a motor stops at once. Nobody waits for the
        // group: the app stays, and before the system may suspend it a pause has stopped the motors.
        controllers?.close(in: DispatchGroup())
        stopPads()
        link?.close(quit: true)
        // The last wait for an output is over with the link, and a frame under way is the last one.
        outputQueue.sync {}
        submitLock.withLock {}
        Task { @MainActor in
            await onEnd(reason)
            presenter.stop()
            logEnd()
        }
    }

    /// Each as count, least/median/most.
    private func logEnd() {
        let last = presenter.stats()
        let (lines, frames, held) = shared.withLockUnchecked { ($0.shapes.line, $0.frames, $0.held) }
        sessionLog.info("""
            vr present refreshes=\(last.refreshes) presented=\(last.presented) dropped=\(last.dropped) \
            missed=\(last.missedRefreshes) no_pose=\(last.noPose) prediction_ms=\(last.predictionMs.logged) \
            cpu_ms=\(last.cpuMs.logged) gpu_ms=\(last.gpuMs.logged)
            """)
        sessionLog.info("vr shape frames=\(frames) held=\(held) \(lines)")
    }

    // MARK: The card, on the control queue

    private func enter(_ state: State) {
        // Nothing comes after an end.
        if case .ended = self.state { return }
        self.state = state
        // The next link's pictures count anew. SteamVR runs already when the last link had some.
        if state == .reconnecting {
            counted.frames = shared.withLockUnchecked { $0.frames }
            pictures = counted.frames > 0 ? .stopped : .awaited
        }
        updateCard()
    }

    private func lookLater() {
        control.asyncAfter(deadline: .now() + lookS) { [weak self] in
            guard let self, !isEnded else { return }
            look()
            lookLater()
        }
    }

    /// A look now, and `then` on the main thread once its words are there. For the tests, whose own looks come
    /// too late to matter.
    func lookNow(then: @escaping @Sendable () -> Void) {
        control.async { [self] in
            if !isEnded { look() }
            DispatchQueue.main.async(execute: then)
        }
    }

    private func look() {
        let (now, link) = shared.withLockUnchecked { ((seen: $0.seen, frames: $0.frames), $0.link) }
        let (last, wasSeen) = (counted, unseen == 0)
        counted = now
        unseen = counted.seen > last.seen ? 0 : unseen + 1
        if unseen >= Self.unseenLooks { return end(counted.seen > 0 ? .spaceClosed : .spaceUnavailable) }
        // While nobody sees them, pictures may stay away and no notice is read. They take a moment to come back.
        guard unseen == 0, wasSeen else { return }
        // Alone on its card: below a headline the notice waits with the picture.
        if let words, words.overGame, words.headline == nil { said.looksLeft -= 1 }
        let heard = link.flatMap(notice)
        if heard != said.notice { said = (heard, Self.noticeLooks) }
        if counted.frames > last.frames { pictures = .arriving } else if pictures == .arriving { pictures = .stopped }
        updateCard()
    }

    /// Hands the presenter its words when they changed: each change is drawn once.
    private func updateCard() {
        let present = presenter.stats()
        let words = Self.words(
            state, pictures: pictures,
            roomScreen: present.roomScreenWaitS == nil ? nil : present.roomScreenIsStale ? .stopped : .arriving,
            notice: said.notice, overGame: said.looksLeft > 0, host: host)
        guard words != self.words else { return }
        self.words = words
        DispatchQueue.main.async { [presenter] in MainActor.assumeIsolated { presenter.say(words) } }
    }

    /// What the card says, as the Mac's does. Only the host's notice may cover pictures that arrive, while
    /// `overGame` allows it; without pictures it stands below the headline. While the room screen shows,
    /// `roomScreen` tells of its pictures: they are the ones the wearer waits for, and it would hide every
    /// card that is not over it.
    static func words(_ state: State, pictures: Pictures, roomScreen: Pictures?, notice: String?, overGame: Bool,
                      host: String) -> VrWords? {
        var words = words(state, pictures: roomScreen ?? pictures, notice: notice, overGame: overGame, host: host)
        if roomScreen != nil { words?.overGame = true }
        return words
    }

    private static func words(_ state: State, pictures: Pictures, notice: String?, overGame: Bool, host: String) -> VrWords? {
        switch (state, pictures) {
        case (.connecting, _): VrWords(headline: L10n.dialConnectingTo(host: host))
        case (.streaming, .awaited): VrWords(headline: String(localized: L10n.appleVrStarting), body: notice)
        case (.streaming, .stopped): VrWords(headline: L10n.appleVrWaitingPicture(host: host), body: notice)
        case (.streaming, .arriving): overGame ? notice.map { VrWords(body: $0, overGame: true) } : nil
        case (.reconnecting, _): VrWords(headline: String(localized: L10n.noticeReconnecting))
        case (.ended(let end), _): end.message(host: host).map { VrWords(body: $0) }
        }
    }
}
#endif
