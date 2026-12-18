// Start in VR: a saved host streamed to the PS VR2 on this Mac, through `VrStreamDriver.shared`,
// which shows the stream's window and ends it on every way out.

#if os(macOS)
import Foundation
import PunktfunkKit

@MainActor
enum VrLauncher {
    /// The headset's lower panel rate, which the presenter holds on a busy Mac.
    static let refreshHz = 90

    /// Dials with this Mac's identity and the host's pins. The player's codec pick and
    /// statistics tier apply; the host's own preset does not. A host a window already streams
    /// is left alone: the host would end that stream for this one.
    static func start(_ host: StoredHost) {
        guard !SessionModel.isStreaming(host.id) else { return }
        let settings = EffectiveSettings(defaults: .standard)
        let advanced = UserDefaults.standard.bool(forKey: DefaultsKey.advancedStats)
        let codec = settings.codec
        let dialed = DialedConnection()
        VrStreamDriver.shared.start(
            hostID: host.id, hostName: host.displayName,
            tier: StatsVerbosity(rawValue: settings.statsVerbosity) ?? .normal,
            coreLines: { tier in
                guard let connection = dialed.connection else { return [] }
                connection.hudDrain()
                return connection.hudLines(tier: tier, advanced: advanced, facts: .init())
            },
            make: { onState in
                VrStreamSession(
                    refreshHz: refreshHz,
                    dial: { headset, width, height, rate in
                        // Blocking Keychain work on the first load; the dial runs off the main thread.
                        let identity = (try? ClientIdentityStore.shared.load())?.identity
                        let connection = try VrDial.connect(
                            host: host, headset: headset, width: width, height: height,
                            refreshHz: rate, identity: identity,
                            pq: ClientIdentityStore.pqTrust(for: host), codec: codec)
                        dialed.connection = connection
                        return connection
                    },
                    onState: onState)
            })
    }
}

/// The newest connection a VR stream dialed, for the stats overlay. Weak: the session owns it.
private final class DialedConnection: @unchecked Sendable {
    private let lock = NSLock()
    private weak var held: PunktfunkConnection?

    var connection: PunktfunkConnection? {
        get { lock.withLock { held } }
        set { lock.withLock { held = newValue } }
    }
}
#endif
