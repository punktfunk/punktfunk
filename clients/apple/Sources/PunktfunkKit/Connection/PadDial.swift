// A pad session's dial: this device becomes a controller for a host, with no picture. The
// session's controllers and their feedback run on the connection as a stream's do, and the host's
// sound plays only when asked for (`HostSound`).

import Foundation
import PunktfunkShared

public enum PadDial {
    /// The size every pad session's hello carries. The hello has to name one, and the host opens
    /// no display for it.
    static let mode: (width: UInt32, height: UInt32, hz: UInt32) = (1280, 720, 60)

    /// A Mac plays a DualSense's haptics and speaker itself, as it does in a stream.
    static let clientCaps = ConnectOffer.onMac ? PunktfunkConnection.clientCapPadAudio : 0

    /// Blocks on the handshake: never on the main thread. `settings` are the session's
    /// (`EffectiveSettings.forPadSession`). Only a paired host is dialed. One too old for pad
    /// sessions refuses with `hostNeedsUpdate` and never streams instead. `unlock`, `onPending`
    /// and `cancel` are `PunktfunkConnection.init`'s.
    public static func connect(
        host: StoredHost, settings: EffectiveSettings, gamepad: PunktfunkConnection.GamepadType,
        identity: ClientIdentity?, pq: PQTrust?, profileID: String? = nil,
        unlock: ProfileUnlock? = nil, onPending: OnPending? = nil, cancel: ConnectCancel? = nil
    ) throws -> PunktfunkConnection {
        guard let pin = host.pinnedSHA256 else { throw PunktfunkClientError.invalidPin }
        return try PunktfunkConnection(
            host: host.address, port: host.port,
            width: mode.width, height: mode.height, refreshHz: mode.hz,
            pinSHA256: pin, identity: identity, pq: pq, gamepad: gamepad, clientCaps: clientCaps,
            profileID: profileID, deliveryFlags: PunktfunkConnection.deliveryPadOnly,
            settings: settings, unlock: unlock, onPending: onPending, cancel: cancel)
    }
}
