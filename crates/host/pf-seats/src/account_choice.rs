//! Which launcher accounts' games a library shows. A plugin tags a title with the accounts it
//! belongs to and those that hide it. A profile's choice, in [`FILE`], names the accounts it
//! plays as, per plugin. The host lists by it, and the owner's also says which of the owner's
//! Steam shortcuts a seat gets.
//!
//! - A title with no tag belongs to every account.
//! - With no choice, every account's titles show, less those any account hides.
//! - A choice that names no account the plugin still reports counts as none.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The owner's choice in the library folder, any other profile's in its layer.
pub const FILE: &str = "library-accounts.json";

/// [`FILE`]: the chosen account ids by plugin id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    #[serde(default)]
    pub chosen: BTreeMap<String, BTreeSet<String>>,
}

/// Why a title is left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftOut {
    /// It belongs to none of the chosen accounts.
    Other,
    /// Each account that would show it hides it in the launcher.
    Hidden,
}

impl Choice {
    /// Drops each account that `reported`, given the plugin and the account id, doesn't know.
    pub fn retain(&mut self, reported: impl Fn(&str, &str) -> bool) {
        for (plugin, ids) in &mut self.chosen {
            ids.retain(|id| reported(plugin, id));
        }
    }

    /// Why a title of `plugin` is left out, `None` when it shows. `belongs` and `hidden_by` are
    /// its tags.
    pub fn leaves_out(
        &self,
        plugin: &str,
        belongs: &BTreeSet<String>,
        hidden_by: &BTreeSet<String>,
    ) -> Option<LeftOut> {
        let Some(chosen) = self.chosen.get(plugin).filter(|c| !c.is_empty()) else {
            return (!hidden_by.is_empty()).then_some(LeftOut::Hidden);
        };
        let mut mine = chosen
            .iter()
            .filter(|id| belongs.is_empty() || belongs.contains(*id))
            .peekable();
        if mine.peek().is_none() {
            return Some(LeftOut::Other);
        }
        mine.all(|id| hidden_by.contains(id))
            .then_some(LeftOut::Hidden)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|s| (*s).to_string()).collect()
    }

    fn choice(ids: &[&str]) -> Choice {
        Choice {
            chosen: BTreeMap::from([("steam".to_string(), set(ids))]),
        }
    }

    #[test]
    fn a_choice_shows_its_accounts_titles_and_what_every_account_has() {
        let a = choice(&["a"]);
        let out = |c: &Choice, belongs: &[&str], hidden: &[&str]| {
            c.leaves_out("steam", &set(belongs), &set(hidden))
        };
        assert_eq!(out(&a, &[], &[]), None);
        assert_eq!(out(&a, &["a"], &[]), None);
        assert_eq!(out(&a, &["a", "b"], &["b"]), None);
        assert_eq!(out(&a, &["b"], &[]), Some(LeftOut::Other));
        assert_eq!(out(&a, &[], &["a"]), Some(LeftOut::Hidden));
        assert_eq!(out(&a, &[], &["b"]), None);
        // Of two chosen accounts, one that shows the title is enough.
        assert_eq!(out(&choice(&["a", "b"]), &[], &["a"]), None);
        assert_eq!(
            out(&choice(&["a", "b"]), &["a"], &["a"]),
            Some(LeftOut::Hidden)
        );
        // No choice: everyone's titles, less what anyone hides.
        assert_eq!(out(&Choice::default(), &["b"], &[]), None);
        assert_eq!(out(&Choice::default(), &[], &["b"]), Some(LeftOut::Hidden));
        assert_eq!(a.leaves_out("other", &set(&["b"]), &set(&[])), None);
    }

    #[test]
    fn a_choice_of_accounts_that_are_gone_is_none() {
        let mut c = choice(&["gone"]);
        c.retain(|plugin, id| plugin == "steam" && id == "a");
        assert_eq!(c.leaves_out("steam", &set(&["a"]), &set(&[])), None);
    }
}
