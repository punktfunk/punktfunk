// What a saved host's card and page offer, and what a tap on a power action does. `HostActions`
// builds a card's acts from `HostOffers.resolve`, so the grid, the host page and the Mac's host
// window offer one set; each surface switches over `HostOffers.route`. Pure, so `swift test`
// checks every row (`HostOffersTests`).

import PunktfunkShared

/// The acts a saved host offers beyond connect, pair, forget and remove.
public struct HostOffers: OptionSet, Sendable {
    public let rawValue: Int
    public init(rawValue: Int) { self.rawValue = rawValue }

    public static let browse = HostOffers(rawValue: 1 << 0)
    public static let speedTest = HostOffers(rawValue: 1 << 1)
    public static let sendLogs = HostOffers(rawValue: 1 << 2)
    public static let wake = HostOffers(rawValue: 1 << 3)
    public static let switchProfile = HostOffers(rawValue: 1 << 4)
    public static let details = HostOffers(rawValue: 1 << 5)
    public static let power = HostOffers(rawValue: 1 << 6)
    /// Start in VR, beside the normal start.
    public static let vr = HostOffers(rawValue: 1 << 7)

    /// Whether the host of a live connection said it offers VR; the app keeps the answer on the
    /// saved host (`StoredHost.heardVrOffer`). False until the connection carries the host's
    /// answer, then `{ $0.hostOffersVr }`.
    public static let hostSaysVr: @Sendable (PunktfunkConnection) -> Bool = { _ in false }

    /// What `host` offers. A pinned card is a shortcut, not a second host: it carries no host
    /// acts. Library, speed test and logs dial with the pinned identity, so they wait for a
    /// pairing; the demo host has no speed test, log inbox or profiles. `canWake` is
    /// `WakePolicy.canWake` for the host's MACs. `profiles` is how many profiles the host
    /// listed: as on the console, Switch profile needs a remembered pick or two profiles.
    /// `vrReady`: this device can start a VR stream now (`VrStreamDriver.canStart`); VR then
    /// needs a paired host that answers and says it offers VR.
    public static func resolve(
        host: StoredHost, pinned: Bool, online: Bool, isDemo: Bool, canWake: Bool,
        profiles: Int = 0, vrReady: Bool = false
    ) -> HostOffers {
        let paired = host.pinnedSHA256 != nil
        var offers: HostOffers = []
        if paired { offers.insert(.browse) }
        if paired && !isDemo { offers.insert(.speedTest) }
        // As `logring::can_send`: the upload authenticates with the pin, to a host that answers.
        if paired && online && !isDemo { offers.insert(.sendLogs) }
        guard !pinned else { return offers }
        offers.formUnion([.details, .power])
        if !online && canWake { offers.insert(.wake) }
        let choice = host.pickedProfile?.remember == true || profiles > 1
        if paired && !isDemo && choice { offers.insert(.switchProfile) }
        if vrReady && paired && online && !isDemo && host.offersVr == true { offers.insert(.vr) }
        return offers
    }

    /// What a tap on a host power action does.
    public enum PowerRoute: Equatable, Sendable {
        /// The host can't run it now: the sentence to show.
        case explain(String)
        /// It loses whatever runs on that machine: ask first.
        case confirm
        case run
    }

    /// Explain an unavailable action, confirm a destructive one, run the rest.
    public static func route(action: HostAction) -> PowerRoute {
        guard action.available else {
            return .explain(
                action.unavailableReason
                    ?? L10n.hostcardActionUnavailableBody(action: action.label))
        }
        return action.danger ? .confirm : .run
    }
}
