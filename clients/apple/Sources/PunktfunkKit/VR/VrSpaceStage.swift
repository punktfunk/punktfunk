// What the wearer of a Vision Pro is shown, without the system's render loop: the newest frame, the
// words and the room screen come in from any thread, and each refresh asks what to draw. The rules are
// the PS VR2 presenter's: `VrFrameRule`, `VrCardRule` and `VrRoomScreenRule`.
//
// `VrSpacePresenter` adds the loop. A session holds it as a `VrSpacePresenting`, so a test of the
// session puts a fake there.

#if os(macOS) || os(visionOS)
import QuartzCore
import os
import simd

/// The Vision Pro's presenter, as the session drives it.
protocol VrSpacePresenting: VrRoomScreenShowing {
    /// Draws every refresh from now on, once in a presenter's life. The three closures run on the render
    /// thread.
    ///
    /// `onHeadset` runs once, when the refresh rate is measured, some 20 refreshes in: only then can a session
    /// dial. `onRefresh` gets the head's pose for that refresh, nil where ARKit has none; the moment the
    /// refresh is seen, `CLOCK_UPTIME_RAW` ns; and the render pose of a frame shown for the first time.
    /// `onEnd` runs once if the system takes the space away. It can still run just after `stop`, and means
    /// nothing then.
    @MainActor func start(onHeadset: @escaping (VrHeadset) -> Void,
                          onRefresh: @escaping (VrHeadPose?, Int64, VrRenderPose?) -> Void,
                          onEnd: @escaping () -> Void)
    /// Ends the drawing for good. It does not wait: a refresh under way still calls back. A paused space
    /// keeps the render thread, and with it the presenter, until it runs again or is dismissed. So the
    /// caller dismisses the space as well.
    @MainActor func stop()
    /// Shows these words on the card, nil for none.
    @MainActor func say(_ words: VrWords?)
    /// Takes the stream's next frame. One thread at a time.
    func submit(_ image: ReadyImage, renderPose: VrRenderPose?, trackingGeneration: UInt64?, shape: SIMD2<Float>)
    /// The wearer recentred, so the poses have a new origin: the next one starts a tracking generation. Any
    /// thread, and soon after the event. A jump of the poses starts one by itself.
    func recentred()
    /// What was counted since the headset was described. Any thread.
    func stats() -> VrPresentStats
}

class VrSpaceStage: VrFrameShowing, @unchecked Sendable {
    let renderer: VrSpaceRenderer
    let tally = VrTally()
    private let newest = OSAllocatedUnfairLock<(frame: VrFrame?, screen: VrRoomScreenAsked)>(uncheckedState: (nil, .init()))
    /// The card to show, number 0 for none.
    private let newestCard = OSAllocatedUnfairLock<(number: UInt64, overGame: Bool)>(initialState: (0, false))
    /// The wearer recentred since the last pose.
    private let recentring = OSAllocatedUnfairLock(initialState: false)
    /// Only `submit` uses it.
    private var submits: UInt64 = 0

    // Only the render thread uses these.
    private var head: VrHeadPose?
    /// When the tracking generation started.
    private var startedNs: Int64?
    /// The wearer recentred, and the room screen was not looked at since.
    private var wantsScreenAhead = false
    private var room: (centre: SIMD3<Float>, generation: UInt64)?
    private var cards = VrCardRule()
    private var screens = VrRoomScreenRule()
    private var lastDrawn: UInt64 = 0

    /// The system tells of a recentring on the main thread, which can be busy for a while. A call this soon
    /// after a generation started is for the jump that started it.
    static let lateNs: Int64 = 500_000_000

    init(renderer: VrSpaceRenderer) { self.renderer = renderer }

    func submit(_ image: ReadyImage, renderPose: VrRenderPose?, trackingGeneration: UInt64?, shape: SIMD2<Float>) {
        guard let texture = renderer.convert(image) else { return }
        submits += 1
        let frame = VrFrame(
            texture: texture, light: .sdr, renderPose: renderPose, generation: trackingGeneration,
            arrival: CACurrentMediaTime(), number: submits, shape: shape)
        newest.withLockUnchecked { $0.frame = frame }
        tally.submitted()
    }

    @MainActor func say(_ words: VrWords?) {
        let card = words.map { (number: renderer.write($0), overGame: $0.overGame) } ?? (0, false)
        newestCard.withLock { $0 = card }
    }

    func submitRoomScreen(_ image: ReadyImage) {
        guard let drawn = renderer.convertRoomScreen(image) else { return }
        change { $0.take(drawn, .sdr, at: CACurrentMediaTime()) }
    }

    func setRoomScreen(_ state: VrRoomScreenState) {
        change { $0.set(state, at: CACurrentMediaTime()) }
    }

    /// Lets go of the old picture outside the lock: freeing a texture takes long, and the render thread waits
    /// for the lock.
    private func change(_ body: (inout VrRoomScreenAsked) -> Void) {
        _ = newest.withLockUnchecked { newest in
            let old = newest.screen
            body(&newest.screen)
            return old
        }
    }

    func recentred() { recentring.withLock { $0 = true } }

    func stats() -> VrPresentStats {
        var stats = tally.snapshot()
        stats.roomScreenWaitS = newest.withLockUnchecked { $0.screen.waitS(at: CACurrentMediaTime()) }
        return stats
    }

    /// False until the first pose. The system shows no drawable without an anchor on a device, so nothing
    /// drawn before then is seen.
    var isSeen: Bool { head != nil }

    /// The head's pose for a refresh seen at `uptimeNs`, moving on from the one before it. Nil where the
    /// system has none: that refresh is drawn for the last one, and goes out with that one's anchor.
    ///
    /// A `recentred` that comes before its jump makes two generations. Between them a frame is held, not
    /// turned, and at the second the card takes its place again.
    func pose(_ toTracking: simd_float4x4?, tracking: VrBody.Tracking, uptimeNs: Int64) -> VrHeadPose? {
        guard let toTracking else { return nil }
        let told = recentring.withLock { told in
            defer { told = false }
            return told
        }
        if told { wantsScreenAhead = true }
        let late = startedNs.map { uptimeNs - $0 < Self.lateNs } ?? false
        let pose = VrHeadPose(toTracking, tracking: tracking, uptimeNs: uptimeNs, recentred: told && !late, after: head)
        if let head, head.trackingGeneration != pose.trackingGeneration { startedNs = uptimeNs }
        head = pose
        return pose
    }

    /// What the refresh seen at `time` shows, drawn for the pose given last. `first` is the render pose of
    /// a frame it shows for the first time.
    func scene(at time: CFTimeInterval) -> (scene: VrSpaceRenderer.Scene, use: VrFrameRule.Use, first: VrRenderPose?) {
        let view = head?.view ?? .origin, generation = head?.trackingGeneration
        if let generation, room?.generation != generation {
            room = (Self.roomCentre(under: view.position), generation)
        }
        let (frame, asked) = newest.withLockUnchecked { $0 }
        let draw = Self.frameDraw(frame, seenAt: time, head: view.orientation, generation: generation)
        let words = newestCard.withLock { $0 }
        let card = cards.refresh(words.number, overGame: words.overGame, view: view, generation: generation, at: time)
        let place = screens.refresh(asked.state, hasPicture: asked.isNew, places: asked.places, view: view,
                                    generation: generation, at: time)
        // A recentring brings the screen ahead also when the origin hardly moved. After a jump that has placed it
        // again it is ahead already.
        if wantsScreenAhead, let place, !place.place.isAhead(of: view) { change { $0.places += 1 } }
        wantsScreenAhead = false
        var screen: VrRoomScreenDraw?
        if let place, place.weight > 0, let picture = asked.picture?.drawn {
            screen = VrRoomScreenDraw(picture: picture, place: place.place, weight: place.weight)
        }
        return (VrSpaceRenderer.Scene(head: view, room: room?.centre ?? .zero, frame: draw.frame, card: card, screen: screen),
                draw.use, Self.firstDrawing(frame, use: draw.use, last: &lastDrawn))
    }
}
#endif
