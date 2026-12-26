// Age ratings of games (PEGI, ESRB, USK) and the one rule for "rated up to": the Swift twin of
// punktfunk-core's `age_rating.rs`. Both replay `clients/shared/age-rating-vectors.json`; change
// the rule there first.

import Foundation

/// One rating of one board, by its name: `PEGI 12`, the same in every language.
public struct AgeRating: Hashable, Sendable {
    public let name: String
    /// The age it stands for. A rating for everyone stands for 3, as the mildest of PEGI does.
    let age: Int

    /// Every rating, by board, mildest first.
    static let all: [AgeRating] = [
        ("PEGI 3", 3), ("PEGI 7", 7), ("PEGI 12", 12), ("PEGI 16", 16), ("PEGI 18", 18),
        ("ESRB E", 3), ("ESRB E10+", 10), ("ESRB T", 13), ("ESRB M", 17), ("ESRB AO", 18),
        ("USK 0", 3), ("USK 6", 6), ("USK 12", 12), ("USK 16", 16), ("USK 18", 18),
    ].map { AgeRating(name: $0, age: $1) }

    /// The rating called `name`, in any case; nil for one this build doesn't know.
    static func parse(_ name: String) -> AgeRating? {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        return all.first { $0.name == name }
    }

    /// `PEGI`, `ESRB` or `USK`.
    private var board: Substring { name.prefix { $0 != " " } }

    /// Whether a game rated `ratings` is within this limit. The limit's own board decides where
    /// it rated the game, else the strictest age any other board gave. nil: no rating.
    func admits(_ ratings: [AgeRating]) -> Bool? {
        let own = ratings.filter { $0.board == board }
        return (own.isEmpty ? ratings : own).map(\.age).max().map { $0 <= age }
    }

    /// The limits worth offering for games rated `present`: each board among them, without its
    /// strictest rating, which would leave nothing out.
    public static func limits(_ present: some Sequence<AgeRating>) -> [AgeRating] {
        let boards = Set(present.map(\.board))
        return all.filter { $0.age < 18 && boards.contains($0.board) }
    }
}

/// One game's ratings, in the order of `AgeRating.all`, each once. A name this build doesn't
/// know is left out, and a value that is no list of names reads as an empty list: a rating is
/// never worth an empty library.
public struct AgeRatings: Codable, Hashable, Sendable {
    public let known: [AgeRating]

    public init(from decoder: Decoder) throws {
        let names = (try? decoder.singleValueContainer().decode([String].self)) ?? []
        let given = Set(names.compactMap(AgeRating.parse))
        known = AgeRating.all.filter(given.contains)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(known.map(\.name))
    }

    /// `PEGI 12, ESRB T`.
    public var text: String { known.map(\.name).joined(separator: ", ") }
}
