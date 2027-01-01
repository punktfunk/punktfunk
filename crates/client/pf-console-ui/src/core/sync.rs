//! The one place that reads what the service and the host put into the shared slots for the shell.
//!
//! [`Events::sync`] reads each slot once and keeps what is new in a queue; [`Events::next`] hands it
//! out. A slot that holds its value, such as the host list, is an event only when the value is
//! another one. A slot that is taken is an event only when it held something. A call with nothing
//! new makes no event and copies no list.
//!
//! What a slot last held is kept here and nowhere in the shell. Some slots are read only while a
//! screen waits for them ([`Now`]), so an answer stays in its slot until somebody takes it.

use super::hold::TitleStatus;
use super::timers::{Timer, Timers};
use crate::library::{LibraryGame, LibraryPhase, LibraryShared};
use crate::model::{
    AppUpdate, BtAdapter, ConsoleShared, HiddenAnswer, HideAnswer, HostRow, LicenseSection,
    PadSessionStatus, PadTestState, PairStatus, ProfilesAnswer, SeatWake, SpeedStatus, WakeStatus,
};
use crate::screens::home::{HOST_GROUPING_KEY, HOST_SORT_KEY};
use crate::store::{Seen, SettingsStore};
use pf_client_core::library::LocalLaunch;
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
    /// A line for the person. `done` says whether the host took or refused what the line answers,
    /// where it answers something.
    Notice {
        text: String,
        done: Option<bool>,
    },
    DeviceCode(String),
    Update(Box<AppUpdate>),
    /// A screen on top reads controllers raw, or none does any more. `pad` is the one it tests.
    Testing {
        on: bool,
        pad: Option<String>,
    },
    /// Change order's screen came to the top, or left it.
    Ordering(bool),
    /// The board's Add card is to search for controllers from now on, or no longer.
    Scan(bool),
    /// A reading for the screen that tests a controller or records a shortcut.
    PadTest(PadTestState),
    Licenses(Arc<Vec<LicenseSection>>),
    /// What the profile of the hidden shelf on top hides.
    HiddenList(HiddenAnswer),
    Hide(HideAnswer),
    /// How a pairing ended.
    Pair(PairStatus),
    /// The wake under way moved, or there is none any more.
    Wake(Option<WakeStatus>),
    /// So did the speed test.
    Speed(Option<SpeedStatus>),
    /// So did the pad session.
    PadSession(Option<PadSessionStatus>),
    /// The wake of profile `id`'s seat on host `fp` did not start it.
    Woken {
        fp: String,
        id: String,
        answer: SeatWake,
    },
    /// What host `fp` lists of its profiles, for somebody who waits for it.
    Profiles {
        fp: String,
        answer: ProfilesAnswer,
    },
    /// A profile's picture, as the host at `url` encoded it.
    Avatar {
        url: String,
        bytes: Arc<[u8]>,
    },
    /// The hosts, or how far the console stands from its roots, are not what they were; or what shows
    /// is unsettled. It comes after everything else that is new.
    Stage,
    /// The title a connect dials for, now that its shelf lists it.
    TitleListed(Box<LibraryGame>),
    /// The host's own sentence for not starting the title of a stream.
    LaunchRefused(String),
    /// The stream under the console has its first picture.
    FirstPicture,
    /// What this device's host said to a launch on its own screen.
    LocalLaunch(LocalLaunch),
    /// A read of the host's status, as far as it is about the launched title.
    TitleStatus(TitleStatus),
    /// A shelf the host can be asked for came to the top, or left it.
    Shelf,
    /// Some title downloads, queues or installs, or none does any more.
    Downloads(bool),
    /// A deadline has come.
    Due(Timer),
}

/// How far the console stands from its roots: what some steps wait for the person to come back to.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Stage {
    /// Home shows, with no screen over it.
    pub home: bool,
    /// The Games root does.
    pub games: bool,
    /// A connect or a stream is up.
    pub dialing: bool,
    /// Home rests on a host whose games are not there, a root that can take focus has none or the
    /// other way round, or a notice waits with no toast in front. The shell ends each as it hears
    /// of it.
    pub unsettled: bool,
}

/// How often one call says that the stage changed. A change takes one, and a second when the shell
/// answers it with another root. Twice that is room enough; a stage that goes back and forth waits
/// for the next call, so that no call runs for ever.
const STAGES: u8 = 4;

/// The shell as it stands: the slots to read, and which of them a screen on top waits for.
pub(crate) struct Now<'a> {
    pub console: &'a ConsoleShared,
    pub library: &'a LibraryShared,
    pub store: &'a dyn SettingsStore,
    pub settings: &'a Settings,
    /// The raw test runs: for the controller named, else for whichever is pressed.
    pub testing: Option<Option<&'a str>>,
    pub ordering: bool,
    /// A screen takes the test's readings.
    pub readings: bool,
    pub licenses: bool,
    /// A shelf is on top, and no launch asks its host already.
    pub shelf: bool,
    /// The title a connect dials for that its shelf does not list yet.
    pub unlisted: Option<&'a str>,
    /// The launched title the host is asked after, and whether it is on the host's own screen.
    pub title: Option<(&'a str, bool)>,
    /// The hidden shelf on top: its host's fingerprint, and the profile.
    pub hidden: Option<(&'a str, &'a str)>,
}

/// What each slot last held, and the events not handed out yet.
#[derive(Default)]
pub(crate) struct Events {
    queue: VecDeque<Event>,
    timers: Timers,
    settings: Seen,
    /// The palette, whether the system's colours win over it, and which of those they were.
    look: Option<(String, bool, u64)>,
    hosts: HostsSeen,
    wake: Option<WakeStatus>,
    speed: Option<SpeedStatus>,
    pad_session: Option<PadSessionStatus>,
    testing: bool,
    ordering: bool,
    /// As the shell last heard of it, and settled by then. `None` before the first call, and once
    /// the hosts or the roots are other ones.
    stage: Option<Stage>,
    /// How often this call has said so ([`STAGES`]).
    stages: u8,
    scans: bool,
    shelf: bool,
    downloads: bool,
    /// The catalog's count of changes, and the status reads that landed.
    catalog: u64,
    reads: u64,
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

    /// Reads every slot once. `scans` says whether the board's search is worth renewing with the
    /// adapter in that state, and `wanted` whether somebody waits for that host's profiles. The
    /// order is the one the shell acts in: the settings before the hosts they arrange, the hosts
    /// before whatever is about one of them.
    pub(crate) fn sync(
        &mut self,
        now: &Now,
        scans: impl FnOnce(BtAdapter) -> bool,
        wanted: impl Fn(&str) -> bool,
    ) {
        let fresh = now.store.load_if_changed(&mut self.settings);
        let settings = fresh.as_ref().unwrap_or(now.settings);
        let look = self.look_moved(settings);
        let hosts = self.hosts_moved(now.console, settings);
        if hosts.is_some() {
            self.restage();
        }
        self.stages = 0;
        self.queue.extend(fresh.map(Box::new).map(Event::Settings));
        self.queue.extend(look.then_some(Event::Look));
        self.queue.extend(hosts.map(Event::Hosts));
        let said = now.console.take_said();
        let said = said.map(|(text, done)| Event::Notice { text, done });
        self.queue.extend(said);
        let code = now.console.take_device_code().map(Event::DeviceCode);
        self.queue.extend(code);
        let update = now.console.take_update().map(Box::new);
        self.queue.extend(update.map(Event::Update));
        self.read_for_top(now);
        let scans = scans(now.console.bluetooth_adapter());
        if std::mem::replace(&mut self.scans, scans) != scans {
            self.queue.push_back(Event::Scan(scans));
        }
        let hides = now.console.take_hide_answers();
        self.queue.extend(hides.into_iter().map(Event::Hide));
        let paired = now.console.take_pair_answer().map(Event::Pair);
        self.queue.extend(paired);
        if let Some(wake) = now.console.wake_unless(&self.wake) {
            self.wake.clone_from(&wake);
            self.queue.push_back(Event::Wake(wake));
        }
        if let Some(speed) = now.console.speed_unless(&self.speed) {
            self.speed.clone_from(&speed);
            self.queue.push_back(Event::Speed(speed));
        }
        if let Some(pad) = now.console.pad_session_unless(&self.pad_session) {
            self.pad_session.clone_from(&pad);
            self.queue.push_back(Event::PadSession(pad));
        }
        // A wake that did not work ends the wait that a list would go on with.
        let woken = now.console.take_seat_wake();
        self.queue
            .extend(woken.map(|(fp, id, answer)| Event::Woken { fp, id, answer }));
        let listed = now.console.take_wanted_profiles(wanted).into_iter();
        self.queue
            .extend(listed.map(|(fp, answer)| Event::Profiles { fp, answer }));
        // Pictures decoded since the last call are there for whoever draws them next.
        crate::widgets::avatar::adopt_pictures();
        let pictures = now.console.take_avatars().into_iter();
        self.queue
            .extend(pictures.map(|(url, bytes)| Event::Avatar { url, bytes }));
        self.read_launch(now);
        if std::mem::replace(&mut self.shelf, now.shelf) != now.shelf {
            self.queue.push_back(Event::Shelf);
        }
        let live = now.library.any_live_download();
        if std::mem::replace(&mut self.downloads, live) != live {
            self.queue.push_back(Event::Downloads(live));
        }
    }

    /// The next event at the time `t`, or `None` once the shell has acted on all of them. What a
    /// slot held comes before a deadline: an answer that is there beats the wait for it. `stage` is
    /// as the events before this one left it, so what they changed is said in the same call.
    pub(crate) fn next(&mut self, t: f64, stage: Stage) -> Option<Event> {
        let held = self.queue.pop_front();
        let held = held.or_else(|| self.timers.tick(t).map(Event::Due));
        if held.is_some() || self.stage == Some(stage) || self.stages == STAGES {
            return held;
        }
        self.stages += 1;
        self.stage = Some(Stage {
            unsettled: false,
            ..stage
        });
        Some(Event::Stage)
    }

    /// `timer` ends at the time `at`, whenever it was to end before.
    pub(crate) fn arm(&mut self, timer: Timer, at: f64) {
        self.timers.arm(timer, at);
    }

    pub(crate) fn clear(&mut self, timer: Timer) {
        self.timers.clear(timer);
    }

    pub(crate) fn armed(&self, timer: Timer) -> bool {
        self.timers.armed(timer)
    }

    /// The hosts or the console's roots are other ones now, which may look the same from here.
    pub(crate) fn restage(&mut self) {
        self.stage = None;
    }

    /// The host whose titles the shared list holds, or is being sent.
    pub(crate) fn fetched_host(library: &LibraryShared) -> String {
        library.req().host
    }

    /// The host whose titles the shared list lacks until this device pairs with it again.
    pub(crate) fn wants_pairing(library: &LibraryShared) -> Option<String> {
        let shelf = library.snapshot();
        matches!(shelf.phase, LibraryPhase::Error { pair: true, .. }).then_some(shelf.host)
    }

    /// The title `id` as the shelf lists it.
    pub(crate) fn title(library: &LibraryShared, id: &str) -> Option<LibraryGame> {
        let shelf = library.snapshot();
        shelf.games.iter().find(|g| g.id == id).cloned()
    }

    /// The status reads that landed until now are not news to a launch that begins.
    pub(crate) fn reads_from_now(&mut self, library: &LibraryShared) {
        self.reads = library.status_gen();
    }

    /// Drops the answer that an earlier launch on this device left, for one that begins now.
    pub(crate) fn drop_local_launch(&self, console: &ConsoleShared) {
        console.take_local_launch();
    }

    /// Drops the word on a seat that an earlier wake left, for a wait that begins now.
    pub(crate) fn drop_seat_wake(&self, console: &ConsoleShared) {
        console.take_seat_wake();
    }

    /// Drops the list of profiles that an earlier ask of host `fp` left, for one that begins now.
    pub(crate) fn drop_profiles(&self, console: &ConsoleShared, fp: &str) {
        console.take_profiles(fp);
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

    /// The next [`Self::sync`] tells of the host list though it did not move.
    pub(crate) fn read_hosts_again(&mut self) {
        self.hosts.count = None;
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

    /// What a launch waits for. Both answers are taken with no launch waiting too, so that a late
    /// one never lands on the next. A read that landed with this device's answer is from before it.
    fn read_launch(&mut self, now: &Now) {
        if let Some(id) = now.unlisted {
            let count = now.library.generation();
            if std::mem::replace(&mut self.catalog, count) != count {
                let title = Self::title(now.library, id).map(Box::new);
                self.queue.extend(title.map(Event::TitleListed));
            }
        }
        let refused = now.console.take_launch_refused();
        self.queue.extend(refused.map(Event::LaunchRefused));
        let picture = now.console.take_first_picture();
        self.queue.extend(picture.then_some(Event::FirstPicture));
        let answer = now.console.take_local_launch();
        let answered = answer.is_some();
        self.queue.extend(answer.map(Event::LocalLaunch));
        if let Some((id, local)) = now.title {
            let reads = now.library.status_gen();
            if std::mem::replace(&mut self.reads, reads) != reads && !answered {
                self.queue.push_back(Event::TitleStatus(TitleStatus {
                    row: now.library.launch_state(id, local),
                    outcome: now.library.launch_outcome(id),
                    download: now.library.launch_download(id),
                }));
            }
        }
    }

    /// The slots that only a screen on top waits for.
    fn read_for_top(&mut self, now: &Now) {
        let on = now.testing.is_some();
        if on != self.testing {
            self.testing = on;
            let pad = now.testing.flatten().map(str::to_string);
            self.queue.push_back(Event::Testing { on, pad });
        }
        if std::mem::replace(&mut self.ordering, now.ordering) != now.ordering {
            self.queue.push_back(Event::Ordering(now.ordering));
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
    use crate::model::PairPhase;
    use crate::store::SnapshotStore;

    /// A console with nobody drawing it.
    struct Bed {
        console: ConsoleShared,
        library: LibraryShared,
        store: SnapshotStore,
        settings: Settings,
        testing: Option<Option<&'static str>>,
        waits: bool,
        stage: Stage,
        events: Events,
    }

    fn bed() -> Bed {
        let store = SnapshotStore::new(Settings::default(), Vec::new());
        let mut seen = Seen::default();
        let settings = store.load_if_changed(&mut seen).unwrap_or_default();
        Bed {
            console: ConsoleShared::default(),
            library: LibraryShared::default(),
            store,
            settings,
            testing: None,
            waits: false,
            stage: Stage::default(),
            events: Events::new(seen),
        }
    }

    impl Bed {
        /// The events of one call, by name.
        fn sync(&mut self) -> Vec<&'static str> {
            let now = Now {
                console: &self.console,
                library: &self.library,
                store: &self.store,
                settings: &self.settings,
                testing: self.testing,
                readings: self.testing.is_some(),
                licenses: self.waits,
                shelf: self.waits,
                unlisted: self.waits.then_some("steam:570"),
                title: self.waits.then_some(("steam:570", false)),
                hidden: self.waits.then_some(("aa11", "kid")),
                ordering: self.waits,
            };
            let scans = |adapter| self.waits && adapter == BtAdapter::On;
            self.events.sync(&now, scans, |fp| fp == "aa11");
            std::iter::from_fn(|| self.events.next(0.0, self.stage))
                .map(name)
                .collect()
        }
    }

    fn name(event: Event) -> &'static str {
        match event {
            Event::Settings(_) => "Settings",
            Event::Look => "Look",
            Event::Hosts(_) => "Hosts",
            Event::Notice { .. } => "Notice",
            Event::DeviceCode(_) => "DeviceCode",
            Event::Update(_) => "Update",
            Event::Testing { .. } => "Testing",
            Event::Ordering(_) => "Ordering",
            Event::Scan(_) => "Scan",
            Event::PadTest(_) => "PadTest",
            Event::Licenses(_) => "Licenses",
            Event::HiddenList(_) => "HiddenList",
            Event::Hide(_) => "Hide",
            Event::Pair(_) => "Pair",
            Event::Wake(_) => "Wake",
            Event::Speed(_) => "Speed",
            Event::PadSession(_) => "PadSession",
            Event::Woken { .. } => "Woken",
            Event::Profiles { .. } => "Profiles",
            Event::Avatar { .. } => "Avatar",
            Event::Stage => "Stage",
            Event::TitleListed(_) => "TitleListed",
            Event::LaunchRefused(_) => "LaunchRefused",
            Event::FirstPicture => "FirstPicture",
            Event::LocalLaunch(_) => "LocalLaunch",
            Event::TitleStatus(_) => "TitleStatus",
            Event::Shelf => "Shelf",
            Event::Downloads(_) => "Downloads",
            Event::Due(_) => "Due",
        }
    }

    /// Each slot is one event once, and none on the call after: what it held is not said again.
    #[test]
    fn a_slot_is_an_event_only_when_it_holds_something_new() {
        type Write = fn(&mut Bed);
        let rows: [(&str, Write, &[&str]); 24] = [
            ("nothing new", |_| {}, &[]),
            (
                "another host list",
                |b| b.console.set_hosts(vec![HostRow::fixture("a", "Desk")]),
                &["Hosts", "Stage"],
            ),
            (
                "the same host list again",
                |b| b.console.set_hosts(Vec::new()),
                &[],
            ),
            (
                "another order of the hosts",
                |b| drop(b.settings.extra.insert(HOST_SORT_KEY.into(), "name".into())),
                &["Hosts", "Stage"],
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
                "a pairing under way",
                |b| {
                    b.console.set_pair(PairStatus {
                        phase: PairPhase::Busy,
                        ..PairStatus::default()
                    })
                },
                &[],
            ),
            (
                "a pairing that failed",
                |b| {
                    b.console.set_pair(PairStatus {
                        phase: PairPhase::Failed("Wrong PIN".into()),
                        ..PairStatus::default()
                    })
                },
                &["Pair"],
            ),
            (
                "a wake of the service's own",
                |b| {
                    b.console.set_wake(Some(WakeStatus {
                        req: Default::default(),
                        key: "a".into(),
                        name: "Desk".into(),
                        seconds: 1,
                        timed_out: false,
                        online: false,
                        then_connect: false,
                    }))
                },
                &["Wake"],
            ),
            (
                "a speed test",
                |b| {
                    let test = SpeedStatus::new("a".into(), "Desk".into());
                    b.console.set_speed(Some(test));
                },
                &["Speed"],
            ),
            (
                "a pad session",
                |b| {
                    b.console.put_pad_session(Some(PadSessionStatus {
                        req: Default::default(),
                        name: "Desk".into(),
                        phase: crate::model::PadSessionPhase::Connecting,
                        sound: None,
                    }));
                },
                &["PadSession"],
            ),
            (
                "a seat that was not woken",
                |b| b.console.set_seat_wake("aa11", "kid", SeatWake::Refused),
                &["Woken"],
            ),
            (
                "the profiles of the one host somebody asked",
                |b| {
                    b.console.set_profiles("aa11", ProfilesAnswer::NoProfiles);
                    b.console.set_profiles("bb22", ProfilesAnswer::NoProfiles);
                },
                &["Profiles"],
            ),
            (
                "the host's word for not starting a title",
                |b| b.console.set_launch_refused("Nope".into()),
                &["LaunchRefused"],
            ),
            (
                "the first picture of the stream under the console",
                |b| b.console.set_first_picture(),
                &["FirstPicture"],
            ),
            (
                "this device's answer to a launch",
                |b| b.console.set_local_launch(LocalLaunch::Started),
                &["LocalLaunch"],
            ),
            (
                "a status read nobody waits for",
                |b| b.library.set_running(&[]),
                &[],
            ),
            (
                "a download",
                |b| {
                    let d = pf_client_core::library::DownloadProgress {
                        app_id: "steam:570".into(),
                        state: "queued".into(),
                        ..Default::default()
                    };
                    b.library.set_downloads(&[d], None);
                },
                &["Downloads"],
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
            assert_eq!(
                b.sync(),
                ["Look", "Hosts", "Stage"],
                "{name}: the first call"
            );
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
        assert_eq!(b.sync(), ["Look", "Hosts", "Stage"]);
        b.console.set_pad_test(PadTestState::default());
        b.console.set_licenses(Vec::new());
        let hidden = || HiddenAnswer::Failed("busy".into());
        b.console.set_hidden_list("aa11", "kid", hidden());
        b.console.set_hidden_list("aa11", "own", hidden());
        assert!(b.sync().is_empty());
        (b.testing, b.waits) = (Some(Some("7")), true);
        let slots = ["PadTest", "Licenses", "HiddenList"];
        let all = ["Testing", "Ordering"].into_iter().chain(slots);
        assert_eq!(b.sync(), all.chain(["Scan", "Shelf"]).collect::<Vec<_>>());
        (b.testing, b.waits) = (None, false);
        let ends = ["Testing", "Ordering", "Scan", "Shelf"];
        assert_eq!(b.sync(), ends, "each ends with its screen");
        assert!(b.sync().is_empty());
    }

    /// A launch hears of the reads that land after it began, one by one.
    #[test]
    fn a_launch_hears_only_of_the_reads_after_it() {
        let mut b = bed();
        b.library.set_running(&[]);
        b.waits = true;
        b.events.reads_from_now(&b.library);
        assert!(!b.sync().contains(&"TitleStatus"));
        b.library.set_running(&[]);
        assert_eq!(b.sync(), ["TitleStatus"]);
        b.library.set_running(&[]);
        b.console.set_local_launch(LocalLaunch::Started);
        assert_eq!(b.sync(), ["LocalLaunch"], "a read from before the answer");
        assert!(b.sync().is_empty());
    }

    /// While the hosts are passed over, a list published meanwhile is still new afterwards.
    #[test]
    fn hosts_passed_over_are_new_again_afterwards() {
        let mut b = bed();
        b.console.set_hosts(vec![HostRow::fixture("a", "Desk")]);
        let seen = b.events.skip_hosts(&b.console);
        assert_eq!(b.sync(), ["Look", "Stage"]);
        b.events.resume_hosts(seen);
        assert_eq!(b.sync(), ["Hosts", "Stage"]);
        b.events.restage();
        assert_eq!(b.sync(), ["Stage"], "other roots");
    }

    /// A stage is said once, after all else. One that no event settles ends the call all the same.
    #[test]
    fn a_stage_is_said_last_and_never_for_ever() {
        let mut b = bed();
        b.sync();
        b.stage.home = true;
        b.console.set_notice("Saved".into());
        b.events.arm(Timer::OkHold, 0.0);
        assert_eq!(b.sync(), ["Notice", "Due", "Stage"]);
        assert!(b.sync().is_empty());
        b.stage.unsettled = true;
        for _ in 0..2 {
            assert_eq!(b.sync(), ["Stage"; STAGES as usize]);
        }
        b.stage.unsettled = false;
        assert!(b.sync().is_empty(), "settled");
    }

    /// A deadline waits for what the slots held to be acted on.
    #[test]
    fn a_deadline_comes_after_what_the_slots_held() {
        let mut b = bed();
        b.sync();
        b.events.arm(Timer::OkHold, 0.0);
        b.console.set_notice("Saved".into());
        assert_eq!(b.sync(), ["Notice", "Due"]);
    }
}
