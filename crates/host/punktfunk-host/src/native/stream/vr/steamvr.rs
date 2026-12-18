//! SteamVR on the host's account, as a VR session needs it: whether it is installed, whether
//! the Punktfunk driver is registered with it, whether Steam and SteamVR run, starting SteamVR
//! through Steam, and signalling its processes.

use anyhow::Result;
use std::path::{Path, PathBuf};

/// SteamVR's Steam app id.
const APP_ID: u32 = 250_820;

/// The `name` in the Punktfunk driver's `driver.vrdrivermanifest`.
const DRIVER_NAME: &str = "punktfunk";

/// The process names SteamVR runs under, as `/proc/<pid>/comm` holds them: cut to 15 bytes.
const PROGRAMS: &[&str] = &[
    "vrserver",
    "vrcompositor",
    "vrcompositor-la",
    "vrmonitor",
    "vrmonitor.sh",
    "vrdashboard",
    "vrwebhelper",
    "vrstartup",
    "vrstartup.sh",
    "vrprismhost",
    "vrurlhandler",
];

/// Where OpenVR keeps the paths file under a home: the native Steam's, then the Flatpak's.
const VRPATHS: [&str; 2] = [
    ".config/openvr/openvrpaths.vrpath",
    ".var/app/com.valvesoftware.Steam/.config/openvr/openvrpaths.vrpath",
];

/// The Flatpak Steam's own home, under the account's.
const FLATPAK_HOME: &str = ".var/app/com.valvesoftware.Steam";

/// What a VR session asks of SteamVR. A test puts a fake in its place.
pub(crate) trait Steamvr: Send + Sync {
    fn installed(&self) -> bool;
    fn driver_registered(&self) -> bool;
    fn steam_running(&self) -> bool;
    /// This account's SteamVR processes, each pinned to its start time.
    fn processes(&self) -> Vec<ProcRef>;
    /// This account's reapers of SteamVR's app: Steam's process above the app's tree, which
    /// lives while any process of the app does.
    fn reapers(&self) -> Vec<ProcRef>;
    /// Now, on the process-start clock ([`crate::procscan::launch_stamp`]).
    fn stamp(&self) -> Option<f64>;
    /// This account's SteamVR processes and reapers that started from `stamp` to `within` after
    /// it.
    fn launched_within(&self, stamp: f64, within: std::time::Duration) -> Vec<ProcRef>;
    /// This account's SteamVR processes descended from those of `procs` that still run, through
    /// any process between.
    fn descendants(&self, procs: &[ProcRef]) -> Vec<ProcRef>;
    /// The process `pid` names now, pinned.
    fn resolve(&self, pid: u32) -> Option<ProcRef>;
    /// Those of `procs` that still run.
    fn alive(&self, procs: &[ProcRef]) -> Vec<ProcRef>;
    /// Ask Steam to start SteamVR, in `compositor`'s session.
    fn launch(&self, compositor: Option<crate::vdisplay::Compositor>) -> Result<()>;
    /// `SIGTERM` to those of `procs` that still run, or `SIGKILL` with `kill`.
    fn signal(&self, procs: &[ProcRef], kill: bool);
}

pub(crate) use crate::procscan::ProcRef;

/// SteamVR as this account's home and `/proc` show it.
pub(crate) struct Real {
    home: PathBuf,
}

impl Real {
    #[cfg_attr(test, allow(dead_code))]
    pub(crate) fn new() -> Option<Real> {
        Some(Real {
            home: std::env::var_os("HOME")?.into(),
        })
    }

    /// Every `openvrpaths.vrpath` this home holds ([`VRPATHS`]).
    fn vrpaths(&self) -> Vec<serde_json::Value> {
        VRPATHS
            .iter()
            .filter_map(|path| std::fs::read_to_string(self.home.join(path)).ok())
            .filter_map(|text| serde_json::from_str(&text).ok())
            .collect()
    }

    /// The Steam libraries this home's Steam installs list, each install's own root among them.
    fn libraries(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for root in pf_seats::linux::STEAM_ROOTS {
            let root = self.home.join(root);
            if let Ok(vdf) = std::fs::read_to_string(root.join("steamapps/libraryfolders.vdf")) {
                out.extend(
                    pf_seats::steam::library_paths(&vdf)
                        .into_iter()
                        .map(PathBuf::from),
                );
            }
            out.push(root);
        }
        out
    }

    /// This account's processes named one of `names` whose command line names SteamVR.
    fn scan(&self, names: &[&str]) -> Vec<ProcRef> {
        use std::os::unix::fs::MetadataExt;
        let uid = rustix::process::getuid().as_raw();
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        dir.flatten()
            .filter_map(|e| Some((e.file_name().to_str()?.parse::<u32>().ok()?, e.path())))
            .filter(|(_, path)| std::fs::metadata(path).is_ok_and(|m| m.uid() == uid))
            .filter(|(_, path)| {
                let comm = std::fs::read_to_string(path.join("comm")).unwrap_or_default();
                let cmdline = std::fs::read(path.join("cmdline")).unwrap_or_default();
                names.contains(&comm.trim_end()) && cmdline.windows(7).any(|w| w == b"SteamVR")
            })
            .filter_map(|(pid, _)| crate::procscan::resolve(pid))
            .collect()
    }
}

/// The strings `key` lists in an `openvrpaths.vrpath`.
fn listed<'a>(vrpaths: &'a serde_json::Value, key: &str) -> impl Iterator<Item = &'a str> {
    vrpaths[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
}

/// Whether `dir` holds a SteamVR install's server.
fn holds_steamvr(dir: &Path) -> bool {
    dir.join("bin/linux64/vrserver").is_file()
}

impl Steamvr for Real {
    fn installed(&self) -> bool {
        let runtime = self
            .vrpaths()
            .iter()
            .any(|v| listed(v, "runtime").any(|dir| holds_steamvr(Path::new(dir))));
        runtime
            || self.libraries().iter().any(|lib| {
                lib.join(format!("steamapps/appmanifest_{APP_ID}.acf"))
                    .is_file()
                    && holds_steamvr(&lib.join("steamapps/common/SteamVR"))
            })
    }

    fn driver_registered(&self) -> bool {
        self.vrpaths().iter().any(|vrpaths| {
            listed(vrpaths, "external_drivers").any(|dir| {
                let manifest =
                    std::fs::read_to_string(Path::new(dir).join("driver.vrdrivermanifest"));
                manifest
                    .ok()
                    .and_then(|m| serde_json::from_str::<serde_json::Value>(&m).ok())
                    .is_some_and(|m| m["name"] == DRIVER_NAME)
            })
        })
    }

    fn steam_running(&self) -> bool {
        // The Flatpak's Steam keeps its pid file under the app's own home.
        crate::vdisplay::home_steam_running(&self.home)
            || crate::vdisplay::home_steam_running(&self.home.join(FLATPAK_HOME))
    }

    fn processes(&self) -> Vec<ProcRef> {
        self.scan(PROGRAMS)
    }

    fn reapers(&self) -> Vec<ProcRef> {
        let scanner = crate::procscan::Scanner::system();
        let app = crate::library::DetectSpec {
            steam_appid: Some(APP_ID),
            ..Default::default()
        };
        let reaper = |p: &ProcRef| scanner.name_of(*p) == "reaper";
        scanner
            .find(&app, None)
            .into_iter()
            .filter(reaper)
            .collect()
    }

    fn stamp(&self) -> Option<f64> {
        crate::procscan::launch_stamp()
    }

    fn launched_within(&self, stamp: f64, within: std::time::Duration) -> Vec<ProcRef> {
        let scanner = crate::procscan::Scanner::system();
        let until = stamp + within.as_secs_f64();
        let ours = |p: &ProcRef| scanner.launched_between(p.pid, stamp, until) == Some(*p);
        let mut all = self.processes();
        all.extend(self.reapers());
        all.into_iter().filter(ours).collect()
    }

    fn descendants(&self, procs: &[ProcRef]) -> Vec<ProcRef> {
        let roots: Vec<u32> = self.alive(procs).iter().map(|p| p.pid).collect();
        let tree = crate::procscan::with_descendants(&roots);
        let below = |p: &ProcRef| tree.contains(&p.pid);
        self.processes().into_iter().filter(below).collect()
    }

    fn resolve(&self, pid: u32) -> Option<ProcRef> {
        crate::procscan::resolve(pid)
    }

    fn alive(&self, procs: &[ProcRef]) -> Vec<ProcRef> {
        crate::procscan::alive(procs)
    }

    fn launch(&self, compositor: Option<crate::vdisplay::Compositor>) -> Result<()> {
        let compositor =
            compositor.ok_or_else(|| anyhow::anyhow!("no desktop session to start steamvr in"))?;
        let mut launched = crate::library::launch_session_command(
            compositor,
            &format!("steam steam://rungameid/{APP_ID}"),
            None,
            false,
            crate::library::Place::Desk,
        )?;
        // With Steam up, `steam` hands the URL to it and exits. With Steam down it is the
        // client itself, and this thread waits for as long as Steam runs.
        std::thread::spawn(move || launched.child.wait());
        Ok(())
    }

    fn signal(&self, procs: &[ProcRef], kill: bool) {
        use rustix::process::{kill_process, Pid, Signal};
        let signal = if kill { Signal::KILL } else { Signal::TERM };
        // Re-read just before: a pid that now names another process is left alone.
        for p in self.alive(procs) {
            if let Some(pid) = Pid::from_raw(p.pid as i32) {
                let _ = kill_process(pid, signal);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A home whose `openvrpaths.vrpath` lists `runtime` and `drivers`.
    fn home(runtime: &[&Path], drivers: &[&Path]) -> tempfile::TempDir {
        let home = tempfile::tempdir().expect("a home");
        let config = home.path().join(".config/openvr");
        std::fs::create_dir_all(&config).unwrap();
        let vrpaths = serde_json::json!({ "runtime": runtime, "external_drivers": drivers });
        std::fs::write(config.join("openvrpaths.vrpath"), vrpaths.to_string()).unwrap();
        home
    }

    fn steamvr_in(dir: &Path) {
        std::fs::create_dir_all(dir.join("bin/linux64")).unwrap();
        std::fs::write(dir.join("bin/linux64/vrserver"), "").unwrap();
    }

    fn driver_in(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let manifest = serde_json::json!({ "name": name, "alwaysActivate": true });
        std::fs::write(dir.join("driver.vrdrivermanifest"), manifest.to_string()).unwrap();
    }

    /// SteamVR counts as installed where OpenVR's runtime path or a Steam library holds its
    /// server, and the driver as registered where an external driver's manifest names it.
    #[test]
    fn steamvr_and_its_driver_are_read_from_the_home() {
        let dirs = tempfile::tempdir().unwrap();
        let (runtime, ours, other) = (
            dirs.path().join("SteamVR"),
            dirs.path().join("ours"),
            dirs.path().join("other"),
        );
        steamvr_in(&runtime);
        driver_in(&ours, DRIVER_NAME);
        driver_in(&other, "lighthouse");
        let real = |h: &tempfile::TempDir| Real {
            home: h.path().to_owned(),
        };

        let both = home(&[&runtime], &[&other, &ours]);
        assert!(real(&both).installed() && real(&both).driver_registered());
        let neither = home(&[&dirs.path().join("gone")], &[&other]);
        assert!(!real(&neither).installed() && !real(&neither).driver_registered());

        let library = tempfile::tempdir().unwrap();
        let steamapps = library.path().join(".local/share/Steam/steamapps");
        steamvr_in(&steamapps.join("common/SteamVR"));
        std::fs::write(steamapps.join(format!("appmanifest_{APP_ID}.acf")), "").unwrap();
        assert!(real(&library).installed(), "a Steam library's SteamVR");

        let flatpak = tempfile::tempdir().unwrap();
        let config = flatpak
            .path()
            .join(".var/app/com.valvesoftware.Steam/.config/openvr");
        std::fs::create_dir_all(&config).unwrap();
        let vrpaths = serde_json::json!({ "runtime": [&runtime], "external_drivers": [&ours] });
        std::fs::write(config.join("openvrpaths.vrpath"), vrpaths.to_string()).unwrap();
        assert!(
            real(&flatpak).installed() && real(&flatpak).driver_registered(),
            "the Flatpak Steam's paths file"
        );
        let snap = tempfile::tempdir().unwrap();
        let steamapps = snap
            .path()
            .join("snap/steam/common/.local/share/Steam/steamapps");
        steamvr_in(&steamapps.join("common/SteamVR"));
        std::fs::write(steamapps.join(format!("appmanifest_{APP_ID}.acf")), "").unwrap();
        assert!(real(&snap).installed(), "the Snap Steam's library");

        // A process named `steam`, as the Flatpak's client is, with its pid file: a shell
        // started through a link of that name, which takes the link's name, waiting on a pipe.
        // A written program could be held open for writing by a fork in another test.
        let steam = flatpak.path().join("steam");
        std::os::unix::fs::symlink("/bin/sh", &steam).unwrap();
        let mut client = std::process::Command::new(&steam)
            .args(["-c", "read line"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pids = flatpak.path().join(FLATPAK_HOME).join(".steam");
        std::fs::create_dir_all(&pids).unwrap();
        std::fs::write(pids.join("steam.pid"), client.id().to_string()).unwrap();
        // The child is named `steam` once it has exec'd the program.
        let running = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            real(&flatpak).steam_running()
        });
        let _ = (client.kill(), client.wait());
        assert!(running, "the Flatpak Steam's pid file");
    }
}

/// A SteamVR for tests: what it reports is set, and a launch starts the stand-in driver
/// (`tools/vr-fake-driver`) on the host's socket, which runs until the host's quit or a signal.
/// Each run has the real tree: Steam's reaper, a runtime wrapper below it that is no SteamVR
/// process, and SteamVR's processes side by side below the wrapper. The compositor starts below
/// Steam's launcher service, outside the tree. A test sees which run a signal reached.
#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// The parent of a run's reaper: Steam.
    const STEAM: u32 = 1;
    /// The parent of the compositor: Steam's launcher service, outside the run's tree.
    const LAUNCHER: u32 = 2;

    /// What the fake reports, and what a launch starts.
    #[derive(Clone, Debug)]
    pub(crate) struct Setup {
        pub(crate) installed: bool,
        pub(crate) registered: bool,
        pub(crate) steam: bool,
        /// SteamVR runs before any launch: the owner's. Its driver is the test's own.
        pub(crate) owners: bool,
        /// A launch starts a driver that draws; without, SteamVR runs with no driver.
        pub(crate) draws: bool,
        /// The launched driver reports another driver's headset active.
        pub(crate) other_headset: bool,
        /// The launched SteamVR does not quit when its driver is asked to.
        pub(crate) deaf: bool,
        /// The launched SteamVR outlives `SIGTERM`; only `SIGKILL` ends it.
        pub(crate) stubborn: bool,
        /// How long after a launch SteamVR's processes and driver appear.
        pub(crate) slow: Duration,
        /// A launch starts no server: [`Fake::server_starts`] does, with the driver.
        pub(crate) server_waits: bool,
        /// The owner starts SteamVR right after the first scan for reapers of SteamVR's app.
        pub(crate) owner_at_scan: bool,
    }

    impl Default for Setup {
        /// SteamVR installed with the driver registered, Steam running, SteamVR down.
        fn default() -> Setup {
            Setup {
                installed: true,
                registered: true,
                steam: true,
                owners: false,
                draws: true,
                other_headset: false,
                deaf: false,
                stubborn: false,
                slow: Duration::ZERO,
                server_waits: false,
                owner_at_scan: false,
            }
        }
    }

    type Driver = std::thread::JoinHandle<vr_fake_driver::Report>;

    #[derive(Clone, Copy, PartialEq)]
    enum Role {
        Reaper,
        /// The runtime wrapper: no SteamVR process.
        Wrapper,
        Startup,
        Server,
        Helper,
    }

    impl Role {
        fn steamvr(self) -> bool {
            !matches!(self, Role::Reaper | Role::Wrapper)
        }
    }

    struct Proc {
        at: ProcRef,
        parent: u32,
        role: Role,
        /// When it appears.
        from: Instant,
    }

    /// One run of SteamVR: its processes, which end one by one, and its driver while its server
    /// runs. The reaper and the wrapper end with the run's last SteamVR process, and the whole
    /// run when its driver quits it.
    struct Run {
        procs: Vec<Proc>,
        owners: bool,
        /// Its SteamVR does not quit when the driver is asked to.
        deaf: bool,
        driver: Option<(Arc<AtomicBool>, Driver)>,
    }

    impl Run {
        fn shown(&self, now: Instant) -> impl Iterator<Item = &Proc> {
            self.procs.iter().filter(move |p| p.from <= now)
        }

        fn first(&self, role: Role) -> Option<ProcRef> {
            self.procs.iter().find(|p| p.role == role).map(|p| p.at)
        }
    }

    /// The fake's runs, and what happened to them.
    #[derive(Default)]
    pub(crate) struct State {
        pub(crate) launches: u32,
        /// `SIGTERM`s and `SIGKILL`s sent.
        pub(crate) terms: u32,
        pub(crate) kills: u32,
        /// Every process a signal named.
        pub(crate) signalled: Vec<ProcRef>,
        /// The reports of the drivers that ended.
        pub(crate) reports: Vec<vr_fake_driver::Report>,
        runs: Vec<Run>,
        /// Every reaper, and every process of the owner's: no signal may name one.
        untouchable: Vec<ProcRef>,
        /// The last pid handed out.
        pid: u32,
    }

    impl State {
        /// A process never seen before, started `start` microseconds into the fake's clock.
        fn proc(&mut self, start: u64, parent: u32, role: Role, from: Instant) -> Proc {
            self.pid = self.pid.max(LAUNCHER) + 1;
            let at = ProcRef {
                pid: self.pid,
                start,
            };
            Proc {
                at,
                parent,
                role,
                from,
            }
        }

        /// A run's processes: a reaper, a wrapper below it, and below the wrapper a startup, a
        /// helper, and a server with `server`.
        fn run(&mut self, start: u64, from: Instant, server: bool) -> Vec<Proc> {
            let reaper = self.proc(start, STEAM, Role::Reaper, from);
            let wrapper = self.proc(start, reaper.at.pid, Role::Wrapper, from);
            let parent = wrapper.at.pid;
            let mut procs = vec![reaper, wrapper];
            procs.push(self.proc(start, parent, Role::Startup, from));
            procs.push(self.proc(start, parent, Role::Helper, from));
            if server {
                procs.push(self.proc(start, parent, Role::Server, from));
            }
            procs
        }

        /// Every run's shown processes; a run whose driver has quit it is gone. A driver that
        /// ended for another reason, its host gone, leaves SteamVR running.
        fn current(&mut self) -> Vec<(ProcRef, Role)> {
            for i in 0..self.runs.len() {
                let run = &mut self.runs[i];
                if !run.driver.as_ref().is_some_and(|(_, d)| d.is_finished()) {
                    continue;
                }
                let (_, driver) = run.driver.take().expect("checked");
                let report = driver.join().expect("the fake driver");
                if report.quit && !run.deaf {
                    run.procs.clear();
                }
                self.reports.push(report);
            }
            self.runs
                .retain(|r| r.procs.iter().any(|p| p.role.steamvr()));
            let now = Instant::now();
            self.runs
                .iter()
                .flat_map(|r| r.shown(now).map(|p| (p.at, p.role)))
                .collect()
        }

        /// The shown processes whose role passes `pick`.
        fn some(&mut self, pick: impl Fn(Role) -> bool) -> Vec<ProcRef> {
            let current = self.current().into_iter();
            current.filter(|(_, r)| pick(*r)).map(|(p, _)| p).collect()
        }

        /// `run`'s driver goes without a word: its report is in before anything reads it gone.
        fn drop_driver(&mut self, run: usize) {
            if let Some((stop, driver)) = self.runs.get_mut(run).and_then(|r| r.driver.take()) {
                stop.store(true, Ordering::Relaxed);
                self.reports.push(driver.join().expect("the fake driver"));
            }
        }

        /// The newest run.
        fn last(&mut self) -> usize {
            self.runs.len().checked_sub(1).expect("a run")
        }

        /// A new process of the newest run, below its wrapper.
        fn below_wrapper(&mut self, start: u64, role: Role) -> Option<Proc> {
            let run = self.last();
            let wrapper = self.runs[run].first(Role::Wrapper)?;
            Some(self.proc(start, wrapper.pid, role, Instant::now()))
        }
    }

    pub(crate) struct Fake {
        pub(crate) setup: Setup,
        pub(crate) state: Mutex<State>,
        /// The fake's process-start clock starts here.
        clock: Instant,
        /// [`Setup::owner_at_scan`], until the scan.
        owner_at_scan: AtomicBool,
        /// Looks by the ownership rule: each reads the launch's window once.
        pub(crate) looks: AtomicU32,
    }

    impl Fake {
        pub(crate) fn new(setup: Setup) -> Arc<Fake> {
            let fake = Arc::new(Fake {
                owner_at_scan: AtomicBool::new(setup.owner_at_scan),
                setup,
                state: Mutex::default(),
                clock: Instant::now(),
                looks: AtomicU32::new(0),
            });
            if fake.setup.owners {
                fake.owner_starts();
            }
            fake
        }

        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// Microseconds into the fake's clock, `after` from now.
        fn micros(&self, after: Duration) -> u64 {
            (self.clock.elapsed() + after).as_micros() as u64
        }

        /// Whether a SteamVR runs or is starting, the host's or the owner's.
        pub(crate) fn running(&self) -> bool {
            let mut st = self.state();
            st.current();
            !st.runs.is_empty()
        }

        /// Whether a SteamVR process runs now.
        pub(crate) fn up(&self) -> bool {
            !self.state().some(Role::steamvr).is_empty()
        }

        /// Whether a SteamVR the owner started runs.
        pub(crate) fn owners_runs(&self) -> bool {
            let mut st = self.state();
            st.current();
            st.runs.iter().any(|r| r.owners)
        }

        /// Whether a signal named a process of a SteamVR the owner started, or any reaper.
        pub(crate) fn wrongly_signalled(&self) -> bool {
            let st = self.state();
            st.signalled.iter().any(|p| st.untouchable.contains(p))
        }

        /// The owner starts SteamVR. Its driver, if any, is the test's own.
        pub(crate) fn owner_starts(&self) {
            let start = self.micros(Duration::ZERO);
            let mut st = self.state();
            let procs = st.run(start, Instant::now(), true);
            st.untouchable.extend(procs.iter().map(|p| p.at));
            st.runs.push(Run {
                procs,
                owners: true,
                deaf: false,
                driver: None,
            });
        }

        /// The owner's own launch is under way: its reaper and wrapper run, and no SteamVR
        /// process yet, until a scan.
        pub(crate) fn owner_launch_under_way(&self) {
            let start = self.micros(Duration::ZERO);
            let mut st = self.state();
            let mut procs = st.run(start, Instant::now(), false);
            // SteamVR's processes appear a minute on.
            let later = Instant::now() + Duration::from_secs(60);
            procs.iter_mut().skip(2).for_each(|p| p.from = later);
            st.untouchable.extend(procs.iter().map(|p| p.at));
            st.runs.push(Run {
                procs,
                owners: true,
                deaf: false,
                driver: None,
            });
        }

        /// SteamVR ends, every process of every run at once.
        pub(crate) fn crash(&self) {
            let mut st = self.state();
            for run in 0..st.runs.len() {
                st.drop_driver(run);
            }
            st.runs.clear();
        }

        /// The newest SteamVR ends but for its helper, which keeps the wrapper and the reaper.
        pub(crate) fn crash_but_the_helper(&self) {
            let mut st = self.state();
            let run = st.last();
            st.drop_driver(run);
            let keep = |p: &Proc| matches!(p.role, Role::Reaper | Role::Wrapper | Role::Helper);
            st.runs[run].procs.retain(keep);
        }

        /// The newest SteamVR starts a new server beside the old one, which then ends; its
        /// driver carries on.
        pub(crate) fn replace_server(&self) {
            let start = self.micros(Duration::ZERO);
            let mut st = self.state();
            let server = st.below_wrapper(start, Role::Server).expect("a wrapper");
            let run = st.last();
            let procs = &mut st.runs[run].procs;
            procs.retain(|p| p.role != Role::Server);
            procs.push(server);
        }

        /// The newest SteamVR's server ends with its driver, and the other processes linger.
        pub(crate) fn end_server(&self) {
            let mut st = self.state();
            let run = st.last();
            st.drop_driver(run);
            st.runs[run].procs.retain(|p| p.role != Role::Server);
        }

        /// The newest SteamVR's compositor starts, below Steam's launcher service.
        pub(crate) fn compositor_starts(&self) -> ProcRef {
            let start = self.micros(Duration::ZERO);
            let mut st = self.state();
            let run = st.last();
            let compositor = st.proc(start, LAUNCHER, Role::Helper, Instant::now());
            let at = compositor.at;
            st.runs[run].procs.push(compositor);
            at
        }

        /// The newest SteamVR starts its server, and the server its driver
        /// ([`Setup::server_waits`]). Nothing starts once the wrapper has ended.
        pub(crate) fn server_starts(&self) {
            let start = self.micros(Duration::ZERO);
            let (other, deaf) = (self.setup.other_headset, self.setup.deaf);
            let mut st = self.state();
            let Some(server) = st.below_wrapper(start, Role::Server) else {
                return;
            };
            let run = st.last();
            st.runs[run].procs.push(server);
            st.runs[run].driver = Some(driver(other, deaf, Duration::ZERO));
        }
    }

    /// A stand-in driver on the host's socket.
    fn driver(other_headset: bool, deaf: bool, after: Duration) -> (Arc<AtomicBool>, Driver) {
        let path = pf_vr::VrServer::default_path().expect("the host's vr socket");
        let mut opts = vr_fake_driver::Options::new(path);
        opts.other_headset = other_headset;
        opts.ignore_quit = deaf;
        let stop = opts.stop.clone();
        let driver = std::thread::spawn(move || {
            std::thread::sleep(after);
            vr_fake_driver::run(&opts).unwrap_or_else(|e| e.1)
        });
        (stop, driver)
    }

    impl Steamvr for Fake {
        fn installed(&self) -> bool {
            self.setup.installed
        }

        fn driver_registered(&self) -> bool {
            self.setup.registered
        }

        fn steam_running(&self) -> bool {
            self.setup.steam
        }

        fn processes(&self) -> Vec<ProcRef> {
            self.state().some(Role::steamvr)
        }

        fn reapers(&self) -> Vec<ProcRef> {
            let current = self.state().some(|r| r == Role::Reaper);
            if self.owner_at_scan.swap(false, Ordering::Relaxed) {
                self.owner_starts();
            }
            current
        }

        fn stamp(&self) -> Option<f64> {
            Some(self.micros(Duration::ZERO) as f64 / 1e6)
        }

        /// With the slack the real scan has before `stamp`.
        fn launched_within(&self, stamp: f64, within: Duration) -> Vec<ProcRef> {
            self.looks.fetch_add(1, Ordering::Relaxed);
            let from = stamp - crate::procscan::START_SLACK_SECS;
            let until = stamp + within.as_secs_f64();
            let inside = |p: &ProcRef| (from..=until).contains(&(p.start as f64 / 1e6));
            let seen = self.state().some(|r| r != Role::Wrapper);
            seen.into_iter().filter(inside).collect()
        }

        fn descendants(&self, procs: &[ProcRef]) -> Vec<ProcRef> {
            let mut st = self.state();
            let current = st.current();
            let now = Instant::now();
            let shown: Vec<(ProcRef, u32)> = (st.runs.iter())
                .flat_map(|r| r.shown(now).map(|p| (p.at, p.parent)))
                .collect();
            let mut tree: Vec<u32> = (procs.iter())
                .filter(|p| current.iter().any(|(c, _)| c == *p))
                .map(|p| p.pid)
                .collect();
            let mut grew = true;
            while grew {
                grew = false;
                for (p, parent) in &shown {
                    if tree.contains(parent) && !tree.contains(&p.pid) {
                        tree.push(p.pid);
                        grew = true;
                    }
                }
            }
            let below = |(p, r): &(ProcRef, Role)| r.steamvr() && tree.contains(&p.pid);
            current.into_iter().filter(below).map(|(p, _)| p).collect()
        }

        /// Every driver is a thread of this process, so `pid` tells none apart: the driver is
        /// the one a run's server started, or with none running, the owner's.
        fn resolve(&self, _pid: u32) -> Option<ProcRef> {
            let mut st = self.state();
            st.current();
            let driven = |r: &&Run| r.driver.as_ref().is_some_and(|(_, d)| !d.is_finished());
            let run = st.runs.iter().find(driven);
            let run = run.or_else(|| st.runs.iter().find(|r| r.owners));
            run.and_then(|r| r.first(Role::Server))
        }

        fn alive(&self, procs: &[ProcRef]) -> Vec<ProcRef> {
            let current = self.state().some(|_| true);
            procs
                .iter()
                .copied()
                .filter(|p| current.contains(p))
                .collect()
        }

        fn launch(&self, _compositor: Option<crate::vdisplay::Compositor>) -> Result<()> {
            let mut st = self.state();
            st.launches += 1;
            st.current();
            // Steam counts the app as running while a reaper of it lives.
            if !self.setup.steam || !st.runs.is_empty() {
                return Ok(());
            }
            let (other, deaf, slow) = (self.setup.other_headset, self.setup.deaf, self.setup.slow);
            let server = !self.setup.server_waits;
            let procs = st.run(self.micros(slow), Instant::now() + slow, server);
            st.untouchable.push(procs[0].at);
            let driver = (server && self.setup.draws).then(|| driver(other, deaf, slow));
            st.runs.push(Run {
                procs,
                owners: false,
                deaf,
                driver,
            });
            Ok(())
        }

        /// A server that goes takes its driver along. A process not yet shown whose parent
        /// went never starts.
        fn signal(&self, procs: &[ProcRef], kill: bool) {
            let mut st = self.state();
            if procs.is_empty() {
                return;
            }
            st.terms += u32::from(!kill);
            st.kills += u32::from(kill);
            st.signalled.extend_from_slice(procs);
            if !kill && self.setup.stubborn {
                return;
            }
            let now = Instant::now();
            for run in 0..st.runs.len() {
                let r = &mut st.runs[run];
                let server = r.first(Role::Server);
                let gone: Vec<u32> = (r.procs.iter())
                    .filter(|p| procs.contains(&p.at))
                    .map(|p| p.at.pid)
                    .collect();
                r.procs.retain(|p| !gone.contains(&p.at.pid));
                r.procs
                    .retain(|p| p.from <= now || !gone.contains(&p.parent));
                let steamvr = r.procs.iter().any(|p| p.role.steamvr());
                if server.is_some_and(|s| procs.contains(&s)) || !steamvr {
                    st.drop_driver(run);
                }
            }
            st.current();
        }
    }
}
