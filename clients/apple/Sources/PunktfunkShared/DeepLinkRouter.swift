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
        /// A host with no pin: offer the pairing. The link's certificate fingerprint, when it
        /// carries one, is what a request for access must be answered as.
        case pair(StoredHost, PresetSelection, fingerprint: String?)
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

        public init(isIdle: Bool, activeHostID: UUID? = nil, activeHostName: String? = nil) {
            self.isIdle = isIdle
            self.activeHostID = activeHostID
            self.activeHostName = activeHostName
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
                guard session.activeHostID == host.id else {
                    return .notice(String(localized: L10n.linkSessionRunning))
                }
                return .alreadyHere
            }
            // A host added by address has no certificate to request access from; the link does.
            if !browse, host.pinnedSHA256 == nil, let fp = link.fp {
                return .pair(host, selection, fingerprint: fp)
            }
            if case .confirm = resolution {
                return .confirm(host, selection)
            }
            return .proceed(host, selection)

        case .unknown(let address, let port, let name, let fingerprint):
            // Never a silent connect: an unsaved host is a trust decision, which the pairing
            // prompt puts to the player.
            guard session.isIdle || browse else {
                return .notice(String(localized: L10n.linkSessionRunning))
            }
            if browse {
                return .notice(L10n.appleLinkUnsavedBrowse(host: name ?? address))
            }
            return .pair(
                StoredHost(name: name ?? "", address: address, port: port), selection,
                fingerprint: fingerprint)

        case .ambiguous:
            return .notice(L10n.linkAmbiguousHost(name: link.hostRef))

        case .unresolvable:
            return .notice(String(localized: L10n.linkHostNotSaved))
        }
    }

    /// An invite link names its host by the certificate alone.
    private static func join(
        _ link: DeepLink, _ invite: HostInvite, hosts: [StoredHost], session: SessionState
    ) -> Outcome {
        let saved = hosts.first { $0.pinnedSHA256?.hexLower == link.fp }
        if let saved, link.pinConflict(with: saved) {
            return .notice(L10n.linkPinConflict(host: saved.displayName))
        }
        guard session.isIdle else {
            return .notice(String(localized: L10n.linkSessionRunning))
        }
        guard let host = StoredHost.invited(by: link, saved: saved) else {
            return .notice(DeepLinkError.incompleteInvite.message)
        }
        return .join(host, invite)
    }
}
