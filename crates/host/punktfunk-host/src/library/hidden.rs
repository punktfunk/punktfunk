//! Per-title hide list. `scanners.rs` hides a whole source; this hides one id.
//!
//! A side table, not a field on the entry: plugin titles are rebuilt on every
//! reconcile, so a flag written onto one would vanish at the next.
//! Keys are library ids (`library_id_for`) — the same pin GameStream app ids and
//! client art caches use.
//!
//! [`all_games`](crate::library::all_games) drops hidden ids from every play
//! surface, including launch resolution. The console still lists them so they
//! can be un-hidden. Nothing is deleted. Pin `library-hidden.json` in the tests
//! below.

use super::*;

/// `library-hidden.json`. Not shared with `library-scanners.json`: `steam` is a
/// source id, `steam:70` is a title id — mixing them corrupts both.
#[derive(Debug, Default, Serialize, Deserialize)]
struct HiddenSettings {
    #[serde(default)]
    hidden: Vec<String>,
}

const FILE: &str = "library-hidden.json";

/// Malformed or absent file → nothing hidden. A bad parse must show too much,
/// not an empty library.
fn load_settings(view: &View) -> HiddenSettings {
    read_json_or_default(&view.path(FILE))
}

/// The ids the box hides.
pub(crate) fn hidden_ids() -> HashSet<String> {
    load_settings(&View::default()).ids()
}

/// What a view's library leaves out of every play surface, read once per list.
pub(crate) struct Withheld {
    /// The ids the box hides.
    pub(crate) by_box: HashSet<String>,
    /// The ids the profile in view hides itself.
    pub(crate) by_profile: HashSet<String>,
    /// The age limit of the profile in view.
    pub(crate) age: AgeLimit,
    /// The launcher accounts it plays as.
    pub(crate) accounts: Accounts,
}

impl Withheld {
    pub(crate) fn load(view: &View) -> Self {
        let own = view
            .own_file(FILE)
            .map(|path| read_json_or_default::<HiddenSettings>(&path).ids());
        Self {
            by_box: hidden_ids(),
            by_profile: own.unwrap_or_default(),
            age: AgeLimit::load(view),
            accounts: Accounts::load(view),
        }
    }

    /// The box or the profile in view hides title `id`.
    pub(crate) fn hides(&self, id: &str) -> bool {
        self.by_box.contains(id) || self.by_profile.contains(id)
    }

    /// `g` is hidden, the age limit holds it back, or its accounts leave it out.
    pub(crate) fn holds(&self, g: &GameEntry) -> bool {
        self.hides(&g.id) || self.age.holds(g) || self.accounts.of(g).is_some()
    }
}

impl HiddenSettings {
    /// The hidden ids, less the host's own [`GAME_MODE_ID`] tile, which no hide takes away.
    fn ids(self) -> HashSet<String> {
        self.hidden
            .into_iter()
            .filter(|id| id != GAME_MODE_ID)
            .collect()
    }
}

/// `library.changed` source. A missing `:` yields the whole id, not `""` —
/// a blank source matches no cache key.
pub(super) fn store_of(id: &str) -> &str {
    id.split_once(':').map_or(id, |(store, _)| store)
}

/// Hides `id` in `view`'s layer. Not checked against the live catalog: a title can be absent
/// (launcher closed, disk unmounted) and the hide must still stick when it returns. Load-edit-save
/// runs under one lock, and a file that does not parse is refused rather than replaced.
pub fn set_entry_hidden(view: &View, id: &str, hidden: bool) -> Result<bool> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _serial = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut settings: HiddenSettings = read_json_for_write(&view.path(FILE))?;
    let was_hidden = settings.hidden.iter().any(|h| h == id);
    if was_hidden == hidden {
        return Ok(hidden);
    }
    if hidden {
        settings.hidden.push(id.to_string());
        settings.hidden.sort();
        settings.hidden.dedup();
    } else {
        settings.hidden.retain(|h| h != id);
    }
    save_json(&view.path(FILE), &serde_json::to_string_pretty(&settings)?)?;
    crate::events::emit(crate::events::EventKind::LibraryChanged {
        source: store_of(id).to_string(),
    });
    Ok(hidden)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Event source is the store prefix: client caches and console invalidation
    /// group on that, not the whole id.
    #[test]
    fn store_of_takes_the_prefix_and_tolerates_a_bare_id() {
        assert_eq!(store_of("steam:70"), "steam");
        assert_eq!(store_of("custom:abc"), "custom");
        // External ids may contain `:`. Split on the first, or the store is wrong.
        assert_eq!(store_of("heroic:legendary:fc0b13b7"), "heroic");
        assert_eq!(store_of("weird-no-colon"), "weird-no-colon");
    }

    #[test]
    fn malformed_settings_hide_nothing() {
        let s: HiddenSettings = serde_json::from_str("{ not json").unwrap_or_default();
        assert!(s.hidden.is_empty());
        let s: HiddenSettings = serde_json::from_str("{}").expect("an empty object is valid");
        assert!(s.hidden.is_empty(), "absent key means nothing hidden");
    }

    /// The persisted shape is the contract an operator may hand-edit — pin it.
    #[test]
    fn settings_roundtrip_the_documented_shape() {
        let s: HiddenSettings =
            serde_json::from_str(r#"{"hidden":["steam:70","lutris:4"]}"#).expect("parses");
        assert_eq!(s.hidden, vec!["steam:70", "lutris:4"]);
        let json = serde_json::to_string(&s).expect("serializes");
        assert_eq!(json, r#"{"hidden":["steam:70","lutris:4"]}"#);
    }

    /// A hide of the host's Game Mode tile, written or hand-edited, takes nothing away.
    #[test]
    fn the_game_mode_tile_cannot_be_hidden() {
        let s = HiddenSettings {
            hidden: vec![GAME_MODE_ID.into(), "steam:70".into()],
        };
        assert_eq!(s.ids(), HashSet::from(["steam:70".to_string()]));
    }
}
