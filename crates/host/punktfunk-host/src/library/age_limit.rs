//! A profile's age limit: the strictest rating its library shows, and the titles the operator
//! allows past it. `library-age-limit.json` in the profile's layer, written by the operator alone.
//!
//! [`AgeRating::admits`] decides. A title with no known rating is held back like one rated above
//! the limit, launchers too, until the operator allows it. A profile's own title that no plugin
//! found ([`GameEntry::by_hand`]) counts as one with no rating: its person may have written it. The
//! limit is on the library and on what starts from it; it closes neither the desktop nor a store's
//! own window.

use super::*;
use punktfunk_core::age_rating::AgeRating;

const FILE: &str = "library-age-limit.json";

/// `library-age-limit.json`, and what the console reads and writes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AgeLimit {
    /// The strictest rating shown. Absent: no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>, example = "PEGI 12")]
    pub limit: Option<AgeRating>,
    /// Library ids shown whatever their rating. Kept while there is no limit.
    #[serde(default)]
    pub allowed: BTreeSet<String>,
}

/// How a profile's age limit treats a title.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AgeStanding {
    /// Held back: rated above the limit, or not rated.
    Held,
    /// The limit would hold it back, and the operator allows it.
    Allowed,
}

impl AgeLimit {
    /// `view`'s. The box's own view has none. A file that can't be read or parsed holds back all
    /// it can, so damage never shows a title the operator held back.
    pub(crate) fn load(view: &View) -> Self {
        let Some(path) = view.own_file(FILE) else {
            return Self::default();
        };
        read_json_for_write(&path).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "age limit unreadable — the lowest one applies");
            Self {
                limit: Some(AgeRating::MILDEST),
                allowed: BTreeSet::new(),
            }
        })
    }

    /// `None` for a title within the limit, or with no limit set.
    pub(crate) fn standing(&self, g: &GameEntry) -> Option<AgeStanding> {
        let ratings: &[AgeRating] = if g.by_hand { &[] } else { &g.meta.age_ratings };
        if self.limit?.admits(ratings) == Some(true) {
            return None;
        }
        Some(match self.allowed.contains(&g.id) {
            true => AgeStanding::Allowed,
            false => AgeStanding::Held,
        })
    }

    pub(crate) fn holds(&self, g: &GameEntry) -> bool {
        self.standing(g) == Some(AgeStanding::Held)
    }
}

/// Changes `view`'s limit file by `edit`, under one lock. A file that does not parse is refused
/// rather than replaced. `None`: `view` is the box's own, which has no limit.
fn edit_age_limit(view: &View, edit: impl FnOnce(&mut AgeLimit)) -> Result<Option<AgeLimit>> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _serial = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = view.own_file(FILE) else {
        return Ok(None);
    };
    let had: AgeLimit = read_json_for_write(&path)?;
    let mut next = had.clone();
    edit(&mut next);
    if next != had {
        save_json(&path, &serde_json::to_string_pretty(&next)?)?;
        crate::events::emit(crate::events::EventKind::LibraryChanged {
            source: "manual".into(),
        });
    }
    Ok(Some(next))
}

/// Sets or, with `None`, lifts the limit. The allowed titles stay.
pub fn set_age_limit(view: &View, limit: Option<AgeRating>) -> Result<Option<AgeLimit>> {
    edit_age_limit(view, |a| a.limit = limit)
}

/// Allows title `id` past the limit, or takes that back. Not checked against the live catalog, as
/// [`set_entry_hidden`] is not.
pub fn set_age_allowed(view: &View, id: &str, allowed: bool) -> Result<Option<AgeLimit>> {
    edit_age_limit(view, |a| {
        if allowed {
            a.allowed.insert(id.to_string());
        } else {
            a.allowed.remove(id);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(id: &str, ratings: &[&str]) -> GameEntry {
        let mut g = game_mode_entry(true, false).expect("a tile");
        g.id = id.into();
        g.meta.age_ratings = ratings.iter().filter_map(|r| AgeRating::parse(r)).collect();
        g
    }

    #[test]
    fn a_limit_holds_back_what_is_above_it_and_what_has_no_rating() {
        let a: AgeLimit =
            serde_json::from_str(r#"{"limit":"PEGI 12","allowed":["steam:3","steam:4"]}"#).unwrap();
        let of = |g: &GameEntry| a.standing(g);
        assert_eq!(of(&game("steam:1", &["PEGI 12", "ESRB T"])), None);
        assert_eq!(of(&game("steam:2", &["PEGI 16"])), Some(AgeStanding::Held));
        assert_eq!(
            of(&game("steam:3", &["PEGI 16"])),
            Some(AgeStanding::Allowed)
        );
        assert_eq!(of(&game("steam:4", &[])), Some(AgeStanding::Allowed));
        // A launcher, and the host's own tile: neither has a rating.
        assert_eq!(of(&game(GAME_MODE_ID, &[])), Some(AgeStanding::Held));
        // An own title counts by its rating, unless its person may have typed that rating.
        let mut own = game("own:3f9a0c1b2d4e", &["PEGI 3"]);
        own.own = true;
        assert_eq!(of(&own), None);
        own.by_hand = true;
        assert_eq!(of(&own), Some(AgeStanding::Held));

        let none = AgeLimit {
            limit: None,
            ..a.clone()
        };
        assert_eq!(none.standing(&game("steam:2", &["PEGI 16"])), None);
        assert!(!none.holds(&game("steam:5", &[])));
    }
}
