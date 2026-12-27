//! Age ratings of games (PEGI, ESRB, USK) and the one rule for "rated up to". A profile's age
//! limit on the host and the library filter of every client decide by [`AgeRating::admits`].
//!
//! A rating is stored, sent and shown by its name, `PEGI 12`, the same in every language. The
//! Swift and Kotlin twins run `clients/shared/age-rating-vectors.json`; change the rule there
//! first.

#[cfg(feature = "serde")]
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Each board's ratings, mildest first, with the age one stands for. A rating for everyone
/// stands for 3, as the mildest of PEGI does.
const RATINGS: [(&str, u8); 15] = [
    ("PEGI 3", 3),
    ("PEGI 7", 7),
    ("PEGI 12", 12),
    ("PEGI 16", 16),
    ("PEGI 18", 18),
    ("ESRB E", 3),
    ("ESRB E10+", 10),
    ("ESRB T", 13),
    ("ESRB M", 17),
    ("ESRB AO", 18),
    ("USK 0", 3),
    ("USK 6", 6),
    ("USK 12", 12),
    ("USK 16", 16),
    ("USK 18", 18),
];

/// One rating of one board: its place in [`RATINGS`], so ratings sort by board, mildest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AgeRating(u8);

impl AgeRating {
    /// A limit that admits the least.
    pub const MILDEST: AgeRating = AgeRating(0);

    /// Every rating, by board, mildest first.
    pub fn all() -> impl Iterator<Item = AgeRating> {
        (0..RATINGS.len() as u8).map(AgeRating)
    }

    /// The rating called `name`, in any case. `None` for one this build doesn't know.
    pub fn parse(name: &str) -> Option<AgeRating> {
        let name = name.trim();
        Self::all().find(|r| r.name().eq_ignore_ascii_case(name))
    }

    /// `PEGI 12`.
    pub fn name(self) -> &'static str {
        RATINGS[usize::from(self.0)].0
    }

    /// The age it stands for.
    pub fn age(self) -> u8 {
        RATINGS[usize::from(self.0)].1
    }

    /// `PEGI`, `ESRB` or `USK`.
    pub fn board(self) -> &'static str {
        self.name().split_once(' ').map_or("", |(board, _)| board)
    }

    /// Whether a game rated `ratings` is within this limit. The limit's own board decides where
    /// it rated the game, else the strictest age any other board gave. `None`: no rating.
    pub fn admits(self, ratings: &[AgeRating]) -> Option<bool> {
        let strictest = |own: bool| {
            let counted = ratings.iter().filter(|r| !own || r.board() == self.board());
            counted.map(|r| r.age()).max()
        };
        let age = strictest(true).or_else(|| strictest(false))?;
        Some(age <= self.age())
    }

    /// The limits worth offering for games rated `present`: each board among them, without its
    /// strictest rating, which would leave nothing out.
    pub fn limits(present: impl IntoIterator<Item = AgeRating>) -> Vec<AgeRating> {
        let boards: std::collections::BTreeSet<&str> =
            present.into_iter().map(AgeRating::board).collect();
        Self::all()
            .filter(|r| r.age() < 18 && boards.contains(r.board()))
            .collect()
    }
}

#[cfg(feature = "serde")]
impl Serialize for AgeRating {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

#[cfg(feature = "serde")]
impl<'de> Deserialize<'de> for AgeRating {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        Self::parse(&name)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown age rating {name:?}")))
    }
}

/// A list of ratings as a peer sent it, sorted, each once. A name this build doesn't know is left
/// out: the game then counts by its other ratings, or as one with none.
#[cfg(feature = "serde")]
pub fn known<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<AgeRating>, D::Error> {
    let names = Option::<Vec<String>>::deserialize(d)?.unwrap_or_default();
    let mut ratings: Vec<AgeRating> = names.iter().filter_map(|n| AgeRating::parse(n)).collect();
    ratings.sort_unstable();
    ratings.dedup();
    Ok(ratings)
}

#[cfg(all(test, feature = "serde"))]
mod tests {
    use super::*;

    fn ratings(v: &serde_json::Value) -> Vec<AgeRating> {
        known(v).expect("a list of names")
    }

    #[test]
    fn vectors_match_the_shared_file() {
        let raw = include_str!("../../../../clients/shared/age-rating-vectors.json");
        let v: serde_json::Value = serde_json::from_str(raw).unwrap();
        let table: Vec<(&str, u8)> = v["ratings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let age = r["age"].as_u64().unwrap();
                (r["name"].as_str().unwrap(), age as u8)
            })
            .collect();
        assert_eq!(table, RATINGS);
        for case in v["admits"].as_array().unwrap() {
            let limit = AgeRating::parse(case["limit"].as_str().unwrap()).unwrap();
            let got = limit.admits(&ratings(&case["ratings"]));
            assert_eq!(got, case["admits"].as_bool(), "{case}");
        }
        for case in v["limits"].as_array().unwrap() {
            let got = AgeRating::limits(ratings(&case["present"]));
            let want: Vec<AgeRating> = ratings(&case["limits"]);
            assert_eq!(got, want, "{case}");
        }
    }

    #[test]
    fn a_name_nobody_knows_is_left_out_of_a_list_and_refused_alone() {
        let v = serde_json::json!(["ESRB T", "CERO B", "pegi 12", "PEGI 12"]);
        let names: Vec<&str> = ratings(&v).iter().map(|r| r.name()).collect();
        assert_eq!(names, ["PEGI 12", "ESRB T"]);
        assert!(ratings(&serde_json::Value::Null).is_empty());
        assert!(serde_json::from_str::<AgeRating>("\"CERO B\"").is_err());
        let mildest = serde_json::to_string(&AgeRating::MILDEST).unwrap();
        assert_eq!(mildest, "\"PEGI 3\"");
    }
}
