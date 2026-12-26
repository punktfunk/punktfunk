// The connection a VR stream runs on and the redial budget, each as the small surface the stream
// session uses.

#if os(macOS) || os(visionOS)
import PunktfunkCore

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
#endif
