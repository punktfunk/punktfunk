// What puts a flat game on the room screen. While a flat game runs and no VR game draws, the host
// sends the desk's picture as a second video stream of the VR session, its screen 1. The host's
// screen layout is the only signal: while it names screen 1, that stream is decoded and the room
// screen shows it; when the layout drops it, the room screen goes.

#if os(macOS) || os(visionOS)
import Foundation

private let feedLog = ClientLog(category: "vr")

/// A VR presenter, as `VrRoomScreenFeed` uses it.
protocol VrRoomScreenShowing: AnyObject {
    /// Takes the room screen's next picture. One thread at a time, beside the frames' if need be.
    func submitRoomScreen(_ image: ReadyImage)
    /// Any thread. Stop the room screen's pictures before it is `hidden`: one that comes later is taken for
    /// the next game's.
    func setRoomScreen(_ state: VrRoomScreenState)
}

/// The room screen's decoder and state over all links of one VR stream. Until a layout names screen 1 it
/// makes nothing. Its calls come on the session's control queue, pictures on a decoder's callback thread.
final class VrRoomScreenFeed: @unchecked Sendable {
    /// Between two looks at the host's layout: for so long a VR game's first pictures may stay behind the
    /// screen.
    static let lookS = 0.1
    /// A decoder that ended by itself is made again after `retryS`, and `retries` times in one layout. Then
    /// the host is asked for the eyes alone, and the screen stays off until the next connect.
    static let retryS = 2.0, retries = 3
    /// A decoder that lived so long has shown a picture (`pictureS`), and its end counts as the first. A
    /// decoder that shows one picture and then fails lives a few seconds, and must not retry for good.
    static let workedS = 60.0
    /// A decoder without a picture so long after its start counts as ended: one that can't decode its stream
    /// may ask for keyframes for good and never say that it ended. The host names the screen once it
    /// captures and encodes it, so a healthy start takes one keyframe's way, well under a second.
    /// `Stage2Pipeline` gives a hardware-only decoder that fails every picture the same 3 s.
    static let pictureS = 3.0

    private let presenter: () -> VrRoomScreenShowing?
    private let control: DispatchQueue
    private let now: () -> TimeInterval
    /// Held while a picture is handed on: whoever takes it knows that none is under way.
    private let gate = NSLock()
    /// The decoder whose pictures may pass, nil for none, and whether it has handed one on. Read and
    /// written with `gate` held.
    private var open: Int?, pictured = false

    // The control queue's own.
    private var decoders = 0
    private var shows = false
    private var layout: UInt32?
    /// When the newest decoder started, and in which layout.
    private var startedAt = TimeInterval(0), startedIn: UInt32?
    /// How often a decoder ended by itself in this layout, and when the last one did.
    private var ends = 0, endedAt = TimeInterval(0)

    init(control: DispatchQueue, now: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime },
         presenter: @escaping () -> VrRoomScreenShowing?) {
        (self.control, self.now, self.presenter) = (control, now, presenter)
    }

    /// Follows the newest layout of `link`, the live one.
    func look(at link: VrStreamLink) {
        guard let (layout, named) = link.roomScreen else { return }
        if layout != self.layout { (self.layout, ends) = (layout, 0) }
        guard named else {
            let decoded = close()
            hide()
            if decoded { link.stopRoomScreen() }
            return
        }
        if gate.withLock({ open != nil && !pictured }), now() - startedAt >= Self.pictureS {
            feedLog.warning("vr room screen decoder without a picture after \(Self.pictureS) s")
            return ended(decoders, of: link)
        }
        guard gate.withLock({ open == nil }), ends == 0 || now() - endedAt >= Self.retryS, ends <= Self.retries
        else { return }
        decoders += 1
        let decoder = decoders
        gate.withLock { (open, pictured) = (decoder, false) }
        if !shows {
            feedLog.info("vr room screen shown")
            presenter()?.setRoomScreen(.shown)
            shows = true
        }
        let decodes = link.startRoomScreen(
            onPicture: { [weak self] in self?.picture($0, from: decoder) },
            onEnd: { [weak self, weak link] in
                self?.control.async { if let link { self?.ended(decoder, of: link) } }
            })
        (startedAt, startedIn) = (now(), layout)
        if !decodes { ended(decoder, of: link) }
    }

    /// The live link is gone, and its decoder with it. The screen keeps its last picture until the next
    /// link lands.
    func linkLost() {
        close()
        layout = nil
    }

    /// A new link landed, or the stream has ended. A new link's host may never send a layout, so the
    /// screen does not wait for one.
    func hide() {
        close()
        guard shows else { return }
        feedLog.info("vr room screen hidden")
        presenter()?.setRoomScreen(.hidden)
        shows = false
    }

    /// Decoder `decoder` ended by itself, as it does when the host drops its stream. The screen keeps its
    /// last picture until the layout drops it or no retry is left. A decoder from an older layout ended
    /// with the stream it had there: the newer one's comes at once and has every retry. The link says
    /// which layout is the newest: a decoder's end can come before the next look at it.
    ///
    /// With no retry left it asks the host to drop the stream: the eyes give up part of their bitrate
    /// for it. A host asked for the eyes alone no longer looks for flat games, so no later layout says when
    /// to ask again.
    private func ended(_ decoder: Int, of link: VrStreamLink) {
        guard gate.withLock({ open == decoder }) else { return }
        close()
        let worked = now() - startedAt >= Self.workedS
        if startedIn == link.roomScreen?.layout { (ends, endedAt) = (worked ? 1 : ends + 1, now()) }
        if ends > Self.retries {
            feedLog.warning("vr room screen decoder not made again after \(Self.retries) retries")
            hide()
            link.askForEyesOnly()
        }
        link.stopRoomScreen()
    }

    /// Lets no picture through from here on, and returns once none is under way: one that reaches the
    /// presenter after `hidden` would show at the start of the next flat game. True with a decoder open.
    @discardableResult
    private func close() -> Bool {
        gate.withLock {
            defer { open = nil }
            return open != nil
        }
    }

    private func picture(_ image: ReadyImage, from decoder: Int) {
        gate.withLock {
            guard open == decoder else { return }
            pictured = true
            presenter()?.submitRoomScreen(image)
        }
    }
}
#endif
