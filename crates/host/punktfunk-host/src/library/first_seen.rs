//! When this host first listed each title: `title-first-seen.json` in the config dir.
//!
//! A side table like `stats.rs`, kept when a title leaves so that it returns with its time. A
//! title is recorded from the catalog, so a source that is switched off keeps it too.

use super::*;
use std::collections::HashMap;
use std::sync::Mutex;

/// The name stays outside `library*`, the files whose stamps rebuild the list: the build
/// itself writes this one.
const FILE: &str = "title-first-seen.json";

#[derive(Debug, Default, Serialize, Deserialize)]
struct FirstSeenFile {
    /// [`key`] → Unix ms. 0 for a title listed before this file was.
    #[serde(default)]
    titles: BTreeMap<String, u64>,
}

/// A title's key in the file. An unclaimed provider row is keyed by its source's own id: a
/// title that leaves and returns gets a new library id.
fn key(e: &CustomEntry) -> String {
    match (&e.store, &e.provider, &e.external_id) {
        (None, Some(provider), Some(external)) => format!("{provider}/{external}"),
        _ => library_id_for(e),
    }
}

/// Library id → first-seen time of each of `rows`, recording those the file does not hold.
/// The write that creates the file gives every title 0, the profiles' own titles included. A
/// file that does not parse is left as it is, and no title gets a time.
pub(crate) fn first_seen<'a>(
    rows: impl IntoIterator<Item = &'a CustomEntry>,
) -> HashMap<String, u64> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _serial = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = pf_paths::config_dir().join(FILE);
    let mut file: FirstSeenFile = match read_json_for_write(&path) {
        Ok(file) => file,
        Err(e) => {
            tracing::warn!(error = %e, "first-seen times not read");
            return HashMap::new();
        }
    };
    let new_file = !path.exists();
    let now = if new_file { 0 } else { crate::clock::unix_ms() };
    let known = file.titles.len();
    let seen: HashMap<String, u64> = rows
        .into_iter()
        .map(|e| (library_id_for(e), *file.titles.entry(key(e)).or_insert(now)))
        .collect();
    // An empty library is no baseline: its first titles are.
    if file.titles.len() == known {
        return seen;
    }
    if new_file {
        for id in View::layers().iter().flat_map(own_titles).map(|t| t.id) {
            file.titles.entry(id).or_insert(now);
        }
    }
    let saved = serde_json::to_vec_pretty(&file)
        .map_err(anyhow::Error::from)
        .and_then(|json| Ok(pf_paths::replace_secret_file(&path, &json)?));
    if let Err(e) = saved {
        tracing::warn!(error = %e, "first-seen times not written");
    }
    seen
}
