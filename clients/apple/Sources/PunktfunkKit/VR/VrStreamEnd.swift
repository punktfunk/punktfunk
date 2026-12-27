// Why a VR stream ended, whether the headset says why, and what the app says of it.

#if os(macOS) || os(visionOS)
import Foundation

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
    /// A Vision Pro's immersive space did not open, or can't draw or decode the stream.
    case spaceUnavailable
    /// The system took a Vision Pro's immersive space away, as the wearer can have it do.
    case spaceClosed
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
        case .stopped, .headsetUnavailable, .headsetLeft, .displayUnavailable, .displayGone,
             .spaceUnavailable, .spaceClosed: false
        case .hostAnsweredPlain, .connectFailed, .refused, .connectionLost, .hostEnded, .hostError, .unknown: true
        }
    }
}

public extension VrStreamEnd {
    /// The title over `message` once the app's window is back from a Vision Pro's immersive space.
    var alertTitle: LocalizedStringResource {
        switch self {
        case .connectFailed, .hostAnsweredPlain, .refused: L10n.appleDialFailedTitle
        // The action that did not come about: nothing was connected, and no stream ended.
        case .headsetUnavailable, .displayUnavailable, .spaceUnavailable: L10n.appleVrStart
        case .stopped, .headsetLeft, .displayGone, .spaceClosed, .connectionLost, .hostEnded, .hostError, .unknown:
            L10n.appleLiveEnded
        }
    }

    /// What the app says when a VR stream to `host` ends this way: the words a normal session's
    /// matching end uses, and words of its own for the headset. Nil when the player ended it.
    /// VR is offered only to a paired host, so a failed connect reads as one to a paired host.
    func message(host: String) -> String? {
        switch self {
        case .stopped: nil
        case .headsetUnavailable: String(localized: L10n.appleVrHeadsetUnavailable)
        case .headsetLeft, .displayGone: String(localized: L10n.appleVrHeadsetLeft)
        case .displayUnavailable: String(localized: L10n.appleVrDisplayUnavailable)
        case .spaceUnavailable: String(localized: L10n.appleVrSpaceUnavailable)
        case .spaceClosed: String(localized: L10n.appleVrSpaceClosed)
        case .hostAnsweredPlain: L10n.appleVrHostPlain(host: host)
        case .connectFailed: L10n.appleDialUnreachablePinned(host: host)
        case .refused(let why, let said): L10n.dialHostReason(host: host, reason: said ?? why.userMessage)
        case .connectionLost: L10n.appleEndedLost(host: host)
        case .hostEnded: L10n.appleEndedByHost(host: host)
        case .hostError: L10n.appleEndedHostError(host: host)
        case .unknown: L10n.appleEndedUnknown(host: host)
        }
    }
}
#endif
