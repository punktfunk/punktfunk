//! The launcher accounts on this host, and whose games a profile's library shows.
//!
//! A plugin reports the accounts its launcher knows ([`Catalog::accounts`]) and tags each title
//! with the accounts it belongs to and those that hide it ([`TitleAccounts`]). A profile without
//! a sign-in of its own picks the accounts it plays as; [`pf_seats::account_choice`] is the rule.
//!
//! The choice doesn't layer: the owner's is in the library folder and any other profile's in its
//! layer, and one profile's never narrows another's. A seat's own sign-in is its account, so it
//! has no choice: of the shortcuts in the owner's Steam it lists what the owner's choice shows,
//! and a game installed on the box whichever accounts it belongs to.

use super::*;
use pf_seats::account_choice::{Choice, LeftOut, FILE};
use std::sync::Arc;

/// Accounts one plugin may report, and one title may name.
const ACCOUNTS_MAX: usize = 32;
/// The longest account id and name, in bytes.
const TEXT_MAX: usize = 128;

/// One account a plugin's launcher knows on this host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LauncherAccount {
    /// The launcher's own stable id for it.
    #[schema(example = "76561")]
    pub id: String,
    /// What the console calls it.
    pub name: String,
}

/// Whose a title is, in the ids its plugin reports. Empty on both: every account's. Only a
/// provider sets them, and a bad id is dropped.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TitleAccounts {
    /// The accounts the title belongs to. Absent: all of them.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub accounts: BTreeSet<String>,
    /// The accounts that hide the title in the launcher.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden_by: BTreeSet<String>,
}

/// Why the accounts of the profile in view leave a title out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AccountStanding {
    /// It belongs to other accounts.
    Other,
    /// Its account hides it in the launcher.
    Hidden,
}

/// One source's accounts and the ones the profile in view plays as.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct SourceAccounts {
    /// The plugin that reported them.
    #[schema(example = "steam")]
    pub source: String,
    pub label: String,
    pub accounts: Vec<LauncherAccount>,
    /// The chosen account ids. Empty: every account's titles show.
    pub chosen: Vec<String>,
}

fn is_text(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= TEXT_MAX && !s.chars().any(char::is_control)
}

/// `accounts` without a row with a bad or repeated id. One with a bad name goes by its id.
pub(super) fn sanitize_accounts(accounts: Vec<LauncherAccount>) -> Vec<LauncherAccount> {
    let mut seen = HashSet::new();
    accounts
        .into_iter()
        .filter(|a| is_text(&a.id) && seen.insert(a.id.clone()))
        .take(ACCOUNTS_MAX)
        .map(|a| LauncherAccount {
            name: Some(a.name).filter(|n| is_text(n)).unwrap_or(a.id.clone()),
            id: a.id,
        })
        .collect()
}

/// `tags` without a bad id.
pub(super) fn sanitize_tags(tags: &mut TitleAccounts) {
    for ids in [&mut tags.accounts, &mut tags.hidden_by] {
        let kept = std::mem::take(ids).into_iter().filter(|id| is_text(id));
        *ids = kept.take(ACCOUNTS_MAX).collect();
    }
}

/// `view`'s choice file: the owner's on a host that plays the box's library as a seat.
fn file_of(view: &View) -> PathBuf {
    match view.reach.own_host {
        true => view.base().path(FILE),
        false => view.path(FILE),
    }
}

/// The accounts in effect in one view, read once per list.
pub(crate) struct Accounts {
    choice: Choice,
    catalog: Arc<Catalog>,
    /// The view is of a host that plays the box's library with a sign-in of its own.
    own_host: bool,
}

impl Accounts {
    pub(crate) fn load(view: &View) -> Self {
        let catalog = catalog();
        let mut choice: Choice = read_json_or_default(&file_of(view));
        choice.retain(|plugin, id| {
            let reported = catalog.accounts.get(plugin);
            reported.is_some_and(|all| all.iter().any(|a| a.id == id))
        });
        Self {
            choice,
            catalog,
            own_host: view.reach.own_host,
        }
    }

    /// Why a title `provider` published with `tags` is left out; `None` when it shows, as every
    /// title no plugin published does. On a seat only a Steam shortcut can belong to others: it
    /// comes from the owner's Steam, while an installed game is played with the seat's own sign-in.
    fn standing(
        &self,
        provider: Option<&str>,
        launch: Option<&LaunchSpec>,
        tags: &TitleAccounts,
    ) -> Option<AccountStanding> {
        let out = self
            .choice
            .leaves_out(provider?, &tags.accounts, &tags.hidden_by)?;
        match out {
            LeftOut::Other if self.own_host && scanners::shortcut(launch).is_none() => None,
            LeftOut::Other => Some(AccountStanding::Other),
            LeftOut::Hidden => Some(AccountStanding::Hidden),
        }
    }

    /// [`Self::standing`] of a listed title. A profile's own title is its own sign-in's.
    pub(crate) fn of(&self, g: &GameEntry) -> Option<AccountStanding> {
        let provider = g.provider.as_deref().filter(|_| !g.own);
        self.standing(provider, g.launch.as_ref(), &g.accounts)
    }

    /// [`Self::standing`] of a title in the box's catalog.
    pub(crate) fn of_entry(&self, e: &CustomEntry) -> Option<AccountStanding> {
        self.standing(e.provider.as_deref(), e.launch.as_ref(), &e.accounts)
    }

    /// The names of the accounts `g` belongs to, unless every reported account has it. None for a
    /// profile's own title, whose tags name the accounts of its seat.
    pub(crate) fn names(&self, g: &GameEntry) -> Vec<String> {
        let provider = g.provider.as_ref().filter(|_| !g.own);
        let reported = provider.and_then(|p| self.catalog.accounts.get(p));
        let all = reported.map_or(&[][..], Vec::as_slice);
        let theirs = all.iter().filter(|a| g.accounts.accounts.contains(&a.id));
        let names: Vec<String> = theirs.map(|a| a.name.clone()).collect();
        match names.len() < all.len() {
            true => names,
            false => Vec::new(),
        }
    }
}

/// Every source with accounts, and what `view` chose, sorted by source.
pub fn source_accounts(view: &View) -> Vec<SourceAccounts> {
    let Accounts {
        choice, catalog, ..
    } = Accounts::load(view);
    let sources = catalog.accounts.iter().filter(|(_, all)| !all.is_empty());
    sources
        .map(|(source, all)| SourceAccounts {
            source: source.clone(),
            label: store_label(source),
            accounts: all.clone(),
            chosen: (choice.chosen.get(source).into_iter().flatten().cloned()).collect(),
        })
        .collect()
}

/// What came of a choice.
pub enum Chose {
    Done(Vec<SourceAccounts>),
    /// `source` reported no accounts, or not one of those named.
    Unknown,
}

/// Makes `ids` the accounts `view` plays as on `source`; none shows every account's titles. Emits
/// `library.changed` on a change. A file that does not parse is refused rather than replaced.
pub fn choose_accounts(view: &View, source: &str, ids: BTreeSet<String>) -> Result<Chose> {
    let catalog = catalog();
    let reported = catalog.accounts.get(source).map_or(&[][..], Vec::as_slice);
    if reported.is_empty() || !ids.iter().all(|id| reported.iter().any(|a| a.id == *id)) {
        return Ok(Chose::Unknown);
    }
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let serial = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = file_of(view);
    let had: Choice = read_json_for_write(&path)?;
    let mut next = had.clone();
    match ids.is_empty() {
        true => next.chosen.remove(source),
        false => next.chosen.insert(source.to_string(), ids),
    };
    if next != had {
        save_json(&path, &serde_json::to_string_pretty(&next)?)?;
        crate::events::emit(crate::events::EventKind::LibraryChanged {
            source: source.to_string(),
        });
    }
    drop(serial);
    Ok(Chose::Done(source_accounts(view)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_account_row_costs_itself_alone() {
        let row = |id: &str, name: &str| LauncherAccount {
            id: id.into(),
            name: name.into(),
        };
        let long = "x".repeat(TEXT_MAX + 1);
        let kept = sanitize_accounts(vec![
            row("1", "Ann"),
            row("1", "Again"),
            row("", "No id"),
            row("a\nb", "Control"),
            row("2", " "),
            row("3", &long),
        ]);
        assert_eq!(kept, [row("1", "Ann"), row("2", "2"), row("3", "3")]);

        let mut tags = TitleAccounts {
            accounts: ["1".into(), long].into(),
            hidden_by: ["\u{7}".into()].into(),
        };
        sanitize_tags(&mut tags);
        assert_eq!(tags.accounts, BTreeSet::from(["1".to_string()]));
        assert!(tags.hidden_by.is_empty());
    }
}
