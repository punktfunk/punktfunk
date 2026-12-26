// The host's own sound on this device while it is a controller for that host (CONTEXT.md, *Pad
// session*). A stream's `SessionAudio` plays it on the pad session's connection, with no microphone
// and no picture to keep step with. The host's own speakers keep playing.

import Foundation
import PunktfunkShared

private let log = ClientLog(category: "audio")

/// Off until `set(true)`, and stored nowhere. What can block runs on one serial queue in the order
/// it was asked for, so an Off has let go of the audio session before the next On takes it.
/// Nothing on that queue waits for the main thread, where a quitting Mac app waits for the session
/// to close.
@MainActor
public final class HostSound: ObservableObject {
    /// One run of the sound, as closures so a test needs no audio device.
    struct Player {
        let start: @MainActor () -> Void
        /// Returns once the output is released.
        let stop: @Sendable () -> Void
    }

    @Published public private(set) var isOn = false
    /// Counts the changes of `isOn`. A start whose change is no longer the newest does nothing.
    private var change = 0
    private var player: Player?
    private let queue = DispatchQueue(
        label: "io.unom.punktfunk.audio.host-sound", qos: .userInitiated)
    private let dropQueued: @Sendable () -> Void
    private let ask: @Sendable (Bool) -> Bool
    private let makePlayer: @MainActor () -> Player

    /// nil toward a host that takes no ask for its sound: such a session has no switch.
    public convenience init?(
        connection: PunktfunkConnection, speakerUID: String, spatialAudio: Bool
    ) {
        self.init(
            takesAsks: connection.takesAudioAsks,
            dropQueued: { connection.dropQueuedAudio() },
            ask: { connection.requestAudio($0) },
            makePlayer: {
                let audio = SessionAudio(connection: connection)
                return Player(
                    start: {
                        audio.start(
                            speakerUID: speakerUID, micUID: "", micChannel: 0, micEnabled: false,
                            echoCancel: false, spatialAudio: spatialAudio)
                    },
                    stop: { audio.stop() })
            })
    }

    init?(
        takesAsks: Bool, dropQueued: @escaping @Sendable () -> Void,
        ask: @escaping @Sendable (Bool) -> Bool, makePlayer: @escaping @MainActor () -> Player
    ) {
        guard takesAsks else { return nil }
        self.dropQueued = dropQueued
        self.ask = ask
        self.makePlayer = makePlayer
    }

    /// Play the host's sound here, or stop. On asks the host first and then starts the output; Off
    /// releases the output first and then tells the host. An ask that can't go out turns it off
    /// again.
    public func set(_ on: Bool) {
        guard on != isOn else { return }
        log.info("host sound during a pad session: \(on ? "on" : "off")")
        isOn = on
        change += 1
        guard on else {
            queue.async { [player, ask] in
                player?.stop()
                _ = ask(false)
            }
            player = nil
            return
        }
        let run = makePlayer()
        player = run
        queue.async { [weak self, change, dropQueued, ask] in
            // What came in after an earlier Off is old by now.
            dropQueued()
            let asked = ask(true)
            DispatchQueue.main.async {
                guard let self, self.change == change else { return }
                if asked { run.start() } else { self.set(false) }
            }
        }
    }

    /// Wait until every change so far is carried out. Off the main thread.
    public nonisolated func settle() { queue.sync {} }
}
