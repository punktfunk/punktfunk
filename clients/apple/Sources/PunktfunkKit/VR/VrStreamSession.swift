// One VR stream on the Mac: the PS VR2 on USB feeding the head tracker, the VR presenter on the
// headset's display, and a connection that asked for VR on the normal decode path. The waiting
// room shows from the first refresh and through every stall. A plain answer never reaches it.

#if os(macOS)
import Foundation
import os

/// Where a VR stream is.
public enum VrStreamState: Sendable, Equatable {
    case openingHeadset
    /// The waiting room shows while the connect is under way.
    case connecting
    case streaming
    /// The link was lost; the waiting room shows while the redial budget lasts.
    case reconnecting
    case ended(VrStreamEnd)
}

/// Why a VR stream ended.
public enum VrStreamEnd: Sendable, Equatable {
    /// The caller stopped it.
    case stopped
    /// The headset did not open on USB: absent, held by another process, or silent.
    case headsetUnavailable
    /// The headset left USB or stopped reporting.
    case headsetLeft
    /// The presenter did not take the headset's display.
    case displayUnavailable
    /// The headset's display went away.
    case displayGone
    /// The host answered without VR.
    case hostAnsweredPlain
    /// The first connect did not come up.
    case connectFailed
    /// The link was lost and the redial budget is spent.
    case connectionLost
    /// The host ended the session.
    case hostEnded
}

/// What a VR stream has counted since it started, for a HUD.
public struct VrStreamStats: Equatable {
    public var state: VrStreamState = .openingHeadset
    /// Each eye's render size as the host answered; zero before a VR answer.
    public var eyeWidth: UInt32 = 0
    public var eyeHeight: UInt32 = 0
    public var codec: VideoCodec?
    public var framesReceived = 0
    public var framesWithoutRenderPose = 0
    /// Frames with a render pose but no tracking generation: held, not turned.
    public var framesHeldForGeneration = 0
    public var posesSent = 0
    public var present = VrPresentStats()
}

private let sessionLog = ClientLog(category: "vr")

/// A VR stream: `start` opens the headset, shows the waiting room and connects; `stop` ends it.
///
/// Threads: `start`'s steps, each landed dial, each stream end and the teardown run on one
/// serial queue. The headset's `onGone` arrives on the USB queue, the presenter's `onEnd` on the
/// main thread, the link's `onEnd` on its pump thread and frames on a decoder's callback thread.
/// Each end, from any of them or `stop`, claims the one end under `shared`'s lock and queues the
/// teardown; nothing waits on a callback, so `stop` and a callback ending the stream at once
/// cannot deadlock. The teardown stops the poses, closes the connection, stops the presenter on
/// the main thread (do not block the main thread on an end) and closes the USB session.
///
/// `onRefresh` runs on the presenter's real-time thread: it stores the pose and signals the pose
/// queue, which sends it, so no datagram send ever waits on that thread.
public final class VrStreamSession: @unchecked Sendable {
    /// Opens a connection at `width` × `height` and `refreshHz` that asks for `headset`. Called
    /// off the main thread for the first connect and for each redial.
    public typealias Dial = @Sendable (
        _ headset: VrHeadset, _ width: UInt32, _ height: UInt32, _ refreshHz: UInt32
    ) throws -> PunktfunkConnection

    /// A frame predicted this close to a tracking generation change is held, not turned. A new
    /// generation's first pose reaches a refresh up to 28 ms after the tracker restarts (one
    /// pose report at 60 a second, one refresh at 90 Hz), and a render pose rests on poses sent
    /// around its predicted time, a network round trip and the host's prediction apart. A held
    /// frame costs at most `VrFrameRule.heldS`; a turn by a pose in other axes is a visible jump.
    static let generationGuardNs: Int64 = 100_000_000

    private let refreshHz: Int
    private let headset: VrHeadsetPort
    private let makePresenter: (Psvr2Optics) -> VrPresenting?
    private let dial: (VrHeadset) throws -> VrStreamLink
    private let redial: VrRedialPolicy
    private let onState: @MainActor (VrStreamState) -> Void
    private let control = DispatchQueue(label: "io.unom.punktfunk.vr-session")
    private let poseQueue = DispatchQueue(label: "io.unom.punktfunk.vr-pose", qos: .userInteractive)
    private let poseSignal: DispatchSourceUserDataAdd
    private let shared = OSAllocatedUnfairLock(uncheckedState: Shared())
    /// Calls `submit` from one thread at a time, as the presenter asks.
    private let submitLock = NSLock()
    /// Frame shown to light leaving the panel, as the presenter predicts poses for it.
    private let photonLatencyUs: UInt32
    private var started = false // the control queue's
    private var ask: VrHeadset? // set before the first dial, read by every dial

    private struct Shared {
        var ended = false
        var stats = VrStreamStats()
        var presenter: VrPresenting?
        var link: VrStreamLink?
        /// The newest refresh's pose and the moment it was predicted for, until sent.
        var pose: (pose: Psvr2Pose, ns: Int64)?
        var generations = VrGenerationLog()
    }

    /// Nil when the core cannot make a head tracker.
    public convenience init?(
        refreshHz: Int, dial: @escaping Dial,
        onState: @escaping @MainActor (VrStreamState) -> Void
    ) {
        guard let headset = Psvr2Headset() else { return nil }
        let (w, h) = (UInt32(VrDisplay.panelWidth), UInt32(VrDisplay.panelHeight))
        self.init(
            refreshHz: refreshHz, headset: headset,
            makePresenter: { VrPresenter(tracker: headset.tracker, optics: $0) },
            dial: { VrConnectionLink(try dial($0, w, h, UInt32(refreshHz))) },
            redial: RedialBudget(), onState: onState)
    }

    init(
        refreshHz: Int, headset: VrHeadsetPort,
        makePresenter: @escaping (Psvr2Optics) -> VrPresenting?,
        dial: @escaping (VrHeadset) throws -> VrStreamLink, redial: VrRedialPolicy,
        onState: @escaping @MainActor (VrStreamState) -> Void
    ) {
        self.refreshHz = refreshHz
        self.headset = headset
        self.makePresenter = makePresenter
        self.dial = dial
        self.redial = redial
        self.onState = onState
        photonLatencyUs = UInt32((VrPresenter.photonDelayRefreshes / Double(refreshHz) * 1e6).rounded())
        poseSignal = DispatchSource.makeUserDataAddSource(queue: poseQueue)
        poseSignal.setEventHandler { [weak self] in self?.sendPose() }
        poseSignal.activate()
    }

    /// Opens the headset, starts the waiting room, then connects. Any thread; once.
    public func start() {
        control.async { [self] in
            guard !started else { return }
            started = true
            guard publish(.openingHeadset) else { return }
            let optics: Psvr2Optics
            do {
                optics = try headset.open(onGone: { [weak self] in self?.end(.headsetLeft) })
            } catch {
                sessionLog.warning("open vr headset: \(error)")
                end(.headsetUnavailable)
                return
            }
            DispatchQueue.main.async { MainActor.assumeIsolated { self.startPresenter(optics) } }
        }
    }

    /// Ends the stream. Any thread; a second end changes nothing.
    public func stop() { end(.stopped) }

    public func stats() -> VrStreamStats {
        let (stats, presenter) = shared.withLockUnchecked { ($0.stats, $0.presenter) }
        var out = stats
        out.present = presenter?.stats() ?? VrPresentStats()
        return out
    }

    @MainActor
    private func startPresenter(_ optics: Psvr2Optics) {
        guard !isEnded else { return }
        guard let presenter = makePresenter(optics) else {
            sessionLog.warning("start vr presenter: no Metal device")
            end(.displayUnavailable)
            return
        }
        shared.withLockUnchecked { $0.presenter = presenter }
        let shared = shared, signal = poseSignal
        var lastGeneration: UInt64? // the refresh thread's
        do {
            try presenter.start(
                refreshHz: refreshHz,
                onRefresh: { pose, ns in
                    let changed = pose.trackingGeneration != lastGeneration
                    lastGeneration = pose.trackingGeneration
                    shared.withLockUnchecked { s in
                        if changed { s.generations.note(pose.trackingGeneration, at: ns) }
                        s.pose = (pose, ns)
                    }
                    signal.add(data: 1)
                },
                onEnd: { [weak self] _ in self?.end(.displayGone) })
        } catch {
            sessionLog.warning("start vr presenter: \(error)")
            end(.displayUnavailable)
            return
        }
        guard publish(.connecting) else { return }
        // Only the session's own rate: the presenter follows no change of it.
        ask = optics.headset(refreshMilliHz: [UInt32(refreshHz) * 1000])
        dialHost(first: true)
    }

    /// Dials off the control queue, which stays free for an end meanwhile.
    private func dialHost(first: Bool) {
        guard let ask else { return }
        DispatchQueue.global(qos: .userInitiated).async { [self] in
            let result = Result { try dial(ask) }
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
            if first { end(.connectFailed) } else { redialAfterLoss() }
            return
        case .success(let landed):
            link = landed
        }
        guard !isEnded else {
            link.close()
            return
        }
        guard let eye = link.eyeSize else {
            link.close()
            end(.hostAnsweredPlain)
            return
        }
        redial.streamed()
        let codec = link.codec
        shared.withLockUnchecked { s in
            s.link = link
            (s.stats.eyeWidth, s.stats.eyeHeight) = eye
            s.stats.codec = codec
        }
        DispatchQueue.main.async { [self, weak link] in
            MainActor.assumeIsolated {
                // An end since then closes the link from the teardown.
                guard let link, !isEnded else { return }
                link.start(
                    onFrame: { [weak self, weak link] image, renderPose in
                        guard let self, let link else { return }
                        self.frame(image, renderPose, from: link)
                    },
                    onEnd: { [weak self, weak link] lost in
                        guard let self, let link else { return }
                        self.control.async { self.streamEnded(link, lost: lost) }
                    })
                publish(.streaming)
            }
        }
    }

    /// A decoder's callback thread: the frame goes to the presenter with its render pose and the
    /// tracking generation in force at its predicted time.
    private func frame(_ image: ReadyImage, _ renderPose: VrRenderPose?, from link: VrStreamLink) {
        let predicted = renderPose.map { VrClock.uptimeNs(hostNs: $0.predictedNs, offsetNs: link.clockOffsetNs) }
        let (presenter, generation) = shared.withLockUnchecked { s -> (VrPresenting?, UInt64?) in
            guard !s.ended, s.link === link else { return (nil, nil) }
            s.stats.framesReceived += 1
            guard let predicted else {
                s.stats.framesWithoutRenderPose += 1
                return (s.presenter, nil)
            }
            let generation = s.generations.generation(at: predicted, guardNs: Self.generationGuardNs)
            if generation == nil { s.stats.framesHeldForGeneration += 1 }
            return (s.presenter, generation)
        }
        guard let presenter else { return }
        submitLock.withLock {
            presenter.submit(image, renderPose: renderPose, trackingGeneration: generation)
        }
    }

    /// The pose queue: sends the newest refresh's pose once, while a link is up.
    private func sendPose() {
        guard let (pose, ns, link) = shared.withLockUnchecked({ s -> (Psvr2Pose, Int64, VrStreamLink)? in
            guard !s.ended, let link = s.link, let p = s.pose else { return nil }
            s.pose = nil
            return (p.pose, p.ns, link)
        }) else { return }
        let sample = VrClock.hostNs(uptimeNs: ns, offsetNs: link.clockOffsetNs)
        let wire = Self.wirePose(pose, sampleNs: sample, photonLatencyUs: photonLatencyUs, ipdMM: headset.ipdMM)
        if link.send(wire) { shared.withLockUnchecked { $0.stats.posesSent += 1 } }
    }

    /// One head pose as the wire carries it. Controllers and eyes stay absent in this slice.
    static func wirePose(_ p: Psvr2Pose, sampleNs: Int64, photonLatencyUs: UInt32, ipdMM: UInt8) -> VrPose {
        VrPose(
            sampleNs: UInt64(clamping: sampleNs), photonLatencyUs: photonLatencyUs,
            lensDistanceM: Float(ipdMM) / 1000,
            head: VrBody(
                position: p.position, orientation: p.orientation,
                linearVelocity: p.linearVelocity ?? .zero, angularVelocity: p.angularVelocity ?? .zero))
    }

    /// The control queue: the link ended by itself.
    private func streamEnded(_ link: VrStreamLink, lost: Bool) {
        guard detachLink(if: link) != nil else { return }
        link.close()
        if lost { redialAfterLoss() } else { end(.hostEnded) }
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
        control.asyncAfter(deadline: .now() + .nanoseconds(ns)) { [self] in
            guard !isEnded else { return }
            dialHost(first: false)
        }
    }

    /// Takes the link out of `shared`, so no pose goes to it, and waits out a send under way.
    /// Nil when `link` is given and is not the live one.
    private func detachLink(if link: VrStreamLink? = nil) -> VrStreamLink? {
        let detached = shared.withLockUnchecked { s -> VrStreamLink? in
            guard let live = s.link, link == nil || live === link else { return nil }
            s.link = nil
            return live
        }
        poseQueue.sync {}
        return detached
    }

    private var isEnded: Bool { shared.withLockUnchecked { $0.ended } }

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

    /// The control queue, once. `ended` already stops new pose sends.
    private func teardown(_ reason: VrStreamEnd) {
        poseSignal.cancel()
        detachLink()?.close()
        // Read on the main thread, after a `startPresenter` already queued there has run.
        let shared = shared
        DispatchQueue.main.sync {
            MainActor.assumeIsolated { shared.withLockUnchecked { $0.presenter }?.stop() }
        }
        headset.close()
        shared.withLockUnchecked { $0.stats.state = .ended(reason) }
        DispatchQueue.main.async { MainActor.assumeIsolated { self.onState(.ended(reason)) } }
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

/// The tracking generations the refreshes saw, as (moment, generation) at each change: the newest
/// eight. Moments are `CLOCK_UPTIME_RAW` ns, the instants the presenter predicted poses for.
struct VrGenerationLog {
    static let capacity = 8
    private var changes = [(ns: Int64, generation: UInt64)](repeating: (0, 0), count: capacity)
    private var count = 0

    mutating func note(_ generation: UInt64, at ns: Int64) {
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
