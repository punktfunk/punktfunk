// What a `punktfunk://` link should DO, decided once for both routes.
//
// Connect and browse share three checks — resolve a `preset=` reference, refuse a fingerprint that
// disagrees with the saved record, refuse to preempt a live session — so the two routes cannot
// disagree on them. Only a host to pair first differs, by `browse`.
//
// A value, so the rules are testable without a window. The caller supplies what it knows and
// performs the outcome; nothing here touches the store, the session or the view.

import Foundation

public enum DeepLinkRouter {
    /// What the caller should do about a link.
    public enum Outcome: Equatable, Sendable {
        /// Refuse, and say this.
        case notice(String)
        /// A host named by something GUESSABLE (its label or address): the same action, one tap
        /// later, so a link cannot dial on its own say-so.
        case confirm(StoredHost, PresetSelection)
        /// Named by its unguessable record id, or already confirmed: go.
        case proceed(StoredHost, PresetSelection)
        /// A host with no pin: offer the pairing. The link's certificate fingerprints, when it
        /// carries them, are what a request for access must be answered as.
        case pair(StoredHost, PresetSelection, pins: HostPins?)
        /// The link points at the session already running. The open foregrounded the app, which
        /// is all "focus it" can mean mid-stream.
        case alreadyHere
        /// An invite link: ask the person whether to join this host with it. The host is saved
        /// only once it lets this device in.
        case join(StoredHost, HostInvite)
    }

    /// The session state the guards need, so the router stays free of the model.
    public struct SessionState: Equatable, Sendable {
        public var isIdle: Bool
        public var activeHostID: UUID?
        public var activeHostName: String?
        /// The host this device is a controller for: what runs is a pad session, not a stream.
        public var controls: String?

        public init(
            isIdle: Bool, activeHostID: UUID? = nil, activeHostName: String? = nil,
            controls: String? = nil
        ) {
            self.isIdle = isIdle
            self.activeHostID = activeHostID
            self.activeHostName = activeHostName
            self.controls = controls
        }

        /// Why a link starts nothing beside this session.
        var busy: String {
            controls.map { L10n.controllerConnected(host: $0) }
                ?? String(localized: L10n.linkSessionRunning)
        }
    }

    /// `browse`: a library needs a paired identity, so an unsaved host gets a notice there, where
    /// a connect offers the pairing.
    public static func resolve(
        link: DeepLink,
        hosts: [StoredHost],
        catalog: PresetCatalog,
        session: SessionState,
        browse: Bool
    ) -> Outcome {
        if let invite = link.invite {
            return join(link, invite, hosts: hosts, session: session)
        }
        // The preset FIRST: an unknown or ambiguous reference must refuse, never quietly degrade
        // to the host's own binding, which is a different preset wearing the same host's name.
        var selection = PresetSelection.inherit
        if let reference = link.preset {
            let (preset, resolution) = catalog.resolve(reference)
            switch resolution {
            case .found:
                selection = .preset(preset?.id ?? "")
            case .notFound:
                return .notice(L10n.linkUnknownPreset(preset: reference))
            case .ambiguous:
                return .notice(L10n.linkAmbiguousPreset(preset: reference))
            }
        }

        let resolution = link.resolveHost(in: hosts)
        switch resolution {
        case .known(let host), .confirm(let host):
            guard !link.pinConflict(with: host) else {
                return .notice(L10n.linkPinConflict(host: host.displayName))
            }
            if browse, host.invite != nil {
                return .notice(L10n.linkRouteUnsupported(route: link.route.rawValue))
            }
            guard session.isIdle else {
                guard session.activeHostID == host.id, session.controls == nil else {
                    return .notice(session.busy)
                }
                return .alreadyHere
            }
            // A host added by address has no certificate to request access from; the link does.
            if !browse, host.pinnedSHA256 == nil, let pins = HostPins(fp: link.fp, pq: link.pq) {
                return .pair(host, selection, pins: pins)
            }
            if case .confirm = resolution {
                return .confirm(host, selection)
            }
            return .proceed(host, selection)

        case .unknown(let address, let port, let name, _):
            // Never a silent connect: an unsaved host is a trust decision, which the pairing
            // prompt puts to the player.
            guard session.isIdle || browse else {
                return .notice(session.busy)
            }
            if browse {
                return .notice(L10n.appleLinkUnsavedBrowse(host: name ?? address))
            }
            return .pair(
                StoredHost(name: name ?? "", address: address, port: port), selection,
                pins: HostPins(fp: link.fp, pq: link.pq))

        case .ambiguous:
            return .notice(L10n.linkAmbiguousHost(name: link.hostRef))

        case .unresolvable:
            return .notice(String(localized: L10n.linkHostNotSaved))
        }
    }

    /// An invite link conflicts with no saved host: until the join got in, it proves nothing.
    private static func join(
        _ link: DeepLink, _ invite: HostInvite, hosts: [StoredHost], session: SessionState
    ) -> Outcome {
        guard session.isIdle else {
            return .notice(session.busy)
        }
        guard let host = StoredHost.invited(by: link, in: hosts) else {
            return .notice(DeepLinkError.incompleteInvite.message)
        }
        return .join(host, invite)
    }
}
