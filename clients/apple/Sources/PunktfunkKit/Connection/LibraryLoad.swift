// One library load, shared by the touch grid and the console shelf: the cached catalog first,
// a wake for a sleeping host, the host's catalog with retries while it boots, then what it runs.
// Each shell draws the events its own way.

import Foundation
import PunktfunkShared

/// One step of a library load, in the order `LibraryLoad` yields them.
public enum LibraryLoadEvent: Sendable {
    /// The catalog as last seen, launchers first, before the host is asked.
    case cached(CachedLibrary)
    /// A Wake-on-LAN packet went out; the fetch retries while the host boots.
    case waking
    /// The host's catalog, launchers first. The cache holds it too. `seq` is where a library
    /// watch starts (``LibraryLoad/changes(target:hostID:profile:since:)``); nil opens none.
    case fetched([GameEntry], seq: UInt64?)
    /// The catalog fetch gave up. `hadCache`: a cached catalog is up and stays.
    case failed(LibraryError, hadCache: Bool)
    /// What the host runs and downloads, and this device's grants there; nil when the host
    /// didn't answer, which changes nothing on screen. Always the last event.
    case status((games: [RunningGame], downloads: [HostDownload], grants: UInt32?)?)
}

/// The load's sequence over its host. `run` builds one for a real host; a test fakes the calls.
public struct LibraryLoad {
    /// The fetch retries for a minute while a woken box boots: this many fetches, `retryEvery`
    /// apart.
    static let wakeAttempts = 12

    var hostID: String
    /// The profile the shelf is for: only its own cached catalog goes up.
    var profile: String? = nil
    var cache: LibraryCache?
    /// Sends the wake; nil asks the host once.
    var wake: (() -> Void)?
    var fetch: () async throws -> LibraryClient.Catalog
    var status: () async -> (games: [RunningGame], downloads: [HostDownload], grants: UInt32?)?
    /// Between fetches while a woken box boots, and after a failed fetch a change asked for.
    var retryEvery: UInt64 = 5 * NSEC_PER_SEC

    /// The line a screen with no headline of its own shows for a failed load.
    public static func failure(_ error: LibraryError) -> String {
        let why = error.errorDescription ?? ""
        switch error {
        case .pairAgain, .hostNeedsUpdate: return why
        default: return L10n.libLoadFailedWhy(why: why)
        }
    }

    /// Load `target`'s library as `profile` plays it, cached under `hostID`. When
    /// `WakePolicy.autoWakes` the host (`autoWake` is the player's setting), it wakes the host
    /// first and retries an unreachable fetch while it boots; otherwise it asks once. Cancelling
    /// the consumer cancels the load.
    public static func run(
        target: MgmtTarget, hostID: String, wakeMacs: [String], autoWake: Bool, profile: String?
    ) -> AsyncStream<LibraryLoadEvent> {
        // Sent on every open, not only when the host looks offline: an awake machine ignores a
        // magic packet, and finding out first costs more than sending it.
        let wake: (() -> Void)? =
            WakePolicy.autoWakes(wakeMacs, autoWake: autoWake)
            ? {
                DispatchQueue.global(qos: .userInitiated).async { // blocking sends
                    PunktfunkConnection.wakeOnLAN(macs: wakeMacs, lastKnownIP: target.address)
                }
            }
            : nil
        let load = LibraryLoad(target: target, hostID: hostID, profile: profile, wake: wake)
        return AsyncStream { continuation in
            let task = Task {
                await load.events { continuation.yield($0) }
                continuation.finish()
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    /// The host's library as it changes after a load, from `since` (``LibraryLoadEvent/fetched(_:seq:)``):
    /// each catalog ``watch(next:cursor:emit:)`` fetches, with the cursor a watch opened later
    /// resumes from. Ends when the host refuses the watch; cancelling the consumer ends it.
    public static func changes(
        target: MgmtTarget, hostID: String, profile: String?, since: UInt64
    ) -> AsyncStream<(games: [GameEntry], cursor: UInt64)> {
        let load = LibraryLoad(target: target, hostID: hostID, profile: profile, wake: nil)
        return AsyncStream { continuation in
            let task = Task {
                if let watch = LibraryWatch(target, since: since) {
                    await load.watch(next: watch.next, cursor: { watch.cursor }) {
                        continuation.yield(($0, $1))
                    }
                }
                continuation.finish()
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    /// The whole load, each step handed to `emit`. Stops quietly once cancelled. A catalog is
    /// cached as the profile it came back as: a gone profile's fallback is the box's.
    func events(_ emit: (LibraryLoadEvent) -> Void) async {
        var cached = await cache?.load(hostID: hostID, profile: profile)
        if var shelf = cached {
            shelf.games = shelf.games.launchersFirst
            cached = shelf
            emit(.cached(shelf))
        }
        if let wake {
            wake()
            emit(.waking)
        }
        let attempts = wake == nil ? 1 : Self.wakeAttempts
        for attempt in 0..<attempts {
            if Task.isCancelled { return }
            do {
                let fetched = try await fetch()
                let games = fetched.games.launchersFirst
                emit(.fetched(games, seq: fetched.seq))
                await cache?.store(games, hostID: hostID, profile: fetched.profile)
                break
            } catch {
                if Task.isCancelled { return }
                let failure = error as? LibraryError ?? .unreachable(error.localizedDescription)
                // Only "can't reach it" is worth waiting out: a refused certificate stays refused.
                guard case .unreachable = failure, attempt + 1 < attempts else {
                    emit(.failed(failure, hadCache: cached != nil))
                    break
                }
                try? await Task.sleep(nanoseconds: retryEvery)
            }
        }
        if Task.isCancelled { return }
        emit(.status(await status()))
    }

    /// After a load: each change `next` reports fetches the catalog again, quietly, with no
    /// cached step, no wake and nothing on screen when it fails, which is tried again
    /// `retryEvery` later. The catalog is cached and handed to `emit` with `cursor` as it stood
    /// before the fetch. An empty answer keeps the shelf: that is a host between scans more
    /// often than an empty library. Stops quietly once cancelled or `next` says unsupported.
    func watch(
        next: () async -> LibraryWatch.Next, cursor: () -> UInt64,
        emit: (_ games: [GameEntry], _ cursor: UInt64) -> Void
    ) async {
        // When the fetch a change asked for is due: at once, or after a failed one.
        var owed: ContinuousClock.Instant?
        while !Task.isCancelled {
            switch await next() {
            case .unsupported: return
            case .changed: owed = .now
            case .idle: break
            }
            guard let due = owed, due <= .now else { continue }
            let at = cursor()
            do {
                let fetched = try await fetch()
                owed = nil
                let games = fetched.games.launchersFirst
                if Task.isCancelled { return }
                if games.isEmpty { continue }
                emit(games, at)
                await cache?.store(games, hostID: hostID, profile: fetched.profile)
            } catch {
                owed = .now + .nanoseconds(Int64(retryEvery))
            }
        }
    }
}

extension LibraryLoad {
    /// The load of `target`'s catalog as `profile` plays it, cached under `hostID`. Out here, so
    /// the struct keeps the memberwise init a test fakes the calls through.
    fileprivate init(target: MgmtTarget, hostID: String, profile: String?, wake: (() -> Void)?) {
        self.init(
            hostID: hostID, profile: profile, cache: LibraryCache.shared, wake: wake,
            fetch: { try await LibraryClient.fetch(target, as: profile) },
            status: { await LibraryClient.statusIfAnswered(target) })
    }
}
