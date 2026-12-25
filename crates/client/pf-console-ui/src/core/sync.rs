//! The one place that reads what the service and the host put into the shared slots for the shell.
//!
//! [`Events::sync`] reads each slot once and keeps what is new in a queue; [`Events::next`] hands it
//! out. A slot that holds its value, such as the host list, is an event only when the value is
//! another one. A slot that is taken is an event only when it held something. A call with nothing
//! new makes no event and copies no list.
//!
//! What a slot last held is kept here and nowhere in the shell. Some slots are read only while a
//! screen waits for them ([`Now`]), so an answer stays in its slot until somebody takes it.

use crate::model::{
    AppUpdate, ConsoleShared, HiddenAnswer, HideAnswer, HostRow, LicenseSection, PadTestState,
};
use crate::screens::home::{HOST_GROUPING_KEY, HOST_SORT_KEY};
use crate::store::{Seen, SettingsStore};
use pf_client_core::trust::Settings;
use std::collections::VecDeque;
use std::sync::Arc;

/// Something new for the shell to act on.
pub(crate) enum Event {
    /// The store holds other settings than the shell.
    Settings(Box<Settings>),
    /// The palette or the system's own colours are other ones.
    Look,
    /// The host list, or the order the settings put it in, is another one.
    Hosts(Vec<HostRow>),
    Notice(String),
    DeviceCode(String),
    Update(Box<AppUpdate>),
    /// A screen on top reads controllers raw, or none does any more. `pad` is the one it tests.
    Testing {
        on: bool,
        pad: Option<String>,
    },
    /// A reading for the screen that tests a controller or records a shortcut.
    PadTest(PadTestState),
    Licenses(Arc<Vec<LicenseSection>>),
    /// What the profile of the hidden shelf on top hides.
    HiddenList(HiddenAnswer),
    Hide(HideAnswer),
    /// A profile's picture, as the host at `url` encoded it.
    Avatar {
        url: String,
        bytes: Arc<[u8]>,
    },
}

/// The shell as it stands: the slots to read, and which of them a screen on top waits for.
pub(crate) struct Now<'a> {
    pub console: &'a ConsoleShared,
    pub store: &'a dyn SettingsStore,
    pub settings: &'a Settings,
    /// The raw test runs: for the controller named, else for whichever is pressed.
    pub testing: Option<Option<&'a str>>,
    /// A screen takes the test's readings.
    pub readings: bool,
    pub licenses: bool,
    /// The hidden shelf on top: its host's fingerprint, and the profile.
    pub hidden: Option<(&'a str, &'a str)>,
}

/// What each slot last held, and the events not handed out yet.
#[derive(Default)]
pub(crate) struct Events {
    queue: VecDeque<Event>,
    settings: Seen,
    /// The palette, whether the system's colours win over it, and which of those they were.
    look: Option<(String, bool, u64)>,
    hosts: HostsSeen,
    testing: bool,
}

/// The host list as last read: its count of changes, and the two settings that order it.
#[derive(Default)]
pub(crate) struct HostsSeen {
    count: Option<u64>,
    order: [Option<serde_json::Value>; 2],
}

impl Events {
    /// `settings` is what the store last said of itself: its next word is the first event.
    pub(crate) fn new(settings: Seen) -> Events {
        Events {
            settings,
            ..Events::default()
        }
    }

    /// Reads every slot once. The order is the one the shell acts in: the settings before the hosts
    /// they arrange, the hosts before whatever is about one of them.
    pub(crate) fn sync(&mut self, now: &Now) {
        let fresh = now.store.load_if_changed(&mut self.settings);
        let settings = fresh.as_ref().unwrap_or(now.settings);
        let look = self.look_moved(settings);
        let hosts = self.hosts_moved(now.console, settings);
        self.queue.extend(fresh.map(Box::new).map(Event::Settings));
        self.queue.extend(look.then_some(Event::Look));
        self.queue.extend(hosts.map(Event::Hosts));
        let said = now.console.take_notice().map(Event::Notice);
        self.queue.extend(said);
        let code = now.console.take_device_code().map(Event::DeviceCode);
        self.queue.extend(code);
        let update = now.console.take_update().map(Box::new);
        self.queue.extend(update.map(Event::Update));
        self.read_for_top(now);
        let hides = now.console.take_hide_answers();
        self.queue.extend(hides.into_iter().map(Event::Hide));
        let pictures = now.console.take_avatars().into_iter();
        self.queue
            .extend(pictures.map(|(url, bytes)| Event::Avatar { url, bytes }));
    }

    /// The next event, or `None` once the shell has acted on all of them.
    pub(crate) fn next(&mut self) -> Option<Event> {
        self.queue.pop_front()
    }

    /// Has the next [`Self::sync`] take the host list for read as it stands, and says what was read
    /// before: [`Self::resume_hosts`] puts that back.
    pub(crate) fn skip_hosts(&mut self, console: &ConsoleShared) -> HostsSeen {
        let order = self.hosts.order.clone();
        let count = Some(console.hosts_gen());
        std::mem::replace(&mut self.hosts, HostsSeen { count, order })
    }

    pub(crate) fn resume_hosts(&mut self, seen: HostsSeen) {
        self.hosts = seen;
    }

    fn look_moved(&mut self, settings: &Settings) -> bool {
        let system = crate::os_theme::os_theme().0;
        let follows = settings.follow_os_theme;
        let same = (self.look.as_ref())
            .is_some_and(|(p, f, s)| *p == settings.ui_palette && (*f, *s) == (follows, system));
        if !same {
            self.look = Some((settings.ui_palette.clone(), follows, system));
        }
        !same
    }

    /// The stored order is copied only when it moved.
    fn hosts_moved(
        &mut self,
        console: &ConsoleShared,
        settings: &Settings,
    ) -> Option<Vec<HostRow>> {
        let order = [HOST_SORT_KEY, HOST_GROUPING_KEY].map(|key| settings.extra.get(key));
        let moved = order != self.hosts.order.each_ref().map(Option::as_ref);
        if !moved && self.hosts.count == Some(console.hosts_gen()) {
            return None;
        }
        let (hosts, count) = console.hosts_snapshot();
        self.hosts = HostsSeen {
            count: Some(count),
            order: order.map(|value| value.cloned()),
        };
        Some(hosts)
    }

    /// The slots that only a screen on top waits for.
    fn read_for_top(&mut self, now: &Now) {
        let on = now.testing.is_some();
        if on != self.testing {
            self.testing = on;
            let pad = now.testing.flatten().map(str::to_string);
            self.queue.push_back(Event::Testing { on, pad });
        }
        let read = now.readings.then(|| now.console.take_pad_test()).flatten();
        self.queue.extend(read.map(Event::PadTest));
        let notices = now.licenses.then(|| now.console.licenses()).flatten();
        self.queue.extend(notices.map(Event::Licenses));
        let hidden = (now.hidden).and_then(|(fp, p)| now.console.take_hidden_list(fp, p));
        self.queue.extend(hidden.map(Event::HiddenList));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::SnapshotStore;

    /// A console with nobody drawing it.
    struct Bed {
        console: ConsoleShared,
        store: SnapshotStore,
        settings: Settings,
        testing: Option<Option<&'static str>>,
        waits: bool,
        events: Events,
    }

    fn bed() -> Bed {
        let store = SnapshotStore::new(Settings::default(), Vec::new());
        let mut seen = Seen::default();
        let settings = store.load_if_changed(&mut seen).unwrap_or_default();
        Bed {
            console: ConsoleShared::default(),
            store,
            settings,
            testing: None,
            waits: false,
            events: Events::new(seen),
        }
    }

    impl Bed {
        /// The events of one call, by name.
        fn sync(&mut self) -> Vec<&'static str> {
            self.events.sync(&Now {
                console: &self.console,
                store: &self.store,
                settings: &self.settings,
                testing: self.testing,
                readings: self.testing.is_some(),
                licenses: self.waits,
                hidden: self.waits.then_some(("aa11", "kid")),
            });
            std::iter::from_fn(|| self.events.next())
                .map(name)
                .collect()
        }
    }

    fn name(event: Event) -> &'static str {
        match event {
            Event::Settings(_) => "Settings",
            Event::Look => "Look",
            Event::Hosts(_) => "Hosts",
            Event::Notice(_) => "Notice",
            Event::DeviceCode(_) => "DeviceCode",
            Event::Update(_) => "Update",
            Event::Testing { .. } => "Testing",
            Event::PadTest(_) => "PadTest",
            Event::Licenses(_) => "Licenses",
            Event::HiddenList(_) => "HiddenList",
            Event::Hide(_) => "Hide",
            Event::Avatar { .. } => "Avatar",
        }
    }

    /// Each slot is one event once, and none on the call after: what it held is not said again.
    #[test]
    fn a_slot_is_an_event_only_when_it_holds_something_new() {
        type Write = fn(&mut Bed);
        let rows: [(&str, Write, &[&str]); 12] = [
            ("nothing new", |_| {}, &[]),
            (
                "another host list",
                |b| b.console.set_hosts(vec![HostRow::fixture("a", "Desk")]),
                &["Hosts"],
            ),
            (
                "the same host list again",
                |b| b.console.set_hosts(Vec::new()),
                &[],
            ),
            (
                "another order of the hosts",
                |b| drop(b.settings.extra.insert(HOST_SORT_KEY.into(), "name".into())),
                &["Hosts"],
            ),
            (
                "another palette",
                |b| b.settings.ui_palette = "sky".into(),
                &["Look"],
            ),
            (
                "a save by another console",
                |b| {
                    b.store.save(&Settings {
                        ui_palette: "sky".into(),
                        ..Settings::default()
                    })
                },
                &["Settings", "Look"],
            ),
            (
                "a notice",
                |b| b.console.set_notice("Saved".into()),
                &["Notice"],
            ),
            (
                "the device's code",
                |b| b.console.set_device_code("1234".into()),
                &["DeviceCode"],
            ),
            (
                "the updater",
                |b| b.console.set_update(AppUpdate::default()),
                &["Update"],
            ),
            (
                "two pictures",
                |b| {
                    b.console.set_avatar("/a", vec![1]);
                    b.console.set_avatar("/b", vec![2]);
                },
                &["Avatar", "Avatar"],
            ),
            (
                "a reading no screen waits for stays in its slot",
                |b| b.console.set_pad_test(PadTestState::default()),
                &[],
            ),
            (
                "licences no screen waits for stay in their slot",
                |b| b.console.set_licenses(Vec::new()),
                &[],
            ),
        ];
        for (name, write, want) in rows {
            let mut b = bed();
            assert_eq!(b.sync(), ["Look", "Hosts"], "{name}: the first call");
            write(&mut b);
            assert_eq!(b.sync(), want, "{name}");
            if want.first() == Some(&"Settings") {
                b.settings = b.store.load();
            }
            assert!(b.sync().is_empty(), "{name}: once");
        }
    }

    /// What a screen on top waits for stays in its slot until that screen is there.
    #[test]
    fn an_answer_waits_in_its_slot_for_the_screen_that_takes_it() {
        let mut b = bed();
        assert_eq!(b.sync(), ["Look", "Hosts"]);
        b.console.set_pad_test(PadTestState::default());
        b.console.set_licenses(Vec::new());
        let hidden = || HiddenAnswer::Failed("busy".into());
        b.console.set_hidden_list("aa11", "kid", hidden());
        b.console.set_hidden_list("aa11", "own", hidden());
        assert!(b.sync().is_empty());
        (b.testing, b.waits) = (Some(Some("7")), true);
        let all = ["Testing", "PadTest", "Licenses", "HiddenList"];
        assert_eq!(b.sync(), all);
        (b.testing, b.waits) = (None, false);
        assert_eq!(b.sync(), ["Testing"], "the test ends with its screen");
        assert!(b.sync().is_empty());
    }

    /// While the hosts are passed over, a list published meanwhile is still new afterwards.
    #[test]
    fn hosts_passed_over_are_new_again_afterwards() {
        let mut b = bed();
        b.console.set_hosts(vec![HostRow::fixture("a", "Desk")]);
        let seen = b.events.skip_hosts(&b.console);
        assert_eq!(b.sync(), ["Look"]);
        b.events.resume_hosts(seen);
        assert_eq!(b.sync(), ["Hosts"]);
    }
}
