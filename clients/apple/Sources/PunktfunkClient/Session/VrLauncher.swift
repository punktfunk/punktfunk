// Start in VR: a saved host streamed to the PS VR2 on this Mac, through `VrStreamDriver.shared`,
// which waits for the headset, shows the stream's window and ends it on every way out.

#if os(macOS)
import PunktfunkKit
import SwiftUI

@MainActor
enum VrLauncher {
    /// Dials with this Mac's identity and the host's pins, on the settings a normal connect with
    /// `preset` resolves; `VrDial.offer` says which of them a VR stream takes. A host a window
    /// already streams is left alone: the host would end that stream for this one. So is every
    /// host while this Mac is a controller for one. The first start on this Mac waits in `asking`
    /// for the player's answer about gaze.
    static func start(_ host: StoredHost, preset: PresetSelection, asking: Binding<VrGazeAsk?>) {
        guard !SessionModel.isStreaming(host.id), SessionModel.controllerHost == nil else { return }
        guard VrGazeConsent.isAsked() else {
            asking.wrappedValue = VrGazeAsk { start(host, preset: preset, asking: asking) }
            return
        }
        let settings = EffectiveSettings.resolve(
            host: host, selection: preset, catalog: PresetStore.shared.catalog)
        let advanced = UserDefaults.standard.bool(forKey: DefaultsKey.advancedStats)
        var facts = PunktfunkConnection.HudFacts()
        facts.preset = settings.presetName
        let dialed = DialedConnection()
        VrStreamDriver.shared.holdAwake = { $0 ? screen.acquire() : screen.releaseAfterStream() }
        VrStreamDriver.shared.start(
            hostID: host.id, hostName: host.displayName,
            tier: StatsVerbosity(rawValue: settings.statsVerbosity) ?? .normal,
            coreLines: { tier in
                guard let connection = dialed.connection else { return [] }
                connection.hudBattery(DeviceBattery.charge())
                connection.hudDrain()
                return connection.hudLines(tier: tier, advanced: advanced, facts: facts)
            },
            hostNotice: { dialed.connection?.launchNotice },
            connection: { dialed.connection },
            make: { onState in
                VrStreamSession(
                    dial: { headset, width, height, rate in
                        // Blocking Keychain work on the first load; the dial runs off the main thread.
                        let identity = (try? ClientIdentityStore.shared.load())?.identity
                        let connection = try VrDial.connect(
                            host: host, settings: settings, headset: headset,
                            width: width, height: height, refreshMilliHz: rate, identity: identity,
                            pq: ClientIdentityStore.pqTrust(for: host))
                        dialed.connection = connection
                        return connection
                    },
                    onState: onState)
            })
    }

    private static let screen = DisplaySleepGuard()
}

/// The newest connection a VR stream dialed, for the stats overlay and the Mac's input. Weak: the
/// session owns it.
private final class DialedConnection: @unchecked Sendable {
    private let lock = NSLock()
    private weak var held: PunktfunkConnection?

    var connection: PunktfunkConnection? {
        get { lock.withLock { held } }
        set { lock.withLock { held = newValue } }
    }
}
#endif
