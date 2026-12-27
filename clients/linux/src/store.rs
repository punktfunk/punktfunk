//! The shell's copy of the three files it shares with the session, the console and the CLI:
//! known hosts, settings and presets. Pages render from here and never read the disk while
//! drawing. A change goes through `update_*`, which re-reads the file, applies the edit and
//! saves, so another process's write in between survives. A monitor on the config dir
//! reloads what anyone else writes; each real change reaches the listeners once.

use crate::trust::{self, KnownHosts, Settings};
use gtk::gio;
use gtk::prelude::*;
use pf_client_core::connect::{CardKey, HostTarget};
use pf_client_core::presets::PresetsFile;
use std::cell::{Ref, RefCell};
use std::rc::Rc;

/// Which file moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Changed {
    Hosts,
    Settings,
    Presets,
}

impl Changed {
    /// The file a monitor event names, if it is one of ours. `client-profiles.json` is the
    /// presets' legacy mirror, written just before the real file, so it is not a change.
    fn of_file(name: &str) -> Option<Changed> {
        match name {
            "client-known-hosts.json" => Some(Changed::Hosts),
            "client-gtk-settings.json" => Some(Changed::Settings),
            "client-presets.json" => Some(Changed::Presets),
            _ => None,
        }
    }
}

type Listener = Rc<dyn Fn(Changed)>;

pub struct Store {
    hosts: RefCell<KnownHosts>,
    settings: RefCell<Settings>,
    presets: RefCell<PresetsFile>,
    /// The running streams: each one's card, and the profile it plays as. Not on disk.
    streams: RefCell<Vec<(CardKey, Option<String>)>>,
    listeners: RefCell<Vec<Listener>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
}

impl Store {
    /// Load all three and start watching the config dir. `KnownHosts::load` may write once,
    /// to mint record ids; every later read is a plain read.
    pub fn open() -> Rc<Store> {
        let store = Rc::new(Store {
            hosts: RefCell::new(KnownHosts::load()),
            settings: RefCell::new(Settings::load()),
            presets: RefCell::new(PresetsFile::load()),
            streams: RefCell::default(),
            listeners: RefCell::default(),
            monitor: RefCell::default(),
        });
        store.watch();
        store
    }

    pub fn hosts(&self) -> Ref<'_, KnownHosts> {
        self.hosts.borrow()
    }

    pub fn settings(&self) -> Ref<'_, Settings> {
        self.settings.borrow()
    }

    pub fn presets(&self) -> Ref<'_, PresetsFile> {
        self.presets.borrow()
    }

    /// Replaces the running streams, which [`Store::seat_profile`] reads.
    pub fn set_streams(&self, streams: Vec<(CardKey, Option<String>)>) {
        *self.streams.borrow_mut() = streams;
    }

    /// The profile a call about this device's own seat on `host` names (`as`): the one stream's
    /// there, or of several the saved pick's. `None` leaves it to the host, which then takes
    /// the seat this device was sent to last.
    pub fn seat_profile(&self, host: &HostTarget) -> Option<String> {
        let (key, known) = (CardKey::of_target(host), self.hosts());
        let saved = known.resolve(host.asked(), &host.addr, host.port);
        let saved = saved.and_then(|h| h.profile.as_ref()).map(|p| &*p.id);
        let streams = self.streams.borrow();
        let here = streams.iter().filter(|(card, _)| *card == key);
        let here: Vec<_> = here.map(|(_, profile)| profile.as_deref()).collect();
        seat_named(saved, &here).map(str::to_string)
    }

    /// [`KnownHosts::update`], then tell the listeners.
    pub fn update_hosts<R>(&self, f: impl FnOnce(&mut KnownHosts) -> R) -> anyhow::Result<R> {
        let r = KnownHosts::update(f)?;
        self.reload(Changed::Hosts);
        Ok(r)
    }

    /// [`Settings::update`], then tell the listeners. A failed write returns no error, like
    /// every settings save: it must never take a stream down. `write_atomic` logs it.
    pub fn update_settings<R>(&self, f: impl FnOnce(&mut Settings) -> R) -> R {
        let mut r = None;
        let s = Settings::update(|s| {
            r = Some(f(s));
            true
        });
        self.set(Changed::Settings, s, &self.settings);
        r.expect("Settings::update runs its edit")
    }

    /// [`PresetsFile::update`], then tell the listeners.
    pub fn update_presets<R>(&self, f: impl FnOnce(&mut PresetsFile) -> R) -> anyhow::Result<R> {
        let r = PresetsFile::update(f)?;
        self.reload(Changed::Presets);
        Ok(r)
    }

    /// Re-read one file after a write that went around the store (a core helper that saves
    /// itself, another process). Silent when nothing changed.
    pub fn reload(&self, what: Changed) {
        match what {
            Changed::Hosts => self.set(what, KnownHosts::read(), &self.hosts),
            Changed::Settings => self.set(what, Settings::load(), &self.settings),
            Changed::Presets => self.set(what, PresetsFile::load(), &self.presets),
        }
    }

    /// Called on every real change, after the store holds it.
    pub fn subscribe(&self, f: impl Fn(Changed) + 'static) {
        self.listeners.borrow_mut().push(Rc::new(f));
    }

    fn set<T: serde::Serialize>(&self, what: Changed, value: T, cell: &RefCell<T>) {
        if same(&*cell.borrow(), &value) {
            return;
        }
        *cell.borrow_mut() = value;
        // Cloned out first, so a listener may subscribe or read while the loop runs.
        let listeners: Vec<Listener> = self.listeners.borrow().clone();
        for f in &listeners {
            f(what);
        }
    }

    /// `write_atomic` lands a file by renaming a temp file over it, which a directory monitor
    /// reports as a move into the dir or a rename, not as a change.
    fn watch(self: &Rc<Self>) {
        let Ok(dir) = trust::config_dir() else {
            return;
        };
        let monitor = match gio::File::for_path(&dir)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(error = %e, "config dir monitor did not start");
                return;
            }
        };
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, file, other, event| {
            use gio::FileMonitorEvent as E;
            let target = match event {
                E::Renamed => other,
                E::MovedIn | E::ChangesDoneHint | E::Created | E::Deleted => Some(file),
                _ => None,
            };
            let what = target
                .and_then(|f| f.basename())
                .and_then(|n| n.to_str().and_then(Changed::of_file));
            if let (Some(what), Some(store)) = (what, weak.upgrade()) {
                store.reload(what);
            }
        });
        *self.monitor.borrow_mut() = Some(monitor);
    }
}

/// The profile a seat call names while this device streams from the host as `here`, one entry
/// per stream (`None`: it named none).
fn seat_named<'a>(saved: Option<&'a str>, here: &[Option<&'a str>]) -> Option<&'a str> {
    match here {
        [one] => *one,
        several => saved.filter(|s| several.contains(&Some(s))),
    }
}

/// Equal as stored: none of the three types compares directly, and the file is what counts.
fn same<T: serde::Serialize>(a: &T, b: &T) -> bool {
    matches!(
        (serde_json::to_value(a), serde_json::to_value(b)),
        (Ok(a), Ok(b)) if a == b
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_three_files_are_changes() {
        assert_eq!(
            Changed::of_file("client-known-hosts.json"),
            Some(Changed::Hosts)
        );
        assert_eq!(
            Changed::of_file("client-gtk-settings.json"),
            Some(Changed::Settings)
        );
        assert_eq!(
            Changed::of_file("client-presets.json"),
            Some(Changed::Presets)
        );
        assert_eq!(Changed::of_file("client-profiles.json"), None);
        assert_eq!(Changed::of_file(".client-known-hosts.json.tmp"), None);
    }

    /// A seat call names a profile this device streams as, never one it doesn't.
    #[test]
    fn a_seat_call_names_a_running_streams_profile() {
        type Row<'a> = (Option<&'a str>, &'a [Option<&'a str>], Option<&'a str>);
        let rows: &[Row] = &[
            (Some("anna"), &[], None),
            (Some("anna"), &[Some("anna")], Some("anna")),
            (Some("anna"), &[Some("ben")], Some("ben")),
            (Some("anna"), &[None], None),
            (Some("anna"), &[Some("anna"), Some("ben")], Some("anna")),
            (Some("anna"), &[Some("ben"), Some("kid")], None),
            (None, &[Some("ben"), Some("kid")], None),
        ];
        for &(saved, here, want) in rows {
            assert_eq!(seat_named(saved, here), want, "{saved:?} over {here:?}");
        }
    }

    #[test]
    fn an_equal_value_is_no_change() {
        let a = Settings::default();
        let mut b = Settings::default();
        assert!(same(&a, &b));
        b.bitrate_kbps = 1;
        assert!(!same(&a, &b));
    }
}
