// One VR stream's way from the app's window into a Vision Pro's immersive space and back. The app's
// launcher gives it the scenes and the stream; the tests give it fakes.
//
// The app's window closes while the space is up: the system draws a window in front of the space, and one
// that is only made invisible keeps its bar and its place there. A new window opens before the space goes,
// in front of the wearer wherever they stand by then, so there is always one of the two.

#if os(macOS) || os(visionOS)
import Foundation

private let runLog = ClientLog(category: "vr")

/// The stream that draws into the space, as its run uses it: `VisionVrSession`.
public protocol VisionVrStream: AnyObject {
    func start()
    /// Ends it, as the wearer asked. The stream's own end comes later, through `onEnd`.
    func stop()
    /// Ends it, because the space can't show it.
    func spaceFailed()
    func recentred()
    func setActive(_ isActive: Bool)
}

extension VisionVrSession: VisionVrStream {}

/// What a run does to the app's scenes and to the headset's display.
@MainActor
public struct VisionVrScenes {
    let openSpace: @MainActor () async -> VrStreamEnd?
    let dismissSpace: @MainActor () async -> Void
    let openWindow: @MainActor () -> Void
    let dismissWindow: @MainActor () -> Void
    let holdAwake: @MainActor (Bool) -> Void

    /// `openSpace` answers nil once the space is open, else why it is not.
    public init(openSpace: @escaping @MainActor () async -> VrStreamEnd?, dismissSpace: @escaping @MainActor () async -> Void,
                openWindow: @escaping @MainActor () -> Void, dismissWindow: @escaping @MainActor () -> Void,
                holdAwake: @escaping @MainActor (Bool) -> Void) {
        (self.openSpace, self.dismissSpace, self.openWindow) = (openSpace, dismissSpace, openWindow)
        (self.dismissWindow, self.holdAwake) = (dismissWindow, holdAwake)
    }
}

/// The run that has the app's one space, from its ask until it is over.
@MainActor private var currentRun: AnyObject?

/// Its events come in any order, and it ends once: by the end of its stream, or without one when no layer came
/// to draw into. Each stream has a run of its own, so nothing that comes late from one touches the next.
@MainActor
public final class VisionVrRun<Layer> {
    /// How long an open space may go without its layer, before it counts as one that can't show the stream.
    static var layerLimit: Duration { .seconds(5) }
    /// How long the system may take to answer the ask for the space. It may be asking the wearer a question, so
    /// this is longer than they need to read it.
    static var answerLimit: Duration { .seconds(30) }

    private enum State {
        /// The space is asked for, and its layer has not come.
        case opening
        case streaming(VisionVrStream)
        /// A window comes back, then the space goes.
        case ended
    }

    private var state = State.opening
    private let scenes: VisionVrScenes
    private let keepAwake: Bool
    private var isActive: Bool
    private let makeStream: @MainActor (Layer, @escaping @MainActor (VrStreamEnd) async -> Void) -> VisionVrStream?
    private let pause: @MainActor (Duration) async -> Void
    private let onOver: @MainActor (VrStreamEnd) -> Void
    /// The system answered the ask for the space, or had its time for that.
    private var isAnswered = false
    /// The app's windows were closed for the stream, and none has come since.
    private var windowIsGone = false

    /// `keepAwake` is the player's "Keep screen awake". `makeStream` makes the stream that draws into the layer
    /// and calls its second argument once at its end; nil when it can't draw. `onOver` runs once the space is
    /// gone: the next run may start then.
    public init(scenes: VisionVrScenes, keepAwake: Bool, isActive: Bool,
                makeStream: @escaping @MainActor (Layer, @escaping @MainActor (VrStreamEnd) async -> Void) -> VisionVrStream?,
                pause: @escaping @MainActor (Duration) async -> Void = { try? await Task.sleep(for: $0) },
                onOver: @escaping @MainActor (VrStreamEnd) -> Void) {
        (self.scenes, self.keepAwake, self.isActive) = (scenes, keepAwake, isActive)
        (self.makeStream, self.pause, self.onOver) = (makeStream, pause, onOver)
    }

    /// Asks for the space. Once, before any event.
    public func open() {
        currentRun = self
        holdScreen()
        Task { await answered(await scenes.openSpace()) }
        Task {
            await pause(Self.answerLimit)
            guard !isAnswered else { return }
            runLog.warning("no answer to the ask for the vr space")
            isAnswered = true
            // A stream that has its layer goes on.
            if case .opening = state { end(.spaceUnavailable) }
        }
    }

    private func answered(_ failure: VrStreamEnd?) async {
        let isLate = isAnswered
        isAnswered = true
        switch (state, failure) {
        // The end didn't wait for this space, so nobody else takes it down. A newer run may be in it.
        case (.ended, nil) where isLate:
            if currentRun == nil || currentRun === self { await scenes.dismissSpace() }
        case (.ended, _): return // its window stays
        case (.opening, let failure?): end(failure)
        // The layer came first. The stream's own end does the rest.
        case (.streaming(let stream), .stopped?): stream.stop()
        case (.streaming(let stream), _?): stream.spaceFailed()
        case (_, nil):
            windowIsGone = true
            scenes.dismissWindow()
            await pause(Self.layerLimit)
            guard case .opening = state else { return }
            runLog.warning("vr space open without a layer")
            end(.spaceUnavailable)
        }
    }

    /// The space's layer is there.
    public func layerCame(_ layer: Layer) {
        guard case .opening = state else { return }
        guard let stream = makeStream(layer, { [self] in await end($0)?.value }) else {
            end(.spaceUnavailable)
            return
        }
        state = .streaming(stream)
        stream.setActive(isActive)
        stream.start()
    }

    /// A window of the app came up. One that comes during a stream is the wearer's, who left the space for it.
    /// Without a stream they saw nothing there.
    public func windowCame() {
        guard windowIsGone else { return }
        windowIsGone = false
        switch state {
        case .opening: end(.spaceUnavailable)
        case .streaming(let stream): stream.stop()
        case .ended: break // the one the end waits for
        }
    }

    public func recentred() { if case .streaming(let stream) = state { stream.recentred() } }

    /// Whether the app is active. An alert of the system sends the app to the background and only pauses the
    /// space, so the stream stays. Another app takes the space away, which the stream hears from its presenter.
    public func setActive(_ isActive: Bool) {
        self.isActive = isActive
        holdScreen()
        if case .streaming(let stream) = state { stream.setActive(isActive) }
    }

    /// The first one counts, and from here on no event starts anything. The way back waits up to 3 s for the
    /// window: one that comes later comes when the wearer opens the app again.
    @discardableResult
    private func end(_ how: VrStreamEnd) -> Task<Void, Never>? {
        if case .ended = state { return nil }
        state = .ended
        holdScreen()
        return Task {
            // A space that is still opening can't be dismissed.
            while !isAnswered { await pause(.milliseconds(100)) }
            if windowIsGone {
                scenes.openWindow()
                for _ in 0..<30 where windowIsGone { await pause(.milliseconds(100)) }
                if windowIsGone { runLog.warning("no window after a vr stream") }
            }
            await scenes.dismissSpace()
            if currentRun === self { currentRun = nil }
            onOver(how)
        }
    }

    /// The Mac's rule: with "Keep screen awake" off, only while the headset is worn. A Vision Pro tells no app
    /// that, and an app in a headset that is taken off is not active.
    private func holdScreen() {
        if case .ended = state { return scenes.holdAwake(false) }
        scenes.holdAwake(keepAwake || isActive)
    }
}
#endif
