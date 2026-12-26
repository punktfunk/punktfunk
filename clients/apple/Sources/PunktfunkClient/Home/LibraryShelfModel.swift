// One shelf's titles and the host work that writes them: load, watch, `/status`, title acts. One
// model per host and profile for the run, shared by the Library and search tabs: a pick hands
// `LibraryView` another model, and its filter, scroll and toolbar stay up. Notices, art, the
// keyboard cursor and focus stay the view's.

import PunktfunkKit
import SwiftUI

@MainActor @Observable
final class LibraryShelfModel {
    /// The host and profile this shelf belongs to (`shelf(for:)`).
    let key: String
    /// The titles, where they came from, and what the host runs: `LibraryShelf.reduce` fills it.
    private(set) var shelf = LibraryShelf.State() {
        didSet {
            let limits = AgeRating.limits(shelf.games.lazy.flatMap { $0.ageRatings?.known ?? [] })
            if limits != ageLimits { ageLimits = limits }
        }
    }
    /// The limits the age filter offers for these titles; empty offers no filter.
    private(set) var ageLimits: [AgeRating] = []
    /// The name of the limit picked in the age filter, "" for any rating. Lives as long as this
    /// model, so it is still set after a stream; never stored.
    var agePick = ""
    /// The picked limit, or nil once the titles no longer offer it.
    var ageLimit: AgeRating? { ageLimits.first { $0.name == agePick } }
    /// The profile this shelf plays as, while the host lets this device hide its titles
    /// (`HideForMe.offer`). nil offers nothing.
    private(set) var hidesFor: ListedProfile?
    /// The running load began over remembered titles, so its waking note shows at once.
    private(set) var remembered = false
    /// No load has begun on this shelf this run.
    private(set) var untouched = true
    /// Where the library watch resumes, from the last catalog the host answered. nil watches
    /// nothing.
    @ObservationIgnored private var watchCursor: UInt64?

    private static var opened: [String: LibraryShelfModel] = [:]

    init(key: String) {
        self.key = key
    }

    /// The shelf of `host` as it plays now: the host and its picked profile, which the catalog
    /// cache is keyed by too.
    static func shelf(for host: StoredHost) -> LibraryShelfModel {
        let key = "\(host.id.uuidString)|\(host.pickedProfile?.id ?? "")"
        if let model = opened[key] { return model }
        let model = LibraryShelfModel(key: key)
        opened[key] = model
        return model
    }

    /// The shelf as last drawn, loading, before the first frame: the load re-derives its error,
    /// wake offer and note. The host list's last answer says what runs, so the Running row
    /// stands before the host is asked.
    func reopen(host: StoredHost) {
        if let up = NowPlayingStore.shared.games(for: host) { shelf.run(up) }
        shelf.errorText = nil
        shelf.wakeOffered = false
        markLoading()
    }

    /// Marks the shelf loading, noting whether its titles were already remembered.
    func markLoading() {
        untouched = false
        remembered = shelf.servedFromCacheAt != nil
        shelf.loading = true
    }

    /// Fills the shelf: the cached catalog, then the host's, then what it runs, then whether
    /// this device may hide the profile's titles. Every path ends with `loading` false unless
    /// it is cancelled, which a pull waits for.
    func load(host: StoredHost, autoWake: Bool) async {
        // The demo host serves no management API; its shelf is built in.
        if DemoMode.isDemo(host) {
            shelf.games = DemoMode.games
            shelf.running = [:]
            shelf.servedFromCacheAt = nil
            shelf.errorText = nil
            shelf.loading = false
            return
        }
        markLoading()
        shelf.errorText = nil
        shelf.wakeOffered = false
        // Dev hook, the twin of the desktop console's `PUNKTFUNK_FAKE_LIBRARY`: a file holding
        // the host's `/api/v1/library` JSON (or the shared collate vectors file, whose `library`
        // array is the same shape) stands in for the host, so the grid, the sort bar and the
        // collections can be exercised on a Mac with no host at all. No wake, no cache, no
        // `/status`, and no art — the posters are placeholders.
        if let fake = ProcessInfo.processInfo.environment["PUNKTFUNK_FAKE_LIBRARY"], !fake.isEmpty {
            loadFake(path: fake)
            return
        }
        guard let target = MgmtTarget.make(host: host).target(orSay: {
            shelf = LibraryShelf.State()
            shelf.errorText = $0
        })
        else {
            shelf.loading = false
            return
        }

        // The last-known titles go up before the host is asked, marked as remembered, and the
        // box is woken while the player is still choosing: opening the library is the earliest
        // honest signal that someone intends to play. Auto-wake off asks once and offers a wake.
        let events = LibraryLoad.run(
            target: target, hostID: host.id.uuidString, wakeMacs: host.wakeMacs,
            autoWake: autoWake, profile: host.pickedProfile?.id)
        let canWake = WakePolicy.canWake(host.wakeMacs)
        watchCursor = nil
        for await event in events {
            let next = LibraryShelf.reduce(shelf, event, autoWake: autoWake, canWake: canWake)
            // The first titles on an empty shelf come in, and the Running row comes and goes
            // animated; every other change lands as it is.
            if shelf.games.isEmpty != next.games.isEmpty || shelf.resumable != next.resumable {
                withAnimation(.smooth(duration: 0.3)) { shelf = next }
            } else {
                shelf = next
            }
            switch event {
            case .fetched(_, let seq): watchCursor = seq
            case .status(let answer?): NowPlayingStore.shared.adopt(answer.games, for: host)
            case .cached, .waking, .failed, .status(nil): break
            }
        }
        // The profile's own enumerate row says whether this device may hide its titles; with no
        // saved pick nothing is asked.
        var listed: [ListedProfile]?
        let pick = host.pickedProfile?.id
        if pick != nil { listed = (try? await LibraryClient.profiles(target)) ?? nil }
        if Task.isCancelled { return }
        hidesFor = HideForMe.offer(listed: listed, pick: pick)
    }

    /// Replaces the titles in place as the host's library changes, from where the last load
    /// left off, until the task ends: no spinner, no stale note, no error. `leaving` hears which
    /// titles are about to go, while they are still on the shelf; `changed`, the new titles.
    func watch(
        host: StoredHost, leaving: (Set<String>) -> Void, changed: ([GameEntry]) -> Void
    ) async {
        guard let since = watchCursor, case .success(let target) = MgmtTarget.make(host: host)
        else { return }
        let changes = LibraryLoad.changes(
            target: target, hostID: host.id.uuidString, profile: host.pickedProfile?.id,
            since: since)
        for await change in changes {
            if Task.isCancelled { return }
            watchCursor = change.cursor
            leaving(Set(shelf.games.map(\.id)).subtracting(change.games.map(\.id)))
            shelf = LibraryShelf.reduce(
                shelf, .fetched(change.games, seq: nil), autoWake: false, canWake: false)
            changed(change.games)
        }
    }

    /// What the host runs and downloads, and what this device may do there. A read the host
    /// didn't answer changes nothing.
    func refreshStatus(host: StoredHost) async {
        guard case .success(let target) = MgmtTarget.make(host: host) else { return }
        let answer = await LibraryClient.statusIfAnswered(target)
        shelf = shelf.applying(answer)
        // The host cards read what runs from the store: hand it this answer rather than let
        // their TTL ask again. It also carries what no badge can: an untracked launch has no id.
        if let answer { NowPlayingStore.shared.adopt(answer.games, for: host) }
    }

    /// Asks the host to end `game`. Gone either way drops the badge; otherwise the answer is
    /// why it was refused, or why there was no way to ask.
    func endGame(_ game: GameEntry, on host: StoredHost) async -> String? {
        var notice: String?
        guard let target = MgmtTarget.make(host: host).target(orSay: { notice = $0 })
        else { return notice }
        let outcome = await LibraryClient.endGame(appID: game.id, on: target)
        guard outcome.gameGone else { return outcome.notice(title: game.title) }
        shelf.running[game.id] = nil
        NowPlayingStore.shared.invalidate(host)
        return nil
    }

    /// Asks the host to change `game`'s files. A removal turns the tile to "not installed"; a
    /// refusal, or no way to ask, is the answer.
    func changeInstall(_ game: GameEntry, _ action: InstallAction, on host: StoredHost) async -> String? {
        var notice: String?
        guard let target = MgmtTarget.make(host: host).target(orSay: { notice = $0 })
        else { return notice }
        let outcome = await LibraryClient.changeInstall(appID: game.id, action: action, on: target)
        if outcome == .done, action == .remove,
           let i = shelf.games.firstIndex(where: { $0.id == game.id }) {
            shelf.games[i].install?.state = "missing"
        }
        return outcome == .done ? nil : outcome.notice(action, title: game.title)
    }

    /// The host took `game` off this shelf (`hidden`) or gave it back. The shelf and the cached
    /// catalog follow with no new fetch.
    func moved(_ game: GameEntry, hidden: Bool, hostID: String) {
        if hidden {
            shelf.games.removeAll { $0.id == game.id }
        } else if !shelf.games.contains(where: { $0.id == game.id }) {
            shelf.games.append(game)
        }
        let profile = hidesFor?.id
        Task {
            await LibraryCache.shared?.noteHidden(
                game.id, back: hidden ? nil : game, hostID: hostID, profile: profile)
        }
    }

    /// The `PUNKTFUNK_FAKE_LIBRARY` path: a plain `[GameEntry]` array, or a `{ "library": [...] }`
    /// wrapper (the shared vectors file). A bad file reads as an error state, not a crash.
    private func loadFake(path: String) {
        defer { shelf.loading = false }
        struct Wrapped: Decodable { let library: [GameEntry] }
        shelf = LibraryShelf.State()
        guard let data = FileManager.default.contents(atPath: path) else {
            shelf.games = []
            shelf.errorText = "PUNKTFUNK_FAKE_LIBRARY: can't read \(path)"
            return
        }
        let decoder = JSONDecoder()
        if let list = try? decoder.decode([GameEntry].self, from: data) {
            shelf.games = list.launchersFirst
        } else if let wrapped = try? decoder.decode(Wrapped.self, from: data) {
            shelf.games = wrapped.library.launchersFirst
        } else {
            shelf.games = []
            shelf.errorText = "PUNKTFUNK_FAKE_LIBRARY: \(path) is not a library JSON"
        }
    }

    #if DEBUG
    /// The shot harness's phase in place of the fetch, over a fresh shelf. Only the loading
    /// phases keep `loading`. `hides` names the profile the shelf may hide titles for.
    func applyShot(_ phase: ShotLibraryPhase, hides: String?) {
        hidesFor = hides.map { ListedProfile(id: "shot", displayName: $0, person: true) }
        shelf = LibraryShelf.State()
        switch phase {
        case .loading:
            shelf.loading = true
        case .error(let text):
            shelf.errorText = text
        case .empty:
            break
        case .catalog(let list, let staleness, let up):
            shelf.games = list.launchersFirst
            shelf.servedFromCacheAt = staleness == .none ? nil : Date()
            shelf.loading = staleness == .waking
            shelf.running = Dictionary(
                up.compactMap { id in ShotMock.running(id).map { (id, $0) } },
                uniquingKeysWith: { first, _ in first })
        }
    }
    #endif
}
