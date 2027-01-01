// The touch shelf's decisions: which titles each of its rows holds, what a load event does to
// the shelf, and which acts a title offers. Pure values over `LibraryCollation`'s rules, so
// `LibraryShelfTests` pins them; `LibraryView` gathers the facts and draws the result.

import Foundation
import PunktfunkShared

public enum LibraryShelf {
    /// One headed block of posters.
    public typealias Section = (label: String, games: [GameEntry])

    /// The Library tab's title rows, from one pass over the catalog.
    public struct Rows {
        /// The games this device can resume, in the shelf's sort.
        public var running: [GameEntry]
        /// Played titles, newest first, at most `recentLimit`.
        public var recent: [GameEntry]
        /// Favorite titles, in the shelf's sort.
        public var favorites: [GameEntry]
        /// The launcher entries, in the host's order.
        public var launchers: [GameEntry]
        /// The Games section: the titles less their launchers, which have their own row.
        public var games: [Section]
    }

    /// The Recent row's length.
    static let recentLimit = 12

    /// `games` collated by the shared rules: launchers lead, then one section per group under
    /// `groupBy` (none: one section of games), each in `sort`. Under `hostOrder` a running title
    /// leads its group (`LibraryOrder`); any other sort places it by its key. The desktop tile is
    /// never a section's. `limit` leaves out as in `rows`.
    public static func grid(
        _ games: [GameEntry], sort: LibrarySortKey, groupBy: LibraryGroupBy?,
        running: Set<String>, limit: AgeRating? = nil
    ) -> [Section] {
        let ordered = LibraryOrder.display(within(limit, games), running: running)
        return LibraryCollation.collate(ordered, sort: sort, groupBy: groupBy).map { group in
            // The ungrouped bucket names itself "All"; on this grid it is "Games".
            let label = groupBy == nil && group.key != .launchers
                ? String(localized: L10n.libSectionGames) : group.label
            return (label, group.indices.map { ordered[$0] })
        }
    }

    /// `games` rated `limit` or lower; all of them without a limit. A limit leaves out a title
    /// with no rating, and every launcher.
    private static func within(_ limit: AgeRating?, _ games: [GameEntry]) -> [GameEntry] {
        guard let limit else { return games }
        return games.filter { !$0.isLauncher && limit.admits($0.ageRatings?.known ?? []) == true }
    }

    /// The tab's rows over the titles `search` and the age `limit` leave. Each row is filtered
    /// before it is sorted, so a sort runs over its row and not the shelf. `resumable` holds the
    /// ids of the running games this device started.
    public static func rows(
        _ games: [GameEntry], sort: LibrarySortKey, groupBy: LibraryGroupBy?,
        running: Set<String>, resumable: Set<String> = [], favorites: Set<String>, search: String,
        limit: AgeRating? = nil
    ) -> Rows {
        let rated = within(limit, games)
        let shelf = search.isEmpty ? rated : rated.filter { $0.title.localizedStandardContains(search) }
        let titles = shelf.filter { !$0.isLauncher }
        let played = titles.filter { ($0.stats?.lastPlayedUnixMs ?? 0) > 0 }
        let recent = LibraryCollation.collate(played, sort: .recent, groupBy: nil).first?.indices ?? []
        func sorted(_ ids: Set<String>) -> [GameEntry] {
            let row = shelf.filter { ids.contains($0.id) }
            return LibraryCollation.collate(row, sort: sort, groupBy: nil)
                .flatMap(\.indices).map { row[$0] }
        }
        return Rows(
            running: sorted(resumable),
            recent: recent.prefix(recentLimit).map { played[$0] },
            favorites: sorted(favorites),
            launchers: shelf.filter(\.isLauncher),
            games: grid(titles, sort: sort, groupBy: groupBy, running: running))
    }

    /// `grid` and `rows` for one view, remembered: a redraw that changes none of their inputs (a
    /// cursor move, a width, a spinner) gets the last answer back. Two copies of one catalog
    /// compare by their shared storage, so asking again costs no pass over the titles.
    public final class Memo {
        private struct Key: Equatable {
            var games: [GameEntry]
            var sort: LibrarySortKey
            var groupBy: LibraryGroupBy?
            var running: Set<String>
            var resumable: Set<String> = []
            var favorites: Set<String> = []
            var search = ""
            var limit: AgeRating?
        }

        private var lastGrid: (key: Key, value: [Section])?
        private var lastRows: (key: Key, value: Rows)?

        public init() {}

        public func grid(
            _ games: [GameEntry], sort: LibrarySortKey, groupBy: LibraryGroupBy?,
            running: Set<String>, limit: AgeRating? = nil
        ) -> [Section] {
            let key = Key(games: games, sort: sort, groupBy: groupBy, running: running, limit: limit)
            return Self.remembered(&lastGrid, key) {
                LibraryShelf.grid(
                    games, sort: sort, groupBy: groupBy, running: running, limit: limit)
            }
        }

        public func rows(
            _ games: [GameEntry], sort: LibrarySortKey, groupBy: LibraryGroupBy?,
            running: Set<String>, resumable: Set<String>, favorites: Set<String>, search: String,
            limit: AgeRating? = nil
        ) -> Rows {
            let key = Key(
                games: games, sort: sort, groupBy: groupBy, running: running,
                resumable: resumable, favorites: favorites, search: search, limit: limit)
            return Self.remembered(&lastRows, key) {
                LibraryShelf.rows(
                    games, sort: sort, groupBy: groupBy, running: running,
                    resumable: resumable, favorites: favorites, search: search, limit: limit)
            }
        }

        /// The slot's value when its key equals `key`, else `make()`. The slot always takes the
        /// newest key, so an equal catalog fetched again is compared element by element once.
        private static func remembered<T>(
            _ slot: inout (key: Key, value: T)?, _ key: Key, _ make: () -> T
        ) -> T {
            let value = slot.flatMap { $0.key == key ? $0.value : nil } ?? make()
            slot = (key, value)
            return value
        }
    }

    /// The shelf a load fills: its titles, where they came from, and what the host runs.
    public struct State: Equatable {
        public var games: [GameEntry] = []
        public var loading = false
        public var errorText: String? { didSet { pairsAgain = false } }
        /// `errorText` asks for a new pairing, so the shelf offers it.
        public internal(set) var pairsAgain = false
        /// The host didn't answer and auto-wake is off: the shelf offers a wake.
        public var wakeOffered = false
        /// When the titles on screen were fetched, while they come from disk, not the host.
        public var servedFromCacheAt: Date?
        /// What the host has up, by library id: the Resume badge and End Game.
        public var running: [String: RunningGame] = [:]
        /// `/status` downloads by library id, and this device's grants there.
        public var downloads: [String: HostDownload] = [:]
        public var grants: UInt32?
        /// Moves on each time the host answers the catalog: a poster whose art all failed, while
        /// the host slept or before a reload, tries it again.
        public var artRound = 0

        public init() {}

        /// The titles of the Running row: the games this device can resume.
        public var resumable: Set<String> { Set(running.filter(\.value.resumable).keys) }

        /// Whether the titles are remembered rather than observed, and what the host is doing
        /// about it.
        public var staleness: LibraryStaleness {
            guard servedFromCacheAt != nil else { return .none }
            return loading ? .waking : .offline
        }

        /// A download runs, so the shelf reads `/status` again to move its percentage.
        public var polls: Bool { downloads.values.contains(where: \.live) }

        /// The shelf after a `/status` read. A miss (nil) keeps what the last answer said, so a
        /// download it showed live keeps the poll going.
        public func applying(
            _ answer: (games: [RunningGame], downloads: [HostDownload], grants: UInt32?)?
        ) -> State {
            guard let answer else { return self }
            var next = self
            next.run(answer.games)
            next.downloads = Dictionary(
                answer.downloads.map { ($0.appID, $0) }, uniquingKeysWith: { _, last in last })
            next.grants = answer.grants
            return next
        }

        /// Takes what the host has up. Of two sessions with one title up, the one this device
        /// may end stands for it.
        public mutating func run(_ games: [RunningGame]) {
            running = Dictionary(
                games.filter(\.isUp).compactMap { g in g.appID.map { ($0, g) } },
                uniquingKeysWith: { first, other in other.endable == true ? other : first })
        }
    }

    /// One load event applied to `state`. `autoWake` is the player's switch; `canWake`, whether
    /// a wake can reach the host (`WakePolicy.canWake`).
    public static func reduce(
        _ state: State, _ event: LibraryLoadEvent, autoWake: Bool, canWake: Bool
    ) -> State {
        var next = state
        switch event {
        case .cached(let cached):
            next.games = cached.games
            next.servedFromCacheAt = cached.fetchedAt
        case .waking:
            break
        case .fetched(let games, _):
            next.games = games
            next.servedFromCacheAt = nil
            next.errorText = nil
            next.artRound += 1
        case .failed(let error, _):
            // Titles on screen outrank the error; the staleness note carries the situation.
            if next.games.isEmpty {
                next.errorText = LibraryLoad.failure(error)
                next.pairsAgain = error.pairsAgain
            }
            if case .unreachable = error, !autoWake, canWake { next.wakeOffered = true }
        case .status(let answer):
            next = next.applying(answer)
            next.loading = false
        }
        return next
    }

    /// One act a title offers.
    public enum Act: Hashable, Sendable {
        /// Play, Resume (this device left the title running), or the desktop tile's Connect.
        case play, resume, desktop
        case favorite, unfavorite
        /// Takes the title off the shelf of the profile this device plays as, by its name.
        case hide(String)
        case details
        case copyLink
        /// The one change to the title's files this device may ask for.
        case files(InstallAction)
        /// The host runs a launch of this device's, so this device may end it.
        case endGame

        /// Pressed on the details sheet, the act runs once the sheet is down: what it presents,
        /// a session or End Game's confirmation, is lost over a sheet that is still leaving.
        public var waitsForDetailsToClose: Bool {
            switch self {
            case .play, .resume, .desktop, .endGame: true
            default: false
            }
        }

        /// The menu row's words; `install` sizes a download.
        public func label(_ install: TitleInstall?) -> String {
            switch self {
            case .play: String(localized: L10n.commonPlay)
            case .resume: String(localized: L10n.libResume)
            case .desktop: String(localized: L10n.libDesktopAction)
            case .favorite: String(localized: L10n.libFavoriteAdd)
            case .unfavorite: String(localized: L10n.libFavoriteRemove)
            case .hide(let name): L10n.libHideFor(name: name)
            case .details: String(localized: L10n.libTitleDetails)
            case .copyLink: String(localized: L10n.hostcardCopyLink)
            case .files(let action): action.label(install)
            case .endGame: String(localized: L10n.libEndGame)
            }
        }

        /// The menu row's SF Symbol.
        public var symbol: String {
            switch self {
            case .play, .resume, .desktop: "play.fill"
            case .favorite: "heart"
            case .unfavorite: "heart.slash"
            case .hide: "eye.slash"
            case .details: "info.circle"
            case .copyLink: "link"
            case .files(.install), .files(.resume): "arrow.down.circle"
            case .files(.pause): "pause.circle"
            case .files(.remove): "trash"
            case .endGame: "xmark.circle"
            }
        }
    }

    /// A title's acts in menu order: Play or Resume leads, then what a tap can't do.
    /// `favorite` is nil where favorites aren't offered, else whether the title is one. `hides`
    /// names the profile this device may hide titles for (`HideForMe.offer`); nil offers none.
    public static func acts(
        _ game: GameEntry, running: RunningGame?, download: HostDownload?, grants: UInt32?,
        canLaunch: Bool, favorite: Bool?, canCopyLink: Bool, hides: String? = nil
    ) -> [Act] {
        let desktop = game.id == LibraryCollation.desktopID
        var acts: [Act] = []
        if canLaunch {
            acts.append(desktop ? .desktop : running?.resumable == true ? .resume : .play)
        }
        if let favorite, !desktop { acts.append(favorite ? .unfavorite : .favorite) }
        if let hides, !desktop { acts.append(.hide(hides)) }
        if !desktop { acts.append(.details) }
        if canCopyLink { acts.append(.copyLink) }
        if let files = InstallAction.forTitle(game.install, download: download, grants: grants) {
            acts.append(.files(files))
        }
        if !desktop, running?.endable == true { acts.append(.endGame) }
        return acts
    }

    /// The tile that takes focus when `key` leaves `lists` (each row or section in order), with
    /// every key in `leaving`: the next in its row, else the one before, else the first of a row
    /// below, else the last of a row above. nil when nothing stays.
    public static func neighbour(
        of key: String, in lists: [[String]], leaving: Set<String> = []
    ) -> String? {
        let gone = leaving.union([key])
        guard let row = lists.firstIndex(where: { $0.contains(key) }),
              let at = lists[row].firstIndex(of: key)
        else { return nil }
        let stays = { (k: String) in !gone.contains(k) }
        if let next = lists[row][(at + 1)...].first(where: stays) { return next }
        if let before = lists[row][..<at].last(where: stays) { return before }
        if let below = lists[(row + 1)...].lazy.compactMap({ $0.first(where: stays) }).first {
            return below
        }
        return lists[..<row].reversed().lazy.compactMap { $0.last(where: stays) }.first
    }
}

/// The catalog's provenance, as the shelf states it. Three states rather than a flag, so
/// "waking the host…" never shows while nothing happens: the desktop console's
/// `Stale::{No, Waking, Offline}` (it also has `Checking`), with its wording.
public enum LibraryStaleness: Equatable, Sendable {
    case none
    /// Served from disk; a fetch (and a wake) is in flight.
    case waking
    /// Served from disk; the host did not answer.
    case offline

    /// The note the shelf shows, or nil when the titles are live.
    public var text: String? {
        switch self {
        case .none: return nil
        case .waking: return String(localized: L10n.libStaleWaking)
        case .offline: return String(localized: L10n.libStaleOffline)
        }
    }

    public var symbol: String {
        self == .waking ? "arrow.clockwise" : "wifi.slash"
    }
}

public extension LibraryGroupBy {
    /// The touch grid's stored grouping (`punktfunk.libraryGroupBy`): `platform`, `store`, or
    /// none for anything else.
    init?(stored: String) {
        switch stored {
        case "platform": self = .platform
        case "store": self = .store
        default: return nil
        }
    }
}
