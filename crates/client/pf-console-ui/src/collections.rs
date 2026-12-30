//! The Games tab's Collections row: one tile per platform or store group.
//!
//! [`crate::collate`] groups the shelf's list. OK on a tile pushes a `LibraryScreen` with
//! the group as its filter rather than a filtered copy, so the art pump, fetch, and shared
//! model never learn a collection exists. A tile is as wide as the home's host tile.

use crate::collate::{regroup, GroupBy, GroupKey};
use crate::library::LibraryGame;
use crate::widgets::cover::FAN;
use pf_client_core::library::ArtKind;
use std::collections::HashSet;

/// One tile: the filter its drill-in applies and the titles its deck fans.
#[derive(PartialEq)]
pub(crate) struct Collection {
    pub key: GroupKey,
    pub label: String,
    pub count: usize,
    /// Indices into the shelf's games, front card first. Titles that have a cover come before those
    /// that have none.
    pub fan: Vec<usize>,
}

impl Collection {
    /// Platform or store, so two "Steam" buckets stay distinct.
    pub(crate) fn kind(&self) -> &'static str {
        match &self.key {
            GroupKey::Store(_) => pf_l10n::client::lib_collection_kind_store(),
            GroupKey::Platform(_) | GroupKey::Other | GroupKey::Launchers => {
                pf_l10n::client::lib_collection_kind_platform()
            }
        }
    }
}

/// The row's tiles, each group in the order of `sorted` ([`regroup`]) and with no title that
/// `sorted` lacks; none with fewer than two, as [`crate::collate::worth_browsing`] says.
/// Launchers keep their own row.
pub(crate) fn collections(games: &[LibraryGame], sorted: &[usize]) -> Vec<Collection> {
    let mut groups = regroup(games, sorted, GroupBy::Platform);
    let listed: HashSet<usize> = sorted.iter().copied().collect();
    for g in &mut groups {
        g.games.retain(|i| listed.contains(i));
    }
    groups.retain(|g| g.key != GroupKey::Launchers && !g.games.is_empty());
    if groups.len() < 2 {
        return Vec::new();
    }
    groups
        .into_iter()
        .map(|g| {
            let covered = |i: &&usize| games[**i].art.has(ArtKind::Cover);
            let bare = g.games.iter().filter(|i| !covered(i));
            let all = g.games.iter().filter(covered).chain(bare);
            Collection {
                count: g.games.len(),
                fan: all.copied().take(FAN).collect(),
                key: g.key,
                label: g.label,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collate::{filtered, SortKey};

    fn game(id: &str, launcher: bool, platform: Option<&str>) -> LibraryGame {
        LibraryGame {
            id: id.into(),
            title: id.into(),
            store: "steam".into(),
            launcher,
            platform: platform.map(str::to_string),
            ..Default::default()
        }
    }

    /// Launchers have their own row, and a single group is the whole library again.
    #[test]
    fn the_row_leaves_launchers_out_and_needs_two_groups() {
        let one = [
            game("l", true, None),
            game("a", false, None),
            game("b", false, None),
        ];
        let sorted = |games: &[LibraryGame]| filtered(games, SortKey::HostOrder, None);
        assert!(
            collections(&one, &sorted(&one)).is_empty(),
            "a launcher and one store made a row"
        );
        let mut two = one.to_vec();
        two.push(game("p", false, Some("PS2")));
        let row = collections(&two, &sorted(&two));
        let labels: Vec<&str> = row.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["PS2", "Steam"]);
        assert_eq!(row[1].fan, [1, 2], "the deck fans the group's own titles");
        two[2].art.portrait = Some("/b".into());
        let row = collections(&two, &sorted(&two));
        assert_eq!(row[1].fan, [2, 1], "one that has a cover comes first");
    }
}
