//! When this host first listed each title: `title-first-seen.json` in the config dir.
//!
//! A side table like `stats.rs`, kept when a title leaves so that it returns with its time. A
//! title is recorded from the catalog, so a source that is switched off keeps it too.
//!
//! The door lists the owner's library in the place of the owner's host. It takes in the times
//! that host kept, from the supervisor's copy beside the library ([`take_in`]). The owner's host
//! still lists for its plugins and for launches, so a title new to both may reach either first.

use super::*;
use pf_paths::seat::FIRST_SEEN;
use std::collections::HashMap;
use std::sync::Mutex;

/// [`FIRST_SEEN`]. Its name stays outside `library*`, the files whose stamps rebuild the list: the
/// build itself writes this one.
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

/// Adds the owner's times to the door's. The earlier of two is when the box first listed the
/// title. Any time beats 0: a host whose file is younger than the title has no better.
fn take_in(titles: &mut BTreeMap<String, u64>, owners: BTreeMap<String, u64>) {
    for (key, theirs) in owners {
        let ours = titles.entry(key).or_insert(theirs);
        if *ours == 0 || (1..*ours).contains(&theirs) {
            *ours = theirs;
        }
    }
}

/// Library id → first-seen time of each of `rows`, recording those the file does not hold.
/// The first times on this host are 0 for every title, the profiles' own titles included. A file
/// that does not parse is left as it is, and no title gets a time. The door's file also holds the
/// owner's times, so it loses none when their copy is absent or does not parse.
pub(crate) fn first_seen<'a>(
    rows: impl IntoIterator<Item = &'a CustomEntry>,
) -> HashMap<String, u64> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _serial = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = pf_paths::config_dir().join(FIRST_SEEN);
    let mut file: FirstSeenFile = match read_json_for_write(&path) {
        Ok(file) => file,
        Err(e) => {
            tracing::warn!(error = %e, "first-seen times not read");
            return HashMap::new();
        }
    };
    let before = file.titles.clone();
    if pf_paths::seat::role().is_door() {
        let copy = pf_paths::seat::library_dir().join(FIRST_SEEN);
        let owners: FirstSeenFile = read_json_or_default(&copy);
        take_in(&mut file.titles, owners.titles);
    }
    let first = file.titles.is_empty();
    let now = if first { 0 } else { crate::clock::unix_ms() };
    let seen: HashMap<String, u64> = rows
        .into_iter()
        .map(|e| (library_id_for(e), *file.titles.entry(key(e)).or_insert(now)))
        .collect();
    // An empty library is no baseline: its first titles are.
    if file.titles == before {
        return seen;
    }
    if first {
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
