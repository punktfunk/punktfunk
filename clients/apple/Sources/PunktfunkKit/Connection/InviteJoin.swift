// A join through an invite (CONTEXT.md, *Join*) as the screen follows it: the question, the dial,
// the wait for the person who sent the invite, and how it ends. `Side.join` holds one and
// `JoinSheet` draws it. Pure, so `swift test` covers every branch (`InviteJoinTests`).

import Foundation
import PunktfunkCore
import PunktfunkShared

/// Why an invite led to no host. Each has its own sentence, which stands alone.
public enum InviteFailure: Error, CaseIterable, Sendable {
    case serverUnreachable
    /// The server doesn't know the invite: the host is off, or the invite is gone.
    case gone
    /// The host says the invite is over. The only one that changes the saved host.
    case ended
    case tooManyWaiting
    case appOutdated
    case serverOutdated
    /// The host let this device in, and no path between the two opened.
    case noPath
    /// What answered is not the host the invite names.
    case identityChanged
    /// This device's Keychain gave no identity or no invite, so nothing was sent.
    case keychain

    init?(status: Int32) {
        switch status {
        case PUNKTFUNK_STATUS_INVITE_SERVER_UNREACHABLE.rawValue: self = .serverUnreachable
        case PUNKTFUNK_STATUS_INVITE_GONE.rawValue: self = .gone
        case PUNKTFUNK_STATUS_INVITE_ENDED.rawValue: self = .ended
        case PUNKTFUNK_STATUS_INVITE_TOO_MANY_WAITING.rawValue: self = .tooManyWaiting
        case PUNKTFUNK_STATUS_INVITE_APP_OUTDATED.rawValue: self = .appOutdated
        case PUNKTFUNK_STATUS_INVITE_SERVER_OUTDATED.rawValue: self = .serverOutdated
        case PUNKTFUNK_STATUS_INVITE_NO_PATH.rawValue: self = .noPath
        default: return nil
        }
    }

    public var userMessage: String {
        switch self {
        case .serverUnreachable: return String(localized: L10n.joinServerUnreachable)
        case .gone: return String(localized: L10n.joinHostAway)
        case .ended: return String(localized: L10n.joinEnded)
        case .tooManyWaiting: return String(localized: L10n.joinTooManyWaiting)
        case .appOutdated: return String(localized: L10n.joinAppOutdated)
        case .serverOutdated: return String(localized: L10n.joinServerOutdated)
        case .noPath: return String(localized: L10n.joinNoPath)
        case .identityChanged: return String(localized: L10n.joinIdentityChanged)
        case .keychain: return String(localized: L10n.appleTrustKeychainReadFailed)
        }
    }

    /// Whether the same invite may work on another try.
    var retryHelps: Bool {
        switch self {
        case .ended, .appOutdated, .serverOutdated, .identityChanged: return false
        case .serverUnreachable, .gone, .tooManyWaiting, .noPath, .keychain: return true
        }
    }

    /// Whether a lost network looks like this, so that a dial that repeats itself goes on.
    var isPassing: Bool {
        switch self {
        case .serverUnreachable, .gone, .noPath: return true
        case .ended, .tooManyWaiting, .appOutdated, .serverOutdated, .identityChanged, .keychain:
            return false
        }
    }
}

public struct InviteJoin: Identifiable, Equatable, Sendable {
    public enum Step: Equatable, Sendable {
        /// The person hasn't agreed yet, and nothing was sent anywhere.
        case ask
        case joining
        /// The host asked its operator, who sees this device under `code`.
        case waiting(code: String)
        case failed(String, retry: Bool)
    }

    /// One dial of one join. The side dials whenever a new one shows up.
    public struct Attempt: Equatable, Sendable {
        let join: UUID
        let count: Int
    }

    public let id = UUID()
    public let host: StoredHost
    /// The link's invite; nil for a saved host's card, which joins with the one it keeps.
    public let link: HostInvite?
    public let launchID: String?
    public let preset: PresetSelection
    /// The host profile to play as; nil lets the host choose.
    public let profileID: String?
    public private(set) var step: Step
    private var dials = 0
    /// The app is in the background.
    public private(set) var isAway = false
    /// The dial that runs was in the background at some time, which may have cost it its network.
    private var wasAway = false
    /// That dial ended while the app was away: the return dials again.
    private var lost = false

    /// What an invite link asks: nothing is dialed before `join()`.
    public init(host: StoredHost, link: HostInvite) {
        self.host = host
        self.link = link
        (launchID, preset, profileID) = (nil, .inherit, nil)
        step = .ask
    }

    /// A saved host's card: it dials at once. One whose invite ended only says so.
    public init(
        host: StoredHost, launchID: String? = nil, preset: PresetSelection = .inherit,
        profileID: String? = nil
    ) {
        self.host = host
        link = nil
        (self.launchID, self.preset, self.profileID) = (launchID, preset, profileID)
        step = .joining
        if host.invite == .ended {
            step = .failed(InviteFailure.ended.userMessage, retry: false)
        } else {
            dials = 1
        }
    }

    /// A stream's own redial, which the host now holds for its operator. It dials already.
    public init(waitingFor host: StoredHost, code: String) {
        self.init(host: host)
        dials = 0
        step = .waiting(code: code)
    }

    public var attempt: Attempt? { dials == 0 ? nil : Attempt(join: id, count: dials) }
    public var isDialing: Bool {
        switch step {
        case .joining, .waiting: return true
        case .ask, .failed: return false
        }
    }
    /// A card's join shows the ordinary connect screen until there is something to read.
    public var isShown: Bool { step != .joining || link != nil }

    /// Join, or Try again.
    public mutating func join() {
        guard !isDialing else { return }
        step = .joining
        dial()
    }

    public mutating func waiting(code: String) {
        if isDialing { step = .waiting(code: code) }
    }

    /// The dial failed. One that was in the background and lost its network runs again: the
    /// person left the app to send the code. The next failure is shown.
    public mutating func failed(_ error: Error) {
        guard isDialing else { return }
        if wasAway, Self.mayBeLostNetwork(error) {
            if isAway { lost = true } else { dial() }
            return
        }
        let (sentence, retry) = Self.ending(error)
        step = .failed(sentence, retry: retry)
    }

    /// The dial never started, for a reason of this app's own.
    public mutating func refused(_ why: String) {
        if isDialing { step = .failed(why, retry: true) }
    }

    /// The app went to the background.
    public mutating func left() {
        isAway = true
        if isDialing { wasAway = true }
    }

    /// The host let this device in while the app was away, and the stream had to end there.
    public mutating func streamEndedAway() {
        if isAway, isDialing { lost = true }
    }

    public mutating func returned() {
        isAway = false
        if lost { dial() }
    }

    private mutating func dial() {
        (wasAway, lost) = (isAway, false)
        dials += 1
    }

    /// Nobody answering in time counts: a suspended app's knocks stop, and its clock may run on.
    private static func mayBeLostNetwork(_ error: Error) -> Bool {
        switch error {
        case PunktfunkClientError.connectFailed, PunktfunkClientError.rejected(.approvalTimeout, _):
            return true
        case PunktfunkClientError.invite(let why): return why.isPassing
        default: return false
        }
    }

    /// The sentence for a join that led to no stream, and whether another try can help.
    static func ending(_ error: Error) -> (sentence: String, retry: Bool) {
        switch error {
        case PunktfunkClientError.invite(let why):
            return (why.userMessage, why.retryHelps)
        case PunktfunkClientError.rejected(let why, let said):
            switch why {
            // An invited device has no pairing to make again.
            case .pairAgain: return (InviteFailure.identityChanged.userMessage, false)
            case .denied, .accessExpired, .wireVersionMismatch, .hostNeedsUpdate,
                 .launchNotPermitted:
                return (said ?? why.userMessage, false)
            // A friend has no web console to approve this device in.
            case .approvalTimeout: return (String(localized: L10n.joinNotApproved), true)
            default:
                return (said ?? why.userMessage, true)
            }
        default:
            return (String(localized: L10n.errorHostTimeout), true)
        }
    }
}
