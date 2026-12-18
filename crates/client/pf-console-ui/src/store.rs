//! Persistence seam between the console shell and its host.
//!
//! Screens mutate in-memory [`Settings`] and persist through [`SettingsStore`].
//! Call `load` immediately before every write: a whole-file store otherwise
//! reverts another writer's save. Desktop is `FileSettingsStore`
//! (`pf_client_core::trust` JSON). Android and Apple are [`SnapshotStore`] — the host
//! pushes a snapshot in and polls `saved_gen` out.
//!
//! The preset catalog is one list of [`PresetEntry`] in display order. Each entry carries
//! its overrides, so a settings row can say when a host's bound preset outranks the global.
//! A screen saves a preset through `ConsoleCmd::SavePreset`, never through the store.

use pf_client_core::presets::SettingsOverlay;
use pf_client_core::trust::{KnownHosts, Settings};
use std::sync::Arc;

/// One catalog entry: the overrides are in the console's settings encoding, empty for a
/// preset that sets nothing.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct PresetEntry {
    pub id: String,
    pub name: String,
    pub overrides: SettingsOverlay,
}

#[cfg(test)]
impl PresetEntry {
    /// An entry that overrides nothing.
    pub(crate) fn named(id: &str, name: &str) -> PresetEntry {
        PresetEntry {
            id: id.into(),
            name: name.into(),
            overrides: SettingsOverlay::default(),
        }
    }
}

pub trait SettingsStore: Send + Sync {
    /// Called at construction and immediately before every mutation. A whole-file store
    /// re-reads here; a snapshot store returns its copy.
    fn load(&self) -> Settings;
    /// The settings when a save landed since `seen` last looked, else `None`. Cheap enough
    /// for every frame: the file store takes the file's stamp, the snapshot its generation.
    /// A store with one reader keeps the default, which never reports a change.
    fn load_if_changed(&self, _seen: &mut Seen) -> Option<Settings> {
        None
    }
    /// Failures are the store's to log. The shell has already applied the change
    /// in memory and shows it as done.
    fn save(&self, settings: &Settings);
    /// The preset catalog in display order. A screen reads it when it opens and again at
    /// most twice a second.
    fn presets(&self) -> Vec<PresetEntry>;
    /// The store behind the carousel: copy-link reads a record's id from it, and the
    /// start-screen policy needs `paired` on every record, not only the drawn ones.
    fn known_hosts(&self) -> Arc<KnownHosts>;
}

/// What one reader last saw of the settings, for [`SettingsStore::load_if_changed`].
#[derive(Default)]
pub struct Seen {
    #[cfg(any(target_os = "linux", windows))]
    file: pf_client_core::trust::FileStamp,
    saved_gen: Option<u64>,
}

/// Desktop JSON via `pf_client_core::trust`. The rows read the catalog and the saved hosts
/// every frame, so each is held as last read and read again only when its file's stamp moves:
/// one `stat` a call. A save by this process always moves it.
#[cfg(any(target_os = "linux", windows))]
#[derive(Default)]
pub struct FileSettingsStore {
    catalog: std::sync::Mutex<Option<Stamped<pf_client_core::presets::PresetsFile>>>,
    known: std::sync::Mutex<Option<Stamped<KnownHosts>>>,
}

/// A store as last read, and the stamp its file had then.
#[cfg(any(target_os = "linux", windows))]
type Stamped<T> = (pf_client_core::trust::FileStamp, Arc<T>);

#[cfg(any(target_os = "linux", windows))]
impl FileSettingsStore {
    pub const fn new() -> FileSettingsStore {
        FileSettingsStore {
            catalog: std::sync::Mutex::new(None),
            known: std::sync::Mutex::new(None),
        }
    }

    /// `slot`'s store, read again by `load_if_changed` when its file moved.
    fn fresh<T: Default>(
        slot: &std::sync::Mutex<Option<Stamped<T>>>,
        load_if_changed: fn(&mut pf_client_core::trust::FileStamp) -> Option<T>,
    ) -> Arc<T> {
        let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
        let (seen, held) = slot.get_or_insert_with(Default::default);
        if let Some(read) = load_if_changed(seen) {
            *held = Arc::new(read);
        }
        held.clone()
    }

    fn catalog(&self) -> Arc<pf_client_core::presets::PresetsFile> {
        Self::fresh(
            &self.catalog,
            pf_client_core::presets::PresetsFile::load_if_changed,
        )
    }
}

#[cfg(any(target_os = "linux", windows))]
impl SettingsStore for FileSettingsStore {
    fn load(&self) -> Settings {
        Settings::load()
    }

    fn load_if_changed(&self, seen: &mut Seen) -> Option<Settings> {
        Settings::load_if_changed(&mut seen.file)
    }

    fn save(&self, settings: &Settings) {
        settings.save();
    }

    fn presets(&self) -> Vec<PresetEntry> {
        (self.catalog().presets.iter())
            .map(|p| PresetEntry {
                id: p.id.clone(),
                name: p.name.clone(),
                overrides: p.overrides.clone(),
            })
            .collect()
    }

    fn known_hosts(&self) -> Arc<KnownHosts> {
        Self::fresh(&self.known, KnownHosts::load_if_changed)
    }
}

/// The screen tests all build their screen around `file_store()`, so this is what they get:
/// one in-memory store per test thread. Never the file — a whole-file writer loses another
/// test's save between its own load and save, and libtest runs them in parallel.
/// Leaks one store per thread; only the test binary calls this.
#[cfg(test)]
pub fn file_store() -> &'static dyn SettingsStore {
    thread_local! {
        static STORE: &'static SnapshotStore =
            Box::leak(Box::new(SnapshotStore::new(Settings::default(), Vec::new())));
    }
    STORE.with(|s| *s)
}

/// In-memory snapshot the host pushes and polls. `save` replaces it and bumps
/// `saved_gen`; `set` does not. The Android (JNI) and Apple (C ABI) hosts; tests that
/// must not touch a file.
pub struct SnapshotStore {
    inner: std::sync::Mutex<SnapshotInner>,
}

struct SnapshotInner {
    settings: Settings,
    presets: Vec<PresetEntry>,
    known_hosts: Arc<KnownHosts>,
    /// Bumped on every `save`. The host compares against what it last persisted.
    saved_gen: u64,
}

impl SnapshotStore {
    pub fn new(settings: Settings, presets: Vec<PresetEntry>) -> SnapshotStore {
        SnapshotStore {
            inner: std::sync::Mutex::new(SnapshotInner {
                settings,
                presets,
                known_hosts: Arc::default(),
                saved_gen: 0,
            }),
        }
    }

    /// Replace what the shell will load next. Does not bump `saved_gen`.
    pub fn set(&self, settings: Settings) {
        self.inner.lock().unwrap().settings = settings;
    }

    pub fn set_presets(&self, presets: Vec<PresetEntry>) {
        self.inner.lock().unwrap().presets = presets;
    }

    pub fn set_known_hosts(&self, hosts: KnownHosts) {
        self.inner.lock().unwrap().known_hosts = Arc::new(hosts);
    }

    /// Generation only — cheap enough to compare every frame.
    pub fn saved_gen(&self) -> u64 {
        self.inner.lock().unwrap().saved_gen
    }

    /// Persist when the generation moved since the last look.
    pub fn snapshot(&self) -> (Settings, u64) {
        let g = self.inner.lock().unwrap();
        (g.settings.clone(), g.saved_gen)
    }
}

impl SettingsStore for SnapshotStore {
    fn load(&self) -> Settings {
        self.inner.lock().unwrap().settings.clone()
    }

    fn load_if_changed(&self, seen: &mut Seen) -> Option<Settings> {
        let g = self.inner.lock().unwrap();
        let moved = seen.saved_gen.replace(g.saved_gen) != Some(g.saved_gen);
        moved.then(|| g.settings.clone())
    }

    fn save(&self, settings: &Settings) {
        let mut g = self.inner.lock().unwrap();
        g.settings = settings.clone();
        g.saved_gen += 1;
    }

    fn presets(&self) -> Vec<PresetEntry> {
        self.inner.lock().unwrap().presets.clone()
    }

    fn known_hosts(&self) -> Arc<KnownHosts> {
        self.inner.lock().unwrap().known_hosts.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A host this process saves is in the next read of the file store.
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn the_file_store_reads_this_process_save_at_once() {
        crate::screens::settings::tests::fake_home();
        let store = FileSettingsStore::new();
        let named = |k: &KnownHosts| k.hosts.iter().any(|h| h.name == "store-cache-test");
        assert!(!named(&store.known_hosts()));
        let first = store.known_hosts();
        assert!(
            Arc::ptr_eq(&first, &store.known_hosts()),
            "read again unchanged"
        );
        KnownHosts::update(|k| {
            k.hosts.push(pf_client_core::trust::KnownHost {
                name: "store-cache-test".into(),
                ..Default::default()
            })
        })
        .unwrap();
        assert!(named(&store.known_hosts()));
    }

    #[test]
    fn snapshot_store_round_trips_and_counts_saves() {
        let store = SnapshotStore::new(Settings::default(), vec![PresetEntry::named("p1", "Work")]);
        assert_eq!(store.snapshot().1, 0);
        let mut s = store.load();
        s.ui_palette = "sky".into();
        store.save(&s);
        let (after, generation) = store.snapshot();
        assert_eq!(after.ui_palette, "sky");
        assert_eq!(generation, 1);
        assert_eq!(store.presets(), vec![PresetEntry::named("p1", "Work")]);
        store.set(Settings::default());
        assert_eq!(store.load().ui_palette, Settings::default().ui_palette);
        assert_eq!(store.snapshot().1, 1);
    }
}
