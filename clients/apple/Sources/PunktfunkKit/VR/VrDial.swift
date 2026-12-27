// The connect a VR stream dials: what it offers the host and which screens it asks for.

#if os(macOS) || os(visionOS)
import Foundation
import PunktfunkCore

/// The connect a VR stream dials: the saved host's pins and what the session's settings ask for,
/// as far as a headset can take it.
public enum VrDial {
    /// HEVC, and PyroWave where this device decodes it. The player's codec pick decides between the
    /// two; any other pick reads as HEVC.
    static func codecs(setting: String, pyroWave: Bool) -> (offered: UInt8, preferred: UInt8) {
        let offered = PunktfunkConnection.codecHEVC | (pyroWave ? PunktfunkConnection.codecPyroWave : 0)
        let pick = PunktfunkConnection.codecByte(setting)
        return (offered, offered & pick == pick && pick != 0 ? pick : 0)
    }

    /// The window session's own offer for `settings`, at the headset's `mode`. Of the video caps
    /// only 4:4:4 goes out, and HDR with its 10 bits where the headset shows it. The 10-bit SDR
    /// setting asks for nothing here. A host can still answer 10 bits with 10-bit SDR: each picture's
    /// transfer curve, not its depth, decides how it is drawn.
    static func offer(
        _ settings: EffectiveSettings, headset: VrHeadset, mode: (width: UInt32, height: UInt32, hz: UInt32),
        pyroWave: Bool, hw444: @autoclosure () -> Bool, hw444TenBit: @autoclosure () -> Bool
    ) -> ConnectOffer {
        var settings = settings
        settings.tenBitSdr = false
        var offer = ConnectOffer.resolve(
            settings, mode: mode, displayHDR: headset.peakOverSdrWhite > 1, pyroWave: pyroWave, av1: false,
            hw444EightBit: hw444(), hw444TenBit: hw444TenBit(), mac: false)
        (offer.videoCodecs, offer.preferredCodec) = codecs(setting: settings.codec, pyroWave: pyroWave)
        offer.videoCaps &= PunktfunkConnection.videoCap10Bit | PunktfunkConnection.videoCapHDR
            | PunktfunkConnection.videoCap444
        // Of the Mac's own client caps: the pad's sound. The headset draws no host cursor.
        offer.clientCaps |= PunktfunkConnection.clientCapPadAudio
        return offer
    }

    /// A VR connect asks for the room screen beside the eyes' `mode`, at the session's whole rate and
    /// with 1.75 texels to a panel pixel (`VrRoomScreen.widthDeg`). The ask is in the handshake's first
    /// message, so a host that answers without VR reads it as a plain session's. It builds a second display
    /// 1.5 s later at the earliest, and `connect`'s caller has closed such a session by then.
    static func screens(beside mode: (width: UInt32, height: UInt32, hz: UInt32)) -> ScreenAsk {
        var eyes = PunktfunkScreen(), room = PunktfunkScreen()
        (eyes.width, eyes.height, eyes.refresh_hz, eyes.primary) = (mode.width, mode.height, mode.hz, 1)
        (room.index, room.width, room.height, room.refresh_hz) = (VrRoomScreen.screen, 2560, 1440, mode.hz)
        room.x = Int32(mode.width)
        return ScreenAsk(records: [eyes, room], views: [], areas: [])
    }

    /// Blocks on the handshake: never on the main thread. The connection's settings name the
    /// preset to the host and carry the PyroWave quality; of the host's own screens none is asked for.
    /// The rate goes out whole and to the millihertz, as a window session's does.
    ///
    /// The controller type goes out as the player set it. Automatic stays automatic, for the host to
    /// choose; a window session names the kind of the gamepad at the device instead.
    ///
    /// It plays as the profile the card shows. A window session's connect may first ask the player for a
    /// profile or its password, or wake its seat; this one doesn't. The host then refuses a profile that is
    /// gone, locked or without a running seat, and the stream's end says why.
    ///
    /// A client that can't show a room screen says so by `roomScreen`: the eyes would give up bitrate for it.
    public static func connect(
        host: StoredHost, settings: EffectiveSettings, headset: VrHeadset,
        width: UInt32, height: UInt32, refreshMilliHz: UInt32, identity: ClientIdentity?, pq: PQTrust?,
        roomScreen: Bool = true
    ) throws -> PunktfunkConnection {
        let ask = Self.offer(
            settings, headset: headset, mode: (width, height, UInt32(RefreshRate.whole(milliHz: Int(refreshMilliHz)))),
            pyroWave: MetalWaveletDecoder.supported, hw444: Stage444Probe.hwDecode444_8bit,
            hw444TenBit: Stage444Probe.hwDecode444_10bit)
        var settings = settings
        settings.hostScreen = ""
        return try PunktfunkConnection(
            host: host.address, port: host.port, width: ask.width, height: ask.height,
            refreshHz: ask.hz, refreshMilliHz: refreshMilliHz, pinSHA256: host.pinnedSHA256, identity: identity, pq: pq,
            gamepad: .init(rawValue: UInt32(clamping: settings.gamepadType)) ?? .auto,
            bitrateKbps: ask.bitrateKbps, videoCaps: ask.videoCaps,
            audioChannels: ask.audioChannels,
            audioRateHz: ask.audioRateHz, audioBits: ask.audioBits,
            videoCodecs: ask.videoCodecs, preferredCodec: ask.preferredCodec,
            clientCaps: ask.clientCaps, profileID: host.pickedProfile?.id, settings: settings,
            screens: roomScreen ? screens(beside: (ask.width, ask.height, ask.hz)) : .none, vrHeadset: headset)
    }
}
#endif
